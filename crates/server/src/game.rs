//! Per-game mutable state and the blocking start barrier.
//!
//! The registry stores one [`GameSlot`] per game. Every mutation is serialized
//! by a single `RwLock`, so joins and starts are linearizable without a
//! dedicated actor task (see `DESIGN.md` §4.2 for the target actor model).
//!
//! The barrier itself is a Tokio [`watch`] channel: registering players share a
//! set inside the locked state, and the releasing player publishes one
//! [`StartSignal::Started`] value that every waiting caller reads.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, RwLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use dutch_blitz_core::{deal_round, GameConfig, HiddenGameState, PostRefill};
use dutch_blitz_protocol::{
    ActionSource, CardColor, DeckDesign, DutchPilesView, GameAction, GamePhase, PlayerScoreView,
    PlayerView, PublicCard, PublicGameView,
};
use serde::Serialize;
use thiserror::Error;
use tokio::sync::{broadcast, watch};
use uuid::Uuid;

use crate::{
    activity::describe_action_by_player_id,
    game_log::{candidates_for, GameLogEvent, GameLogger},
    registry::StoredGame,
};

/// Errors returned when joining a game.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum JoinError {
    /// The roster already has the configured number of players.
    #[error("the game is full")]
    GameFull,
    /// The game has started or finished and no longer accepts players.
    #[error("the game is not accepting players")]
    NotAcceptingPlayers,
}

/// Errors returned by the blocking start barrier.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum StartError {
    /// The bearer token does not belong to this game.
    #[error("player token does not belong to this game")]
    NotAPlayer,
    /// Fewer than the configured number of players have joined.
    #[error("the game is not ready; not enough players have joined")]
    NotReady,
    /// The game is already in progress.
    #[error("the game has already started")]
    AlreadyStarted,
    /// The game is finished.
    #[error("the game is finished")]
    Finished,
    /// The barrier did not complete before the configured timeout.
    #[error("start barrier did not complete before the timeout")]
    Timeout,
    /// The barrier signal channel closed unexpectedly.
    #[error("start barrier signal channel closed")]
    Internal,
}

/// Credentials returned by a successful join.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JoinOutcome {
    /// Assigned player identifier.
    pub player_id: Uuid,
    /// Opaque bearer token for authenticated endpoints.
    pub token: Uuid,
    /// Zero-based seat in join order.
    pub seat: u8,
    /// Deck design assigned from the seat.
    pub deck_design: DeckDesign,
}

/// Result shared by every caller released from one barrier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartOutcome {
    /// Authenticated player identifier for the caller that released or received
    /// this barrier.
    pub player_id: Uuid,
    /// Public view published at release.
    pub view: Arc<PublicGameView>,
    /// RFC 3339 UTC timestamp shared by every released caller.
    pub started_at: String,
}

/// Broadcast value for the current start barrier.
#[derive(Debug, Clone)]
pub enum StartSignal {
    /// The barrier is open and at least one player still has to call start.
    Pending,
    /// Every joined player called start; carries the shared release payload.
    Started(StartRelease),
}

/// Payload published once a barrier releases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartRelease {
    /// Public view at the moment of release.
    pub view: Arc<PublicGameView>,
    /// RFC 3339 UTC timestamp of the release.
    pub started_at: String,
}

/// Result of submitting an action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionOutcome {
    /// State version after the request.
    pub state_version: u64,
    /// Public view after the request.
    pub view: Arc<PublicGameView>,
}

/// Errors returned when applying an action.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ActionError {
    /// The bearer token does not belong to this game.
    #[error("player token does not belong to this game")]
    NotAPlayer,
    /// The round is over.
    #[error("the round is over")]
    RoundOver,
    /// The game is finished.
    #[error("the game is finished")]
    GameFinished,
    /// The action id was reused with a different payload.
    #[error("action id was reused with a different payload")]
    ActionIdConflict,
    /// The request is not valid in the current phase.
    #[error("the request is not valid in the current phase")]
    InvalidRequest,
    /// The move is not legal in the current game state.
    #[error("the move is not legal in the current game state")]
    InvalidMove,
}

/// Public activity event broadcast to monitors.
#[derive(Debug, Clone, Serialize)]
pub struct ActivityEvent {
    /// Monotonic sequence number within the game.
    pub seq: u64,
    /// RFC 3339 UTC timestamp.
    pub ts: String,
    /// Game identifier.
    pub game_id: String,
    /// Round number.
    pub round: u32,
    /// Event kind.
    #[serde(rename = "type")]
    pub kind: String,
    /// State version at emission.
    pub state_version: u64,
    /// Acting player, when applicable.
    pub player: Option<ActivityPlayer>,
    /// Human-readable summary.
    pub summary: String,
    /// Public details.
    pub details: serde_json::Value,
}

/// Acting player in an activity event.
#[derive(Debug, Clone, Serialize)]
pub struct ActivityPlayer {
    /// Player identifier.
    pub id: String,
    /// Display name.
    pub name: String,
}

/// Per-action training-log record (public observations only).
#[derive(Debug, Clone, Serialize)]
pub struct ActionRecord {
    /// RFC 3339 UTC timestamp.
    pub ts: String,
    /// Round number.
    pub round: u32,
    /// State version before the action.
    pub state_version_before: u64,
    /// State version after the action.
    pub state_version_after: u64,
    /// Acting player identifier.
    pub player_id: String,
    /// Client action id.
    pub action_id: String,
    /// Requested action.
    pub requested: GameAction,
    /// Public view before the action.
    pub observation_before: Arc<PublicGameView>,
    /// Public view after the action.
    pub observation_after: Arc<PublicGameView>,
}

#[derive(Clone)]
struct CachedAction {
    /// Canonical JSON of the action payload, used for conflict detection on
    /// duplicate `action_id`s (DESIGN.md §4.6).
    payload_json: String,
    state_version: u64,
    view: Arc<PublicGameView>,
}

/// One joined player's private record.
#[derive(Debug, Clone)]
struct PlayerRecord {
    player_id: Uuid,
    name: String,
    seat: u8,
    deck_design: DeckDesign,
    token: Uuid,
}

/// Mutable state protected by the slot's lock.
struct GameState {
    phase: GamePhase,
    round: u32,
    state_version: u64,
    started_at: Option<String>,
    players: Vec<PlayerRecord>,
    registered: Vec<Uuid>,
    view: Arc<PublicGameView>,
    hidden: Option<HiddenGameState>,
    blitzer: Option<Uuid>,
    winners: Vec<Uuid>,
    replaying: bool,
    cumulative_scores: Vec<i32>,
    round_scores: Vec<i32>,
    /// Progress epoch: bumped only by accepted round-advancing actions
    /// (`GameAction::is_round_advancing`: Dutch plays and Post moves) and by
    /// round starts. Scoring alone — a blitz or stall round end — does not
    /// bump it; the next round start does. Deal/Recycle churn and rotation
    /// itself never move it, so they cannot invalidate a scheduled rotation.
    /// Reset to zero only when a replay snapshot is loaded.
    progress_epoch: u64,
    /// The scheduled stall-rotation check, if any: the epoch it was scheduled
    /// for plus its task. At most one check is pending per slot, so churn
    /// neither stacks timers nor leaves stale tasks behind.
    stall_task: Option<(u64, tokio::task::JoinHandle<()>)>,
    stall_rotation_count: u32,
    stall_cycle_length: u32,
    activity_seq: u64,
    activity: VecDeque<ActivityEvent>,
    action_records: VecDeque<ActionRecord>,
    action_cache: HashMap<Uuid, VecDeque<(String, CachedAction)>>,
}

/// Default grace period before a stall rotation fires.
///
/// Thirty seconds is human-safe: it exceeds paced-bot move intervals
/// (~2s at 30 APM) and ordinary human deliberation, so rotation does not
/// fire between intentional moves. Headless collectors opt into shorter
/// explicit graces via [`GameSlot::new_with_stall_grace`].
pub const DEFAULT_STALL_GRACE: Duration = Duration::from_secs(30);

/// Why a round ended, for the shared finish-or-round-over handling.
#[derive(Debug, Clone, Copy)]
enum RoundEndCause {
    /// A player emptied their Blitz Pile.
    Blitz(Uuid),
    /// The stall cycle completed (or no rotatable Wood can ever recur).
    Stall,
}

/// Shared handle to one game's state and start barrier.
pub struct GameSlot {
    game_id: Uuid,
    config: GameConfig,
    stall_grace: Duration,
    self_ref: std::sync::Mutex<Option<Arc<Self>>>,
    /// Ensures the missing-self-reference warning fires once per slot.
    missing_self_ref_warned: std::sync::Once,
    state: RwLock<GameState>,
    start_tx: watch::Sender<StartSignal>,
    activity_tx: broadcast::Sender<ActivityEvent>,
    /// Optional game logger (issue #2), attached by the registry when the
    /// server was started with `--log-dir`. `None` (the default) disables
    /// logging with zero overhead beyond one lock check per emit point.
    logger: std::sync::Mutex<Option<GameLogger>>,
    join_id_cache: std::sync::Mutex<std::collections::HashMap<String, (String, JoinOutcome)>>,
}

impl GameSlot {
    /// Creates an empty waiting game with no players, using the human-safe
    /// [`DEFAULT_STALL_GRACE`] before stall rotations.
    pub fn new(config: GameConfig) -> Self {
        Self::new_with_stall_grace(config, DEFAULT_STALL_GRACE)
    }

    /// Creates a game slot with an explicit stall grace period.
    ///
    /// Callers that obtain the slot through an `Arc` must invoke
    /// [`GameSlot::set_self_ref`] so background stall tasks can reach it.
    pub fn new_with_stall_grace(config: GameConfig, stall_grace: Duration) -> Self {
        let game_id = Uuid::new_v4();
        // `waiting()` defaults to Manual; report this slot's configured mode
        // from the first view on.
        let mut waiting_view = PublicGameView::waiting(game_id.to_string(), config.target_score());
        waiting_view.post_refill = config.post_refill();
        let view = Arc::new(waiting_view);
        let (start_tx, _receiver) = watch::channel(StartSignal::Pending);
        let (activity_tx, _) = broadcast::channel(1024);

        Self {
            game_id,
            config,
            stall_grace,
            self_ref: std::sync::Mutex::new(None),
            missing_self_ref_warned: std::sync::Once::new(),
            join_id_cache: std::sync::Mutex::new(std::collections::HashMap::new()),
            state: RwLock::new(GameState {
                phase: GamePhase::Waiting,
                round: 0,
                state_version: 0,
                started_at: None,
                players: Vec::new(),
                registered: Vec::new(),
                view,
                hidden: None,
                blitzer: None,
                winners: Vec::new(),
                replaying: false,
                cumulative_scores: Vec::new(),
                round_scores: Vec::new(),
                progress_epoch: 0,
                stall_task: None,
                stall_rotation_count: 0,
                stall_cycle_length: 1,
                activity_seq: 0,
                activity: VecDeque::new(),
                action_records: VecDeque::new(),
                action_cache: HashMap::new(),
            }),
            start_tx,
            activity_tx,
            logger: std::sync::Mutex::new(None),
        }
    }

    /// Returns the game identifier.
    pub const fn game_id(&self) -> Uuid {
        self.game_id
    }

    /// Returns the validated game configuration.
    pub const fn config(&self) -> GameConfig {
        self.config
    }

    /// Stores a strong reference to this slot so background stall tasks can
    /// reach it. Called by the registry after wrapping the slot in an `Arc`.
    pub fn set_self_ref(&self, self_ref: Arc<Self>) {
        *self.self_ref.lock().unwrap_or_else(|p| p.into_inner()) = Some(self_ref);
    }

    /// Returns the configured stall grace period.
    pub const fn stall_grace(&self) -> Duration {
        self.stall_grace
    }

    /// Attaches (or detaches) the game logger. Called by the registry when
    /// the server runs with `--log-dir`.
    pub(crate) fn set_game_logger(&self, logger: Option<GameLogger>) {
        *self.logger.lock().unwrap_or_else(|p| p.into_inner()) = logger;
    }

    /// Queues a log event if logging is enabled; never blocks (the logger
    /// channel is try-send) and never fails gameplay.
    pub(crate) fn log_event(&self, event: GameLogEvent) {
        if let Some(logger) = self.game_logger() {
            logger.emit(event);
        }
    }

    fn game_logger(&self) -> Option<GameLogger> {
        self.logger
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Emits a collector-format transition for an applied action, if
    /// logging is enabled. Candidates are computed from the before view.
    fn log_transition(
        &self,
        seat: u8,
        round: u32,
        player_id: Uuid,
        before: &Arc<PublicGameView>,
        chosen: &GameAction,
        after: &Arc<PublicGameView>,
    ) {
        if self.game_logger().is_none() {
            return;
        }
        self.log_event(GameLogEvent::Transition {
            game_id: self.game_id,
            seed: self.config.seed().unwrap_or(0),
            round,
            player_id: player_id.to_string(),
            seat,
            policy: "server".to_owned(),
            observation_before: Arc::clone(before),
            candidates: candidates_for(&player_id.to_string(), before),
            chosen: chosen.clone(),
            observation_after: Arc::clone(after),
        });
    }

    /// Schedules a stall-rotation check for the current progress epoch.
    ///
    /// At most one check is pending: actions that are not round-advancing
    /// (Deal/Recycle) reuse the pending check instead of invalidating it, and
    /// a progress event replaces it with a check for the new epoch. No-op
    /// while replaying or when the slot has no self reference.
    fn maybe_schedule_stall(&self, state: &mut GameState) {
        if state.replaying {
            return;
        }
        let epoch = state.progress_epoch;
        if matches!(state.stall_task, Some((scheduled, _)) if scheduled == epoch) {
            return;
        }
        let Some(slot) = self
            .self_ref
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
        else {
            // Scheduling without a self reference silently disables stall
            // rotation for this slot. Warn once per slot (not a
            // debug_assert: `GameSlot::new` without an `Arc` is a supported
            // shape in tests and embedding, it just cannot rotate).
            self.missing_self_ref_warned.call_once(|| {
                tracing::warn!(
                    game_id = %self.game_id,
                    "stall scheduling attempted without set_self_ref; stall rotation disabled for this slot"
                );
            });
            return;
        };
        // A check for an older epoch can never fire usefully; drop it so at
        // most one background task exists per slot.
        if let Some((_, pending)) = state.stall_task.take() {
            pending.abort();
        }
        let grace = self.stall_grace;
        let handle = tokio::spawn(async move {
            tokio::time::sleep(grace).await;
            slot.try_rotate(epoch);
        });
        state.stall_task = Some((epoch, handle));
    }

    /// Attempts a stall rotation for the given progress epoch.
    ///
    /// Private and synchronous: only the spawned timer in
    /// `maybe_schedule_stall` (and in-module tests) may call this, and the
    /// body never awaits after taking the lock, so the gated core below is
    /// the whole operation. External callers deliberately cannot detach the
    /// timer and double-rotate by calling this directly.
    ///
    /// The check fires only if no round-advancing play has happened since it
    /// was scheduled (`progress_epoch` still matches); intervening Deal or
    /// Recycle actions do not invalidate it. On a fire, every Wood Pile
    /// longer than one card rotates top-to-bottom once; while no play occurs,
    /// the check reschedules itself so repeated stalls rotate again. Every
    /// fire ticks the latched cycle count; the round ends as a stall when
    /// the cycle completes, or earlier when nothing can rotate and no hand
    /// card can be dealt into a rotatable pile.
    fn try_rotate(&self, epoch: u64) {
        let mut state = self.lock_write();

        // This scheduled check is consumed either way. Only clear the slot
        // when it is still ours: a newer epoch may have replaced it.
        if matches!(state.stall_task, Some((scheduled, _)) if scheduled == epoch) {
            state.stall_task = None;
        }

        if state.progress_epoch != epoch {
            return;
        }
        if state.phase != GamePhase::InProgress {
            return;
        }
        if state.replaying {
            return;
        }
        if state.hidden.is_none() {
            return;
        }

        let mut rotated = false;
        let mut rotated_players: Vec<String> = Vec::new();
        let mut new_tops: Vec<serde_json::Value> = Vec::new();
        if let Some(hidden) = state.hidden.as_mut() {
            for player in &mut hidden.players {
                if player.wood.len() > 1 {
                    if let Some(top) = player.wood.pop() {
                        player.wood.insert(0, top);
                        rotated = true;
                        rotated_players.push(player.player_id.clone());
                    }
                }
            }
            // Capture new public tops after rotation.
            for pid in &rotated_players {
                if let Some(p) = hidden.players.iter().find(|p| &p.player_id == pid) {
                    if let Some(top) = p.wood.last() {
                        new_tops.push(serde_json::json!({
                            "player_id": pid,
                            "top": {
                                "id": top.id,
                                "owner": top.owner,
                                "color": top.color,
                                "number": top.number,
                            }
                        }));
                    }
                }
            }
        }

        if rotated {
            state.state_version += 1;
            state.view = build_view(self.game_id, &self.config, &state);
            state.activity_seq += 1;
            let player_none: Option<ActivityPlayer> = None;
            let event = ActivityEvent {
                seq: state.activity_seq,
                ts: rfc3339_now(),
                game_id: self.game_id.to_string(),
                round: state.round,
                kind: "stall_rotated".to_owned(),
                state_version: state.state_version,
                player: player_none,
                summary: "Stall rotation".to_owned(),
                details: serde_json::json!({
                    "rotated": true,
                    "players": rotated_players,
                    "wood_tops": new_tops,
                }),
            };
            state.activity.push_back(event.clone());
            if state.activity.len() > 1024 {
                state.activity.pop_front();
            }
            let _ = self.activity_tx.send(event);
        }

        // Every fire is one tick of the progress epoch's latched rotation
        // cycle, whether or not a pile actually rotated this time.
        state.stall_rotation_count += 1;
        let can_recreate = state
            .hidden
            .as_ref()
            .map(can_recreate_rotatable_wood)
            .unwrap_or(false);
        let cycle_complete = state.stall_rotation_count >= state.stall_cycle_length;
        // Nothing rotated and no undealt hand can be dealt into a rotatable
        // pile: waiting out the remaining cycle cannot change anything.
        let terminal_empty = !rotated && !can_recreate;

        if terminal_empty || cycle_complete {
            // Full cycle with no play, or terminally nothing left to rotate:
            // end the round as a stall with no blitzer, scored normally (the
            // shared helper finishes the game if the target is crossed). No
            // rotation event was emitted above when nothing rotated.
            state.state_version += 1;
            self.end_round_after_scoring(&mut state, RoundEndCause::Stall);
        } else {
            // Repeated stall (or an empty-Wood tick hands can still refill):
            // rotate again after the next grace period.
            self.maybe_schedule_stall(&mut state);
        }
    }

    /// Scores the round and applies the shared finish-or-round-over logic
    /// for both round-end causes: a Blitz Pile emptied by a play, or a stall.
    ///
    /// Scoring is normal in both cases. If any cumulative score reaches the
    /// target, the game finishes with the highest-scoring qualified players
    /// as winners (`game_ended`); otherwise the round is over with no
    /// winners — `round_ended` for a blitz, `round_stalled` for a stall.
    /// The caller owns `state_version` handling for its transition.
    fn end_round_after_scoring(&self, state: &mut GameState, cause: RoundEndCause) {
        score_round(state);
        let target = self.config.target_score() as i32;
        let finished = state.cumulative_scores.iter().any(|s| *s >= target);
        state.blitzer = match cause {
            RoundEndCause::Blitz(player_id) => Some(player_id),
            RoundEndCause::Stall => None,
        };

        if finished {
            state.phase = GamePhase::Finished;
            // Qualified players are those who reached the target score.
            let qualified: Vec<usize> = state
                .cumulative_scores
                .iter()
                .enumerate()
                .filter(|(_, s)| **s >= target)
                .map(|(i, _)| i)
                .collect();
            let max_score = qualified
                .iter()
                .map(|i| state.cumulative_scores[*i])
                .max()
                .unwrap_or(0);
            state.winners = qualified
                .iter()
                .filter(|i| state.cumulative_scores.get(**i).copied().unwrap_or(0) == max_score)
                .map(|i| state.players[*i].player_id)
                .collect();

            state.view = build_view(self.game_id, &self.config, state);

            state.activity_seq += 1;
            let winner_ids: Vec<String> = state.winners.iter().map(|id| id.to_string()).collect();
            let details = match cause {
                RoundEndCause::Blitz(_) => serde_json::json!({ "winners": winner_ids }),
                RoundEndCause::Stall => {
                    serde_json::json!({ "winners": winner_ids, "blitzer": null })
                }
            };
            let event = ActivityEvent {
                seq: state.activity_seq,
                ts: rfc3339_now(),
                game_id: self.game_id.to_string(),
                round: state.round,
                kind: "game_ended".to_owned(),
                state_version: state.state_version,
                player: None,
                summary: "Game ended".to_owned(),
                details,
            };
            state.activity.push_back(event.clone());
            if state.activity.len() > 1024 {
                state.activity.pop_front();
            }
            let _ = self.activity_tx.send(event);

            tracing::info!(
                game_id = %self.game_id,
                round = state.round,
                winners = ?state.winners,
                round_scores = ?state.round_scores,
                cumulative_scores = ?state.cumulative_scores,
                hidden_state = %serde_json::to_string(&state.hidden).unwrap_or_else(|err| {
                    tracing::warn!(error = %err, "failed to serialize hidden state for game_end");
                    String::new()
                }),
                public_view = %serde_json::to_string(&state.view).unwrap_or_else(|err| {
                    tracing::warn!(error = %err, "failed to serialize public view for game_end");
                    String::new()
                }),
                "game_end"
            );

            if let Some(hidden) = state.hidden.clone() {
                self.log_event(GameLogEvent::RoundEnd {
                    game_id: self.game_id,
                    round: state.round,
                    hidden,
                    public_view: Arc::clone(&state.view),
                });
            }
            self.log_event(GameLogEvent::GameEnd {
                game_id: self.game_id,
                seed: self.config.seed().unwrap_or(0),
                finished: true,
                scores: state.view.scores.clone(),
                winners: state.winners.iter().map(|id| id.to_string()).collect(),
                blitzer: state.blitzer.map(|id| id.to_string()),
            });
        } else {
            state.phase = GamePhase::RoundOver;
            state.winners = Vec::new();
            state.view = build_view(self.game_id, &self.config, state);

            let (kind, summary, details, blitzer_label) = match cause {
                RoundEndCause::Blitz(player_id) => (
                    "round_ended",
                    "Round ended",
                    serde_json::json!({ "blitzer": player_id.to_string() }),
                    player_id.to_string(),
                ),
                RoundEndCause::Stall => (
                    "round_stalled",
                    "Round stalled",
                    serde_json::json!({ "blitzer": null }),
                    "null".to_owned(),
                ),
            };

            state.activity_seq += 1;
            let event = ActivityEvent {
                seq: state.activity_seq,
                ts: rfc3339_now(),
                game_id: self.game_id.to_string(),
                round: state.round,
                kind: kind.to_owned(),
                state_version: state.state_version,
                player: None,
                summary: summary.to_owned(),
                details,
            };
            state.activity.push_back(event.clone());
            if state.activity.len() > 1024 {
                state.activity.pop_front();
            }
            let _ = self.activity_tx.send(event);

            tracing::info!(
                game_id = %self.game_id,
                round = state.round,
                blitzer = %blitzer_label,
                round_scores = ?state.round_scores,
                cumulative_scores = ?state.cumulative_scores,
                hidden_state = %serde_json::to_string(&state.hidden).unwrap_or_else(|err| {
                    tracing::warn!(error = %err, "failed to serialize hidden state for round_end");
                    String::new()
                }),
                public_view = %serde_json::to_string(&state.view).unwrap_or_else(|err| {
                    tracing::warn!(error = %err, "failed to serialize public view for round_end");
                    String::new()
                }),
                "round_end"
            );

            if let Some(hidden) = state.hidden.clone() {
                self.log_event(GameLogEvent::RoundEnd {
                    game_id: self.game_id,
                    round: state.round,
                    hidden,
                    public_view: Arc::clone(&state.view),
                });
            }
        }
    }

    /// Returns the latest public view.
    pub fn view(&self) -> Arc<PublicGameView> {
        self.lock_read().view.clone()
    }

    /// Returns the current game phase.
    pub fn phase(&self) -> GamePhase {
        self.lock_read().phase
    }

    /// Looks up a cached idempotent join result for `join_id`, if any.
    pub fn join_id_lookup(&self, join_id: &str) -> Option<(String, JoinOutcome)> {
        self.join_id_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(join_id)
            .cloned()
    }

    /// Stores an idempotent join result for `join_id`.
    pub fn join_id_store(&self, join_id: String, name: String, outcome: JoinOutcome) {
        self.join_id_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(join_id, (name, outcome));
    }

    /// Test helper: forces the game into the finished phase.
    ///
    /// Intended for integration tests that need to exercise the
    /// finished-game lifecycle without playing a full game. Not part of the
    /// normal game flow. Only available with `cfg(test)` or the `test-util`
    /// feature (enabled via dev-dependencies), not in default production
    /// builds. Cargo unifies features within an invocation that includes
    /// test targets, so build deploy artifacts from prod-only targets.
    #[cfg(any(test, feature = "test-util"))]
    pub fn finish_for_testing(&self) {
        let mut state = self.lock_write();
        // Mirror replay load's hygiene: a finished game must not leave a
        // pending stall check that could fire against stale state. Bump the
        // epoch (invalidating anything already queued) and abort the task.
        state.progress_epoch = state.progress_epoch.wrapping_add(1);
        abort_stall_task(&mut state);
        state.phase = GamePhase::Finished;
        state.state_version += 1;
        state.view = build_view(self.game_id, &self.config, &state);
        if let Some(hidden) = state.hidden.clone() {
            self.log_event(GameLogEvent::RoundEnd {
                game_id: self.game_id,
                round: state.round,
                hidden,
                public_view: Arc::clone(&state.view),
            });
        }
        self.log_event(GameLogEvent::GameEnd {
            game_id: self.game_id,
            seed: self.config.seed().unwrap_or(0),
            finished: true,
            scores: state.view.scores.clone(),
            winners: state.winners.iter().map(|id| id.to_string()).collect(),
            blitzer: state.blitzer.map(|id| id.to_string()),
        });
    }

    /// Returns an immutable snapshot of the game.
    pub fn snapshot(&self) -> StoredGame {
        let state = self.lock_read();
        StoredGame::new(self.game_id, self.config, Arc::clone(&state.view))
    }

    /// Resolves a bearer token to its player identifier.
    pub fn player_id_for_token(&self, token: Uuid) -> Option<Uuid> {
        self.lock_read()
            .players
            .iter()
            .find(|player| player.token == token)
            .map(|player| player.player_id)
    }

    /// Applies one action for the given player.
    ///
    /// # Errors
    ///
    /// Returns [`ActionError`] for protocol or phase problems. A rule-invalid
    /// move is not an error: it returns [`ActionOutcome`] with an unchanged
    /// state version and no activity event.
    /// Shared tail for the simple action paths (DealWood, RecycleHand): bumps
    /// the activity sequence, records an activity event and an action record,
    /// updates the action cache, and returns the resulting outcome. Assumes
    /// replay has already been handled by the caller.
    #[allow(clippy::too_many_arguments)]
    fn finalize_action_tail(
        &self,
        state: &mut GameState,
        player_id: Uuid,
        action_id: String,
        action: GameAction,
        before_version: u64,
        before_view: Arc<PublicGameView>,
        after_view: Arc<PublicGameView>,
        after_version: u64,
        summary: String,
        details: serde_json::Value,
    ) -> ActionOutcome {
        state.activity_seq += 1;
        let event = ActivityEvent {
            seq: state.activity_seq,
            ts: rfc3339_now(),
            game_id: self.game_id.to_string(),
            round: state.round,
            kind: "action".to_owned(),
            state_version: after_version,
            player: Some(ActivityPlayer {
                id: player_id.to_string(),
                name: state
                    .players
                    .iter()
                    .find(|player| player.player_id == player_id)
                    .map(|player| player.name.clone())
                    .unwrap_or_default(),
            }),
            summary,
            details,
        };
        state.activity.push_back(event.clone());
        if state.activity.len() > 1024 {
            state.activity.pop_front();
        }
        let _ = self.activity_tx.send(event);

        let seat = state
            .players
            .iter()
            .find(|player| player.player_id == player_id)
            .map_or(0, |player| player.seat);
        self.log_transition(
            seat,
            state.round,
            player_id,
            &before_view,
            &action,
            &after_view,
        );

        let record = ActionRecord {
            ts: rfc3339_now(),
            round: state.round,
            state_version_before: before_version,
            state_version_after: after_version,
            player_id: player_id.to_string(),
            action_id: action_id.clone(),
            requested: action.clone(),
            observation_before: before_view,
            observation_after: Arc::clone(&after_view),
        };
        state.action_records.push_back(record);
        if state.action_records.len() > 1024 {
            state.action_records.pop_front();
        }

        let payload_json = serde_json::to_string(&action).unwrap_or_default();
        let cache = state.action_cache.entry(player_id).or_default();
        cache.push_back((
            action_id,
            CachedAction {
                payload_json,
                state_version: after_version,
                view: Arc::clone(&after_view),
            },
        ));
        if cache.len() > 256 {
            cache.pop_front();
        }

        ActionOutcome {
            state_version: after_version,
            view: after_view,
        }
    }

    pub fn apply_action(
        &self,
        player_id: Uuid,
        action_id: String,
        action: GameAction,
    ) -> Result<ActionOutcome, ActionError> {
        let mut state = self.lock_write();

        if !state
            .players
            .iter()
            .any(|player| player.player_id == player_id)
        {
            return Err(ActionError::NotAPlayer);
        }

        match state.phase {
            GamePhase::InProgress => {}
            GamePhase::RoundOver => return Err(ActionError::RoundOver),
            GamePhase::Finished => return Err(ActionError::GameFinished),
            _ => return Err(ActionError::InvalidRequest),
        }

        // Canonical payload JSON for conflict detection (DESIGN.md §4.6).
        let payload_json = serde_json::to_string(&action).unwrap_or_default();

        // Idempotency cache lookup.
        let cache_entry = state
            .action_cache
            .entry(player_id)
            .or_default()
            .iter()
            .find(|(cached_id, _)| cached_id == &action_id)
            .map(|(_, cached)| cached.clone());

        if let Some(cached) = cache_entry {
            if cached.payload_json != payload_json {
                return Err(ActionError::ActionIdConflict);
            }
            return Ok(ActionOutcome {
                state_version: cached.state_version,
                view: cached.view,
            });
        }

        let before_view = Arc::clone(&state.view);
        let before_version = state.state_version;

        // Resolve the acting player's hidden state.
        let hidden = match state.hidden.as_mut() {
            Some(hidden) => hidden,
            None => {
                return Err(ActionError::InvalidMove);
            }
        };

        let player_index = match hidden
            .players
            .iter()
            .position(|player| player.player_id == player_id.to_string())
        {
            Some(index) => index,
            None => {
                return Err(ActionError::InvalidMove);
            }
        };

        // DealWood is handled as its own action path.
        if let GameAction::DealWood = &action {
            let hand_len = hidden.players[player_index].hand.len();
            if hand_len == 0 {
                return Err(ActionError::InvalidMove);
            }
            let count = hand_len.min(3);
            {
                let player_state = &mut hidden.players[player_index];
                for _ in 0..count {
                    if let Some(card) = player_state.hand.pop() {
                        player_state.wood.push(card);
                    }
                }
            }

            state.state_version += 1;
            state.view = build_view(self.game_id, &self.config, &state);

            // Deal is not round-advancing progress: it must not bump the
            // progress epoch or reset the rotation count, so it can neither
            // invalidate nor suppress a scheduled rotation. It may only
            // latch-extend this epoch's cycle length, never shrink it.
            debug_assert!(!action.is_round_advancing());
            latch_stall_cycle_length(&mut state);
            self.maybe_schedule_stall(&mut state);

            let after_view = Arc::clone(&state.view);
            let after_version = state.state_version;

            if state.replaying {
                return Ok(ActionOutcome {
                    state_version: after_version,
                    view: after_view,
                });
            }

            let (summary, details) = describe_action_by_player_id(
                &action,
                &before_view,
                &after_view,
                &player_id.to_string(),
            );
            return Ok(self.finalize_action_tail(
                &mut state,
                player_id,
                action_id,
                action,
                before_version,
                before_view,
                after_view,
                after_version,
                summary,
                details,
            ));
        }

        // RecycleHand is handled as its own action path.
        if let GameAction::RecycleHand = &action {
            let hand_empty = hidden.players[player_index].hand.is_empty();
            let wood_nonempty = !hidden.players[player_index].wood.is_empty();
            if !(hand_empty && wood_nonempty) {
                return Err(ActionError::InvalidMove);
            }

            {
                let player_state = &mut hidden.players[player_index];
                player_state.hand = std::mem::take(&mut player_state.wood);
            }

            state.state_version += 1;
            state.view = build_view(self.game_id, &self.config, &state);

            // Recycle is not round-advancing progress either: like DealWood
            // it leaves the progress epoch and rotation count alone and
            // only latch-extends the cycle length for the unchanged epoch
            // (recycling Wood to empty must not collapse the cycle).
            debug_assert!(!action.is_round_advancing());
            latch_stall_cycle_length(&mut state);
            self.maybe_schedule_stall(&mut state);

            let after_view = Arc::clone(&state.view);
            let after_version = state.state_version;

            if state.replaying {
                return Ok(ActionOutcome {
                    state_version: after_version,
                    view: after_view,
                });
            }

            let (summary, details) = describe_action_by_player_id(
                &action,
                &before_view,
                &after_view,
                &player_id.to_string(),
            );
            return Ok(self.finalize_action_tail(
                &mut state,
                player_id,
                action_id,
                action,
                before_version,
                before_view,
                after_view,
                after_version,
                summary,
                details,
            ));
        }

        let mut played_card: Option<dutch_blitz_core::Card> = None;
        let mut dutch_target: Option<DutchTarget> = None;
        let mut is_valid = false;
        let mut source_post_index: Option<usize> = None;
        let mut source_wood = false;
        let mut is_move = false;
        let mut move_target_index: Option<usize> = None;

        match &action {
            GameAction::PlayToDutch {
                source: play_source,
                card_id: play_card_id,
                target_color: play_target_color,
            } => {
                let card_id = play_card_id.clone();
                let target_color = *play_target_color;
                match play_source {
                    ActionSource::Blitz => {
                        let blitz_top = hidden.players[player_index].blitz.last().cloned();
                        if let Some(top) = blitz_top {
                            if top.id == card_id {
                                let card_color = match top.color {
                                    dutch_blitz_core::Color::Blue => CardColor::Blue,
                                    dutch_blitz_core::Color::Red => CardColor::Red,
                                    dutch_blitz_core::Color::Yellow => CardColor::Yellow,
                                    dutch_blitz_core::Color::Green => CardColor::Green,
                                };
                                if card_color == target_color {
                                    if let Some(target) =
                                        dutch_target_for(&hidden.dutch_piles, &top, target_color)
                                    {
                                        is_valid = true;
                                        played_card = Some(top);
                                        dutch_target = Some(target);
                                    }
                                }
                            }
                        }
                    }
                    ActionSource::Post { index } => {
                        let idx = *index as usize;
                        let post_piles_len = hidden.players[player_index].post_piles.len();
                        if idx < post_piles_len {
                            let pile = &hidden.players[player_index].post_piles[idx];
                            if let Some(top) = pile.last().cloned() {
                                if top.id == card_id {
                                    let card_color = match top.color {
                                        dutch_blitz_core::Color::Blue => CardColor::Blue,
                                        dutch_blitz_core::Color::Red => CardColor::Red,
                                        dutch_blitz_core::Color::Yellow => CardColor::Yellow,
                                        dutch_blitz_core::Color::Green => CardColor::Green,
                                    };
                                    if card_color == target_color {
                                        if let Some(target) = dutch_target_for(
                                            &hidden.dutch_piles,
                                            &top,
                                            target_color,
                                        ) {
                                            is_valid = true;
                                            played_card = Some(top);
                                            source_post_index = Some(idx);
                                            dutch_target = Some(target);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    ActionSource::Wood => {
                        let wood_top = hidden.players[player_index].wood.last().cloned();
                        if let Some(top) = wood_top {
                            if top.id == card_id {
                                let card_color = match top.color {
                                    dutch_blitz_core::Color::Blue => CardColor::Blue,
                                    dutch_blitz_core::Color::Red => CardColor::Red,
                                    dutch_blitz_core::Color::Yellow => CardColor::Yellow,
                                    dutch_blitz_core::Color::Green => CardColor::Green,
                                };
                                if card_color == target_color {
                                    if let Some(target) =
                                        dutch_target_for(&hidden.dutch_piles, &top, target_color)
                                    {
                                        is_valid = true;
                                        played_card = Some(top);
                                        source_wood = true;
                                        dutch_target = Some(target);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            GameAction::DealWood => {
                // Handled by the early return above.
            }
            GameAction::RecycleHand => {
                // Handled by the early return above.
            }
            GameAction::MoveToPost {
                source: move_source,
                card_id: move_card_id,
                target_post,
            } => {
                is_move = true;
                let card_id = move_card_id.clone();
                let target_post_val = *target_post;

                let post_piles_len = hidden.players[player_index].post_piles.len();
                let target_idx = target_post_val as usize;
                if target_idx >= post_piles_len {
                    // invalid
                } else {
                    let target_pile = &hidden.players[player_index].post_piles[target_idx];
                    if target_pile.is_empty() {
                        // An empty target is only legal as a player-decision
                        // fill: the Blitz top onto the empty pile, in Manual
                        // mode. In Automatic mode empty piles never persist
                        // during play, and Wood/Post sources never fill.
                        if self.config.post_refill() == PostRefill::Manual
                            && matches!(move_source, ActionSource::Blitz)
                        {
                            if let Some(top) = hidden.players[player_index].blitz.last().cloned() {
                                if top.id == card_id {
                                    is_valid = true;
                                    played_card = Some(top);
                                    move_target_index = Some(target_idx);
                                }
                            }
                        } else if matches!(move_source, ActionSource::Post { .. }) {
                            // Pointless/illegal post-to-empty-post shuffle (e.g.
                            // moving the only card in a post to another empty
                            // post).
                            return Err(ActionError::InvalidMove);
                        }
                    } else {
                        if let Some(target_top) = target_pile.last().cloned() {
                            // accessible top from source
                            let source_top_opt = match move_source {
                                ActionSource::Blitz => {
                                    hidden.players[player_index].blitz.last().cloned()
                                }
                                ActionSource::Post { index } => {
                                    let idx = *index as usize;
                                    if idx < post_piles_len {
                                        hidden.players[player_index].post_piles[idx].last().cloned()
                                    } else {
                                        None
                                    }
                                }
                                ActionSource::Wood => {
                                    hidden.players[player_index].wood.last().cloned()
                                }
                            };
                            if let Some(top) = source_top_opt {
                                if top.id == card_id {
                                    // same post check
                                    let same_post = match move_source {
                                        ActionSource::Post { index } => {
                                            *index as usize == target_idx
                                        }
                                        _ => false,
                                    };
                                    if same_post {
                                        return Err(ActionError::InvalidMove);
                                    }
                                    let one_lower = top.number + 1 == target_top.number;
                                    let alt_gender =
                                        top.color.gender() != target_top.color.gender();
                                    if one_lower && alt_gender {
                                        is_valid = true;
                                        played_card = Some(top);
                                        move_target_index = Some(target_idx);
                                        source_post_index = match move_source {
                                            ActionSource::Post { index } => Some(*index as usize),
                                            _ => None,
                                        };
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        if !is_valid {
            return Err(ActionError::InvalidMove);
        }

        // Apply the mutation.
        let played = match played_card {
            Some(card) => card,
            None => {
                return Err(ActionError::InvalidMove);
            }
        };

        if is_move {
            // Remove the card from its source.
            if let GameAction::MoveToPost {
                source: move_source,
                ..
            } = &action
            {
                match move_source {
                    ActionSource::Blitz => {
                        let player_state = &mut hidden.players[player_index];
                        player_state.blitz.pop();
                    }
                    ActionSource::Post { index } => {
                        let idx = *index as usize;
                        let player_state = &mut hidden.players[player_index];
                        player_state.post_piles[idx].pop();
                        // Automatic mode only: refill a now-empty source Post
                        // Pile from the Blitz top. In Manual mode the pile
                        // stays empty until the player fills it.
                        if self.config.post_refill() == PostRefill::Automatic
                            && player_state.post_piles[idx].is_empty()
                            && !player_state.blitz.is_empty()
                        {
                            if let Some(refill) = player_state.blitz.pop() {
                                player_state.post_piles[idx].push(refill);
                            }
                        }
                    }
                    ActionSource::Wood => {
                        let player_state = &mut hidden.players[player_index];
                        player_state.wood.pop();
                    }
                }
            }
            // Append to the target Post Pile.
            if let Some(tidx) = move_target_index {
                let player_state = &mut hidden.players[player_index];
                player_state.post_piles[tidx].push(played.clone());
            }
        } else {
            // Play to Dutch.
            if let Some(idx) = source_post_index {
                let player_state = &mut hidden.players[player_index];
                player_state.post_piles[idx].pop();
                // Automatic mode only (see the MoveToPost refill above).
                if self.config.post_refill() == PostRefill::Automatic
                    && player_state.post_piles[idx].is_empty()
                    && !player_state.blitz.is_empty()
                {
                    if let Some(refill) = player_state.blitz.pop() {
                        player_state.post_piles[idx].push(refill);
                    }
                }
            } else if source_wood {
                let player_state = &mut hidden.players[player_index];
                player_state.wood.pop();
            } else {
                let player_state = &mut hidden.players[player_index];
                player_state.blitz.pop();
            }

            match dutch_target {
                Some(DutchTarget::Existing(idx)) => {
                    if let Some(pile) = hidden.dutch_piles.get_mut(idx) {
                        pile.cards.push(played.clone());
                    } else {
                        return Err(ActionError::InvalidMove);
                    }
                }
                Some(DutchTarget::New) => {
                    hidden.dutch_piles.push(dutch_blitz_core::DutchPile {
                        color: played.color,
                        cards: vec![played.clone()],
                    });
                }
                None => {
                    return Err(ActionError::InvalidMove);
                }
            }
        }

        let blitz_now_empty = hidden.players[player_index].blitz.is_empty();

        state.state_version += 1;
        state.view = build_view(self.game_id, &self.config, &state);

        // An accepted Dutch play or Post move is round-advancing progress
        // (classified authoritatively by `GameAction::is_round_advancing`):
        // bump the epoch, invalidating any scheduled rotation, and restart
        // the rotation cycle from the current Wood piles. Deal/Recycle are
        // handled above and never reach this path.
        debug_assert!(action.is_round_advancing());
        if action.is_round_advancing() {
            mark_progress(&mut state);
        }

        if !blitz_now_empty {
            self.maybe_schedule_stall(&mut state);
        }

        // Round-end guard: if Blitz is now empty, end the round through the
        // shared finish-or-round-over path (a stall end uses it too).
        if blitz_now_empty {
            self.end_round_after_scoring(&mut state, RoundEndCause::Blitz(player_id));
        }

        let after_view = Arc::clone(&state.view);
        let after_version = state.state_version;

        if state.replaying {
            return Ok(ActionOutcome {
                state_version: after_version,
                view: after_view,
            });
        }

        // Emit activity event.
        let (summary, details) = describe_action_by_player_id(
            &action,
            &before_view,
            &after_view,
            &player_id.to_string(),
        );

        state.activity_seq += 1;
        let player_name = state
            .players
            .iter()
            .find(|player| player.player_id == player_id)
            .map_or_else(String::new, |player| player.name.clone());
        let event = ActivityEvent {
            seq: state.activity_seq,
            ts: rfc3339_now(),
            game_id: self.game_id.to_string(),
            round: state.round,
            kind: "action".to_owned(),
            state_version: after_version,
            player: Some(ActivityPlayer {
                id: player_id.to_string(),
                name: player_name.clone(),
            }),
            summary,
            details,
        };
        state.activity.push_back(event.clone());
        if state.activity.len() > 1024 {
            state.activity.pop_front();
        }
        let _ = self.activity_tx.send(event);

        let seat = state
            .players
            .iter()
            .find(|player| player.player_id == player_id)
            .map_or(0, |player| player.seat);
        self.log_transition(
            seat,
            state.round,
            player_id,
            &before_view,
            &action,
            &after_view,
        );

        // Action record (public observations only).
        let record = ActionRecord {
            ts: rfc3339_now(),
            round: state.round,
            state_version_before: before_version,
            state_version_after: after_version,
            player_id: player_id.to_string(),
            action_id: action_id.clone(),
            requested: action.clone(),
            observation_before: before_view,
            observation_after: Arc::clone(&after_view),
        };
        state.action_records.push_back(record);
        if state.action_records.len() > 1024 {
            state.action_records.pop_front();
        }

        // Cache the response.
        let cache = state.action_cache.entry(player_id).or_default();
        cache.push_back((
            action_id,
            CachedAction {
                payload_json,
                state_version: after_version,
                view: Arc::clone(&after_view),
            },
        ));
        if cache.len() > 256 {
            cache.pop_front();
        }

        Ok(ActionOutcome {
            state_version: after_version,
            view: after_view,
        })
    }

    /// Loads a round-start hidden snapshot into this slot for replay.
    ///
    /// Returns an error if any player id in the snapshot is not a valid UUID.
    pub fn load_hidden_state(
        &self,
        hidden: dutch_blitz_core::HiddenGameState,
    ) -> Result<(), String> {
        // Validate player ids up front.
        for hp in &hidden.players {
            Uuid::parse_str(&hp.player_id).map_err(|err| err.to_string())?;
        }

        let mut state = self.lock_write();
        state.phase = GamePhase::InProgress;
        state.round = hidden.round;
        state.hidden = Some(hidden);
        state.blitzer = None;
        state.winners = Vec::new();
        state.replaying = true;
        // Replay load resets progress (epoch/count/cycle) and drops any
        // pending live stall check: replay reconstructs state from action
        // records and must not rotate in the background.
        reset_progress(&mut state);

        // Clear stale buffers/cache from earlier runs.
        state.activity.clear();
        state.action_records.clear();
        state.action_cache.clear();
        state.activity_seq = 0;
        state.registered.clear();

        let player_infos: Vec<(Uuid, String, u8)> = state
            .hidden
            .as_ref()
            .map(|h| {
                h.players
                    .iter()
                    .map(|hp| {
                        (
                            Uuid::parse_str(&hp.player_id).unwrap(),
                            hp.player_id.clone(),
                            hp.seat,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();

        state.players.clear();
        state.cumulative_scores.clear();
        state.round_scores.clear();
        for (pid, name, seat) in player_infos {
            state.players.push(PlayerRecord {
                player_id: pid,
                name,
                seat,
                deck_design: DeckDesign::for_seat(seat).unwrap_or(DeckDesign::Pump),
                token: Uuid::nil(),
            });
            state.cumulative_scores.push(0);
            state.round_scores.push(0);
        }

        state.state_version = 0;
        state.started_at = None;
        state.view = build_view(self.game_id, &self.config, &state);
        Ok(())
    }

    /// Replays a sequence of logged actions on top of a round-start hidden
    /// snapshot and returns the computed public view after each action.
    ///
    /// Returns an error with a diagnostic if an action cannot be applied.
    pub fn replay(
        &self,
        hidden_start: dutch_blitz_core::HiddenGameState,
        actions: &[(String, String, GameAction)],
    ) -> Result<Vec<Arc<PublicGameView>>, String> {
        self.load_hidden_state(hidden_start)?;
        let mut views = Vec::with_capacity(actions.len());
        for (player_id, action_id, action) in actions {
            let pid = Uuid::parse_str(player_id).map_err(|err| err.to_string())?;
            match self.apply_action(pid, action_id.clone(), action.clone()) {
                Ok(outcome) => views.push(outcome.view),
                Err(err) => {
                    return Err(format!(
                        "replay failed for player {player_id} action {action_id}: {err}"
                    ))
                }
            }
        }
        Ok(views)
    }

    /// Replays and verifies that each computed view matches the expected
    /// public after-view. Returns a diagnostic on the first mismatch.
    pub fn replay_verify(
        &self,
        hidden_start: dutch_blitz_core::HiddenGameState,
        actions: &[(String, String, GameAction)],
        expected_after: &[Arc<PublicGameView>],
    ) -> Result<(), String> {
        let actual = self.replay(hidden_start, actions)?;
        for (index, (got, want)) in actual.iter().zip(expected_after.iter()).enumerate() {
            if got != want {
                return Err(format!(
                    "replay mismatch at action {index}: computed view differs from logged after-view"
                ));
            }
        }
        if actual.len() != expected_after.len() {
            return Err(format!(
                "replay length mismatch: {} computed vs {} expected",
                actual.len(),
                expected_after.len()
            ));
        }
        Ok(())
    }

    /// Returns recent activity events (oldest first).
    pub fn activity(&self) -> Vec<ActivityEvent> {
        self.lock_read().activity.iter().cloned().collect()
    }

    /// Returns recent per-action records (oldest first).
    pub fn action_records(&self) -> Vec<ActionRecord> {
        self.lock_read().action_records.iter().cloned().collect()
    }

    /// Subscribes to the live activity broadcast.
    pub fn subscribe_activity(&self) -> broadcast::Receiver<ActivityEvent> {
        self.activity_tx.subscribe()
    }

    /// Returns the IDs of the hidden (below-top) Blitz cards for every player.
    ///
    /// Debug/test-only: lets hidden-information safety tests assert that these
    /// IDs never appear in the serialized public view. Compiled out of default
    /// release builds so hidden card identities stay private in production;
    /// available in debug builds, `cfg(test)`, or with the `test-util` feature.
    #[cfg(any(test, feature = "test-util", debug_assertions))]
    pub fn hidden_blitz_card_ids(&self) -> Vec<String> {
        self.lock_read()
            .hidden
            .as_ref()
            .map(|hidden| {
                hidden
                    .players
                    .iter()
                    .flat_map(|player| {
                        player
                            .blitz
                            .iter()
                            .take(player.blitz.len().saturating_sub(1))
                            .map(|card| card.id.clone())
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Adds a player to the game.
    ///
    /// # Errors
    ///
    /// Returns [`JoinError::GameFull`] once the configured roster is complete
    /// and [`JoinError::NotAcceptingPlayers`] once the game has started or
    /// finished.
    pub fn join(&self, name: String) -> Result<JoinOutcome, JoinError> {
        let mut state = self.lock_write();

        match state.phase {
            GamePhase::Waiting => {}
            GamePhase::Ready => return Err(JoinError::GameFull),
            GamePhase::InProgress | GamePhase::RoundOver | GamePhase::Finished => {
                return Err(JoinError::NotAcceptingPlayers);
            }
        }

        let player_count = self.config.player_count().get() as usize;
        if state.players.len() >= player_count {
            return Err(JoinError::GameFull);
        }

        let seat = state.players.len() as u8;
        let player_id = Uuid::new_v4();
        let token = Uuid::new_v4();
        let deck_design = DeckDesign::for_seat(seat).unwrap_or(DeckDesign::Pump);
        let logged_name = name.clone();
        state.players.push(PlayerRecord {
            player_id,
            name,
            seat,
            deck_design,
            token,
        });
        state.cumulative_scores.push(0);
        state.round_scores.push(0);
        state.state_version += 1;
        if state.players.len() == player_count {
            state.phase = GamePhase::Ready;
            // A fresh barrier starts in the pending state.
            let _ = self.start_tx.send(StartSignal::Pending);
        }
        state.view = build_view(self.game_id, &self.config, &state);

        self.log_event(GameLogEvent::PlayerJoined {
            game_id: self.game_id,
            player_id,
            name: logged_name,
            seat,
            deck_design,
        });

        Ok(JoinOutcome {
            player_id,
            token,
            seat,
            deck_design,
        })
    }

    /// Registers a player for the current barrier and waits for its release.
    ///
    /// The first caller to complete the roster transitions the game to
    /// `in_progress`, publishes one shared view and timestamp, and releases
    /// everyone who is waiting. A caller that times out keeps its registration:
    /// the barrier is not corrupted and a later start can still succeed.
    ///
    /// # Errors
    ///
    /// Returns [`StartError::NotAPlayer`] when the token does not belong to this
    /// game, [`StartError::NotReady`] while the roster is incomplete,
    /// [`StartError::AlreadyStarted`] after the barrier released,
    /// [`StartError::Finished`] once the game is over, and
    /// [`StartError::Timeout`] when `timeout` elapses first.
    pub async fn start(&self, token: Uuid, timeout: Duration) -> Result<StartOutcome, StartError> {
        // Subscribe before registering so a release landing between the state
        // check and the wait cannot be missed.
        let mut receiver = self.start_tx.subscribe();

        let player_id = {
            let state = self.lock_read();
            state
                .players
                .iter()
                .find(|player| player.token == token)
                .map(|player| player.player_id)
                .ok_or(StartError::NotAPlayer)?
        };

        let released = {
            let mut state = self.lock_write();

            match state.phase {
                GamePhase::Waiting => return Err(StartError::NotReady),
                GamePhase::InProgress => return Err(StartError::AlreadyStarted),
                GamePhase::Finished => return Err(StartError::Finished),
                GamePhase::Ready | GamePhase::RoundOver => {}
            }

            // Reset a stale release signal so a new barrier does not reuse the
            // previous round's view/timestamp. Only the first registration of a
            // barrier performs the reset.
            if state.registered.is_empty() {
                let _ = self.start_tx.send(StartSignal::Pending);
            }

            if !state.registered.contains(&player_id) {
                state.registered.push(player_id);
            }

            if state.registered.len() >= self.config.player_count().get() as usize {
                let started_at = rfc3339_now();
                state.phase = GamePhase::InProgress;
                state.round += 1;
                state.state_version += 1;
                state.started_at = Some(started_at.clone());
                state.registered.clear();
                state.blitzer = None;
                state.winners = Vec::new();
                state.round_scores = vec![0; state.players.len()];

                // Deal the round deterministically from the resolved seed.
                let seed = self.config.seed().unwrap_or(0);
                let players: Vec<(String, u8)> = state
                    .players
                    .iter()
                    .map(|player| (player.player_id.to_string(), player.seat))
                    .collect();
                state.hidden = Some(deal_round(
                    seed,
                    state.round,
                    &players,
                    self.config.post_piles(),
                ));
                state.view = build_view(self.game_id, &self.config, &state);

                // A new round is progress: advance the epoch (dropping any
                // stale check from the previous round via rescheduling) and
                // latch a fresh cycle for the newly dealt Wood piles.
                mark_progress(&mut state);
                self.maybe_schedule_stall(&mut state);

                tracing::info!(
                    game_id = %self.game_id,
                    round = state.round,
                    seed = seed,
                    hidden_state = %serde_json::to_string(&state.hidden).unwrap_or_else(|err| {
                        tracing::warn!(error = %err, "failed to serialize hidden state for round_start");
                        String::new()
                    }),
                    public_view = %serde_json::to_string(&state.view).unwrap_or_else(|err| {
                        tracing::warn!(error = %err, "failed to serialize public view for round_start");
                        String::new()
                    }),
                    "round_start"
                );

                if let Some(hidden) = state.hidden.clone() {
                    self.log_event(GameLogEvent::RoundStart {
                        game_id: self.game_id,
                        round: state.round,
                        seed,
                        hidden,
                        public_view: Arc::clone(&state.view),
                    });
                }

                let release = StartRelease {
                    view: Arc::clone(&state.view),
                    started_at,
                };
                let outcome = StartOutcome {
                    player_id,
                    view: Arc::clone(&release.view),
                    started_at: release.started_at.clone(),
                };
                // Waiting receivers are optional: the releasing caller returns
                // directly, and a missing receiver only means nobody is waiting.
                let _ = self.start_tx.send(StartSignal::Started(release));
                Some(outcome)
            } else {
                None
            }
        };

        if let Some(outcome) = released {
            return Ok(outcome);
        }

        match tokio::time::timeout(timeout, wait_for_release(&mut receiver, player_id)).await {
            Ok(Ok(outcome)) => Ok(outcome),
            Ok(Err(_)) => Err(StartError::Internal),
            Err(_) => Err(StartError::Timeout),
        }
    }

    fn lock_read(&self) -> std::sync::RwLockReadGuard<'_, GameState> {
        self.state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_write(&self) -> std::sync::RwLockWriteGuard<'_, GameState> {
        self.state
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

async fn wait_for_release(
    receiver: &mut watch::Receiver<StartSignal>,
    player_id: Uuid,
) -> Result<StartOutcome, watch::error::RecvError> {
    loop {
        let current = receiver.borrow_and_update().clone();
        if let StartSignal::Started(release) = current {
            return Ok(StartOutcome {
                player_id,
                view: release.view,
                started_at: release.started_at,
            });
        }
        receiver.changed().await?;
    }
}

fn build_view(game_id: Uuid, config: &GameConfig, state: &GameState) -> Arc<PublicGameView> {
    let post_pile_count = config.post_piles() as usize;

    let players = state
        .players
        .iter()
        .map(|player| {
            if let Some(hidden) = state.hidden.as_ref() {
                if let Some(hidden_player) = hidden
                    .players
                    .iter()
                    .find(|candidate| candidate.player_id == player.player_id.to_string())
                {
                    return PlayerView {
                        player_id: player.player_id.to_string(),
                        name: player.name.clone(),
                        seat: player.seat,
                        deck_design: player.deck_design,
                        post_piles: hidden_player
                            .post_piles
                            .iter()
                            .map(|pile| pile.iter().map(public_card).collect())
                            .collect(),
                        blitz_count: hidden_player.blitz.len(),
                        blitz_top: hidden_player.blitz.last().map(public_card),
                        wood_count: hidden_player.wood.len(),
                        wood_top: hidden_player.wood.last().map(public_card),
                        hand_count: hidden_player.hand.len(),
                    };
                }
            }

            PlayerView {
                player_id: player.player_id.to_string(),
                name: player.name.clone(),
                seat: player.seat,
                deck_design: player.deck_design,
                post_piles: vec![Vec::new(); post_pile_count],
                blitz_count: 0,
                blitz_top: None,
                wood_count: 0,
                wood_top: None,
                hand_count: 0,
            }
        })
        .collect();

    let dutch_piles = state
        .hidden
        .as_ref()
        .map(|hidden| {
            let mut blue = Vec::new();
            let mut red = Vec::new();
            let mut yellow = Vec::new();
            let mut green = Vec::new();
            for pile in &hidden.dutch_piles {
                let view = dutch_pile_view(&pile.cards);
                match pile.color {
                    dutch_blitz_core::Color::Blue => blue.push(view),
                    dutch_blitz_core::Color::Red => red.push(view),
                    dutch_blitz_core::Color::Yellow => yellow.push(view),
                    dutch_blitz_core::Color::Green => green.push(view),
                }
            }
            DutchPilesView {
                blue,
                red,
                yellow,
                green,
            }
        })
        .unwrap_or_else(DutchPilesView::empty);

    let scores = state
        .players
        .iter()
        .enumerate()
        .map(|(index, player)| PlayerScoreView {
            player_id: player.player_id.to_string(),
            name: player.name.clone(),
            score: state.cumulative_scores.get(index).copied().unwrap_or(0),
            round_score: state.round_scores.get(index).copied().unwrap_or(0),
        })
        .collect();

    Arc::new(PublicGameView {
        game_id: game_id.to_string(),
        phase: state.phase,
        round: state.round,
        target_score: config.target_score(),
        post_refill: config.post_refill(),
        state_version: state.state_version,
        started_at: state.started_at.clone(),
        scores,
        dutch_piles,
        players,
        blitzer: state.blitzer.map(|id| id.to_string()),
        winners: state.winners.iter().map(|id| id.to_string()).collect(),
    })
}

fn public_card(card: &dutch_blitz_core::Card) -> PublicCard {
    PublicCard {
        id: card.id.clone(),
        owner: card.owner.clone(),
        color: match card.color {
            dutch_blitz_core::Color::Blue => CardColor::Blue,
            dutch_blitz_core::Color::Red => CardColor::Red,
            dutch_blitz_core::Color::Yellow => CardColor::Yellow,
            dutch_blitz_core::Color::Green => CardColor::Green,
        },
        number: card.number,
    }
}

fn dutch_pile_view(cards: &[dutch_blitz_core::Card]) -> dutch_blitz_protocol::DutchPileView {
    dutch_blitz_protocol::DutchPileView {
        cards: cards.iter().map(public_card).collect(),
        top: cards.last().map(|card| card.number),
        complete: cards.last().map(|card| card.number == 10).unwrap_or(false),
    }
}

/// Formats the current wall-clock time as RFC 3339 UTC with millisecond precision.
pub(crate) fn rfc3339_now() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format_rfc3339(now.as_secs(), now.subsec_millis())
}

/// Formats whole seconds since the Unix epoch as RFC 3339 UTC.
fn format_rfc3339(unix_seconds: u64, millis: u32) -> String {
    let days = i64::try_from(unix_seconds / 86_400).unwrap_or(i64::MAX);
    let seconds_of_day = unix_seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3_600;
    let minute = (seconds_of_day % 3_600) / 60;
    let second = seconds_of_day % 60;

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// Converts days since the Unix epoch into a proleptic Gregorian date.
///
/// Uses Howard Hinnant's `civil_from_days` algorithm so the server needs no
/// time-formatting dependency.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };

    (year, month as u32, day as u32)
}

/// Scores the current round into `state.round_scores` and accumulates into
/// `state.cumulative_scores`. Sets nothing else.
fn score_round(state: &mut GameState) {
    let n = state.players.len();
    let mut round_scores = vec![0i32; n];
    if let Some(hidden) = state.hidden.as_ref() {
        for pile in &hidden.dutch_piles {
            for card in &pile.cards {
                if let Some(index) = state
                    .players
                    .iter()
                    .position(|player| player.player_id.to_string() == card.owner)
                {
                    round_scores[index] += 1;
                }
            }
        }
        for (index, player) in state.players.iter().enumerate() {
            if let Some(hidden_player) = hidden
                .players
                .iter()
                .find(|candidate| candidate.player_id == player.player_id.to_string())
            {
                round_scores[index] -= 2 * (hidden_player.blitz.len() as i32);
            }
        }
    }
    state.round_scores = round_scores.clone();
    for index in 0..n {
        state.cumulative_scores[index] += round_scores[index];
    }
}

/// Momentary stall cycle length for `hidden`: the longest Wood Pile, or 1
/// when no pile holds a card (a one-tick cycle still ends a terminal stall).
fn stall_cycle_length_for(hidden: Option<&dutch_blitz_core::HiddenGameState>) -> u32 {
    let max_wood = hidden.map_or(0, |hidden| {
        hidden
            .players
            .iter()
            .map(|player| player.wood.len() as u32)
            .max()
            .unwrap_or(0)
    });
    if max_wood == 0 {
        1
    } else {
        max_wood
    }
}

/// Latch-extends the current epoch's cycle length from momentary Wood sizes:
/// the cycle may grow when dealing enlarges a pile, but never shrinks
/// mid-epoch (e.g. when a recycle temporarily empties every pile).
fn latch_stall_cycle_length(state: &mut GameState) {
    state.stall_cycle_length = state
        .stall_cycle_length
        .max(stall_cycle_length_for(state.hidden.as_ref()));
}

/// Returns whether some undealt hand could be dealt into a rotatable Wood
/// Pile (longer than one card) right now.
fn can_recreate_rotatable_wood(hidden: &dutch_blitz_core::HiddenGameState) -> bool {
    hidden.players.iter().any(|player| {
        let dealt = player.hand.len().min(3);
        !player.hand.is_empty() && player.wood.len() + dealt > 1
    })
}

/// Aborts and drops the pending stall task, if any.
fn abort_stall_task(state: &mut GameState) {
    if let Some((_, pending)) = state.stall_task.take() {
        pending.abort();
    }
}

/// Marks round-advancing progress: bumps the progress epoch (invalidating
/// any check scheduled for the old epoch), resets the rotation tick count,
/// and latches a fresh cycle length from the current Wood piles. Called
/// only for accepted round-advancing actions and at round starts; scoring
/// alone never calls this.
fn mark_progress(state: &mut GameState) {
    state.progress_epoch = state.progress_epoch.wrapping_add(1);
    state.stall_rotation_count = 0;
    state.stall_cycle_length = stall_cycle_length_for(state.hidden.as_ref());
}

/// Resets progress tracking for a replay load: epoch zero, no ticks, a
/// one-tick cycle, and no pending live stall check.
fn reset_progress(state: &mut GameState) {
    state.progress_epoch = 0;
    state.stall_rotation_count = 0;
    state.stall_cycle_length = 1;
    abort_stall_task(state);
}

/// Target selection for a Dutch play: extend an existing pile or start a new one.
#[derive(Debug, Clone, Copy)]
enum DutchTarget {
    /// Extend the pile at this index.
    Existing(usize),
    /// Start a new pile (always legal for a 1).
    New,
}

/// Returns the Dutch target for `card` against `piles`, or `None` when the
/// play is not legal. A 1 always starts a new pile; any other number extends
/// the first same-color pile whose top is exactly one lower.
fn dutch_target_for(
    piles: &[dutch_blitz_core::DutchPile],
    card: &dutch_blitz_core::Card,
    target_color: CardColor,
) -> Option<DutchTarget> {
    // Color must match.
    let card_color = match card.color {
        dutch_blitz_core::Color::Blue => CardColor::Blue,
        dutch_blitz_core::Color::Red => CardColor::Red,
        dutch_blitz_core::Color::Yellow => CardColor::Yellow,
        dutch_blitz_core::Color::Green => CardColor::Green,
    };
    if card_color != target_color {
        return None;
    }
    if card.number == 1 {
        return Some(DutchTarget::New);
    }
    piles
        .iter()
        .position(|pile| pile.accepts(card))
        .map(DutchTarget::Existing)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(player_count: u8) -> GameConfig {
        GameConfig::new(player_count, 75, Some(1234)).expect("valid test config")
    }

    fn join(slot: &GameSlot, name: &str) -> JoinOutcome {
        slot.join(name.to_owned()).expect("join should succeed")
    }

    async fn start_two(first_name: &str, second_name: &str) -> (Arc<GameSlot>, Uuid, Uuid) {
        start_two_with_grace(first_name, second_name, Duration::from_secs(60)).await
    }

    /// Starts a two-player game with an explicit stall grace and the
    /// self-reference background stall tasks need to reach the slot.
    async fn start_two_with_grace(
        first_name: &str,
        second_name: &str,
        grace: Duration,
    ) -> (Arc<GameSlot>, Uuid, Uuid) {
        start_two_with_config(config(2), first_name, second_name, grace).await
    }

    /// Starts a two-player game from an explicit config (used to pin the
    /// legacy Automatic refill mode in refill-asserting tests).
    async fn start_two_with_config(
        game_config: GameConfig,
        first_name: &str,
        second_name: &str,
        grace: Duration,
    ) -> (Arc<GameSlot>, Uuid, Uuid) {
        let slot = Arc::new(GameSlot::new_with_stall_grace(game_config, grace));
        slot.set_self_ref(Arc::clone(&slot));
        let first = join(&slot, first_name);
        let second = join(&slot, second_name);
        let first_id = first.player_id;
        let second_id = second.player_id;
        let second_token = second.token;
        let first_slot = Arc::clone(&slot);
        let second_slot = Arc::clone(&slot);
        tokio::join!(
            async move {
                first_slot
                    .start(first.token, Duration::from_secs(5))
                    .await
                    .expect("first start")
            },
            async move {
                second_slot
                    .start(second_token, Duration::from_secs(5))
                    .await
                    .expect("second start")
            },
        );
        (slot, first_id, second_id)
    }

    fn hidden_card(
        owner: &str,
        color: dutch_blitz_core::Color,
        number: u8,
    ) -> dutch_blitz_core::Card {
        dutch_blitz_core::Card {
            id: format!("{owner}:{}:{number}", color.as_str()),
            owner: owner.to_owned(),
            color,
            number,
        }
    }

    fn set_hidden<F>(slot: &GameSlot, player_id: Uuid, mutate: F)
    where
        F: FnOnce(&mut dutch_blitz_core::PlayerState, &mut Vec<dutch_blitz_core::DutchPile>),
    {
        let mut state = slot.lock_write();
        let hidden = state.hidden.as_mut().expect("round should be dealt");
        let index = hidden
            .players
            .iter()
            .position(|player| player.player_id == player_id.to_string())
            .expect("player should be in hidden state");
        let dutch_piles = &mut hidden.dutch_piles;
        let player = &mut hidden.players[index];
        mutate(player, dutch_piles);
        state.view = build_view(slot.game_id(), &slot.config(), &state);
    }

    fn last_activity(slot: &GameSlot) -> ActivityEvent {
        slot.activity().pop().expect("activity event")
    }

    #[test]
    fn join_assigns_seats_tokens_and_deck_designs_in_order() {
        let slot = GameSlot::new(config(4));

        let first = join(&slot, "Alice");
        let second = join(&slot, "Bob");
        let third = join(&slot, "Cara");
        let fourth = join(&slot, "Dan");

        assert_eq!(first.seat, 0);
        assert_eq!(second.seat, 1);
        assert_eq!(third.seat, 2);
        assert_eq!(fourth.seat, 3);
        assert_eq!(first.deck_design, DeckDesign::Pump);
        assert_eq!(second.deck_design, DeckDesign::Carriage);
        assert_eq!(third.deck_design, DeckDesign::Pail);
        assert_eq!(fourth.deck_design, DeckDesign::Plow);
        assert_ne!(first.player_id, second.player_id);
        assert_ne!(first.token, second.token);
    }

    #[test]
    fn join_makes_the_game_ready_exactly_when_full() {
        let slot = GameSlot::new(config(2));

        join(&slot, "Alice");
        assert_eq!(slot.view().phase, GamePhase::Waiting);

        join(&slot, "Bob");
        assert_eq!(slot.view().phase, GamePhase::Ready);
    }

    #[tokio::test]
    async fn join_rejects_a_full_roster_and_a_started_game() {
        let slot = Arc::new(GameSlot::new(config(2)));
        let first = join(&slot, "Alice");
        let second = join(&slot, "Bob");

        assert_eq!(slot.join("Carol".to_owned()), Err(JoinError::GameFull));

        let alice_slot = Arc::clone(&slot);
        let bob_slot = Arc::clone(&slot);
        let (alice_start, bob_start) = tokio::join!(
            async move { alice_slot.start(first.token, Duration::from_secs(5)).await },
            async move { bob_slot.start(second.token, Duration::from_secs(5)).await },
        );
        assert_eq!(
            alice_start.expect("alice start").view.state_version,
            bob_start.expect("bob start").view.state_version
        );

        assert_eq!(
            slot.join("Carol".to_owned()),
            Err(JoinError::NotAcceptingPlayers)
        );
    }

    #[tokio::test]
    async fn start_rejects_unknown_tokens_and_waiting_games() {
        let slot = GameSlot::new(config(2));
        let alice = join(&slot, "Alice");

        assert_eq!(
            slot.start(Uuid::new_v4(), Duration::from_millis(1)).await,
            Err(StartError::NotAPlayer)
        );
        assert_eq!(
            slot.start(alice.token, Duration::from_millis(1)).await,
            Err(StartError::NotReady)
        );
    }

    #[tokio::test]
    async fn start_releases_every_caller_with_one_version_and_timestamp() {
        let slot = Arc::new(GameSlot::new(config(2)));
        let alice = join(&slot, "Alice");
        let bob = join(&slot, "Bob");

        let alice_slot = Arc::clone(&slot);
        let alice_token = alice.token;
        let first =
            tokio::spawn(
                async move { alice_slot.start(alice_token, Duration::from_secs(5)).await },
            );

        let bob_slot = Arc::clone(&slot);
        let bob_token = bob.token;
        let second =
            tokio::spawn(async move { bob_slot.start(bob_token, Duration::from_secs(5)).await });

        let first = first
            .await
            .expect("alice task should join")
            .expect("alice start");
        let second = second
            .await
            .expect("bob task should join")
            .expect("bob start");

        assert_eq!(first.view.state_version, second.view.state_version);
        assert_eq!(first.started_at, second.started_at);
        assert_eq!(first.view.phase, GamePhase::InProgress);
        assert_eq!(first.view.round, 1);
        assert_eq!(
            first.view.started_at.as_deref(),
            Some(first.started_at.as_str())
        );
    }

    #[tokio::test]
    async fn duplicate_starts_do_not_double_count_the_barrier() {
        let slot = Arc::new(GameSlot::new(config(2)));
        let alice = join(&slot, "Alice");
        let bob = join(&slot, "Bob");

        let one = {
            let slot = Arc::clone(&slot);
            tokio::spawn(async move { slot.start(alice.token, Duration::from_secs(5)).await })
        };
        let two = {
            let slot = Arc::clone(&slot);
            tokio::spawn(async move { slot.start(alice.token, Duration::from_secs(5)).await })
        };
        let three = {
            let slot = Arc::clone(&slot);
            tokio::spawn(async move { slot.start(bob.token, Duration::from_secs(5)).await })
        };

        let outcomes: Vec<StartOutcome> = vec![
            one.await.expect("task").expect("start"),
            two.await.expect("task").expect("start"),
            three.await.expect("task").expect("start"),
        ];

        let version = outcomes[0].view.state_version;
        let started_at = &outcomes[0].started_at;
        for outcome in &outcomes {
            assert_eq!(outcome.view.state_version, version);
            assert_eq!(&outcome.started_at, started_at);
        }
    }

    #[tokio::test]
    async fn a_timed_out_call_still_allows_a_later_successful_start() {
        let slot = Arc::new(GameSlot::new(config(2)));
        let alice = join(&slot, "Alice");
        let bob = join(&slot, "Bob");

        let timed_out = slot
            .start(alice.token, Duration::from_millis(50))
            .await
            .expect_err("one player alone must time out");
        assert_eq!(timed_out, StartError::Timeout);
        assert_eq!(slot.view().phase, GamePhase::Ready);

        let alice_slot = Arc::clone(&slot);
        let alice_token = alice.token;
        let later_alice =
            tokio::spawn(
                async move { alice_slot.start(alice_token, Duration::from_secs(5)).await },
            );
        let bob_slot = Arc::clone(&slot);
        let bob_token = bob.token;
        let later_bob =
            tokio::spawn(async move { bob_slot.start(bob_token, Duration::from_secs(5)).await });

        let alice_outcome = later_alice.await.expect("task").expect("later alice start");
        let bob_outcome = later_bob.await.expect("task").expect("later bob start");
        assert_eq!(
            alice_outcome.view.state_version,
            bob_outcome.view.state_version
        );
        assert_eq!(alice_outcome.started_at, bob_outcome.started_at);
    }

    #[tokio::test]
    async fn a_second_start_after_release_is_already_started() {
        let slot = Arc::new(GameSlot::new(config(2)));
        let alice = join(&slot, "Alice");
        let bob = join(&slot, "Bob");

        let alice_slot = Arc::clone(&slot);
        let bob_slot = Arc::clone(&slot);
        let (alice_outcome, bob_outcome) = tokio::join!(
            async move { alice_slot.start(alice.token, Duration::from_secs(5)).await },
            async move { bob_slot.start(bob.token, Duration::from_secs(5)).await },
        );
        assert_eq!(
            alice_outcome.expect("alice start").view.state_version,
            bob_outcome.expect("bob start").view.state_version
        );
        assert_eq!(slot.view().phase, GamePhase::InProgress);

        assert_eq!(
            slot.start(alice.token, Duration::from_millis(1)).await,
            Err(StartError::AlreadyStarted)
        );
    }

    #[tokio::test]
    async fn a_finished_game_rejects_start() {
        let slot = GameSlot::new(config(2));
        let alice = join(&slot, "Alice");
        join(&slot, "Bob");

        {
            let mut state = slot.lock_write();
            state.phase = GamePhase::Finished;
            state.round = 1;
            state.started_at = Some("2026-11-20T00:00:00.000Z".to_owned());
        }

        assert_eq!(
            slot.start(alice.token, Duration::from_millis(1)).await,
            Err(StartError::Finished)
        );
    }

    #[test]
    fn rfc3339_formats_known_epochs() {
        assert_eq!(format_rfc3339(0, 0), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            format_rfc3339(1_700_000_000, 789),
            "2023-11-14T22:13:20.789Z"
        );
        assert_eq!(
            format_rfc3339(1_735_689_599, 250),
            "2024-12-31T23:59:59.250Z"
        );
    }

    #[tokio::test]
    async fn deal_wood_activity_keeps_its_live_wording_and_fields() {
        let slot = Arc::new(GameSlot::new(config(2)));
        let alice = join(&slot, "Alice");
        let bob = join(&slot, "Bob");
        let alice_id = alice.player_id;
        let bob_token = bob.token;
        let alice_slot = Arc::clone(&slot);
        let bob_slot = Arc::clone(&slot);
        tokio::join!(
            async move {
                alice_slot
                    .start(alice.token, Duration::from_secs(5))
                    .await
                    .expect("alice start")
            },
            async move {
                bob_slot
                    .start(bob_token, Duration::from_secs(5))
                    .await
                    .expect("bob start")
            },
        );

        slot.apply_action(alice_id, "deal-1".to_owned(), GameAction::DealWood)
            .expect("deal wood should succeed");

        let event = slot.activity().pop().expect("one activity event");
        assert_eq!(event.summary, "Alice dealt 3 cards to Wood");
        assert_eq!(
            event.details,
            serde_json::json!({"action": "deal_wood", "source": "hand", "count": 3})
        );
    }

    #[tokio::test]
    async fn play_to_dutch_activity_keeps_its_live_wording_and_fields() {
        let (slot, alice_id, _) = start_two("Alice", "Bob").await;
        set_hidden(&slot, alice_id, |player, dutch_piles| {
            player.post_piles = vec![Vec::new(); 5];
            player.blitz = vec![
                hidden_card("p1", dutch_blitz_core::Color::Blue, 4),
                hidden_card("p1", dutch_blitz_core::Color::Blue, 5),
            ];
            *dutch_piles = vec![dutch_blitz_core::DutchPile {
                color: dutch_blitz_core::Color::Blue,
                cards: vec![hidden_card("dutch", dutch_blitz_core::Color::Blue, 4)],
            }];
        });

        slot.apply_action(
            alice_id,
            "play-1".to_owned(),
            GameAction::PlayToDutch {
                source: ActionSource::Blitz,
                card_id: "p1:blue:5".to_owned(),
                target_color: CardColor::Blue,
            },
        )
        .expect("play should succeed");

        let event = last_activity(&slot);
        assert_eq!(event.summary, "Alice played Blue 5 to a Blue Dutch Pile");
        assert_eq!(
            event.details,
            serde_json::json!({
                "action": "play_to_dutch",
                "source": "blitz",
                "card": {"id": "p1:blue:5", "owner": "p1", "color": "blue", "number": 5},
                "dutch_top": 5,
            })
        );
    }

    #[tokio::test]
    async fn play_to_dutch_from_post_reports_the_public_refill() {
        // Legacy Automatic refill behaviour, pinned explicitly; Manual is
        // the default (see `manual_post_play_leaves_pile_empty`).
        let (slot, alice_id, _) = start_two_with_config(
            config(2).with_post_refill(PostRefill::Automatic),
            "Alice",
            "Bob",
            Duration::from_secs(60),
        )
        .await;
        set_hidden(&slot, alice_id, |player, dutch_piles| {
            player.post_piles = vec![
                vec![hidden_card("p1", dutch_blitz_core::Color::Blue, 1)],
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ];
            player.blitz = vec![
                hidden_card("p1", dutch_blitz_core::Color::Red, 8),
                hidden_card("p1", dutch_blitz_core::Color::Red, 9),
            ];
            *dutch_piles = Vec::new();
        });

        slot.apply_action(
            alice_id,
            "play-post-1".to_owned(),
            GameAction::PlayToDutch {
                source: ActionSource::Post { index: 0 },
                card_id: "p1:blue:1".to_owned(),
                target_color: CardColor::Blue,
            },
        )
        .expect("post play should succeed");

        let event = last_activity(&slot);
        assert_eq!(event.summary, "Alice played Blue 1 to a Blue Dutch Pile");
        assert_eq!(
            event.details,
            serde_json::json!({
                "action": "play_to_dutch",
                "source": "post",
                "card": {"id": "p1:blue:1", "owner": "p1", "color": "blue", "number": 1},
                "dutch_top": 1,
                "refilled": true,
            })
        );
    }

    #[tokio::test]
    async fn manual_post_play_leaves_pile_empty_and_blitz_untouched() {
        // Default config is Manual: emptying a Post by playing it to Dutch
        // neither refills nor ends the round.
        let (slot, alice_id, _) = start_two("Alice", "Bob").await;
        set_hidden(&slot, alice_id, |player, dutch_piles| {
            player.post_piles = vec![
                vec![hidden_card("p1", dutch_blitz_core::Color::Blue, 1)],
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ];
            player.blitz = vec![
                hidden_card("p1", dutch_blitz_core::Color::Red, 8),
                hidden_card("p1", dutch_blitz_core::Color::Red, 9),
            ];
            *dutch_piles = Vec::new();
        });

        slot.apply_action(
            alice_id,
            "manual-play-post-1".to_owned(),
            GameAction::PlayToDutch {
                source: ActionSource::Post { index: 0 },
                card_id: "p1:blue:1".to_owned(),
                target_color: CardColor::Blue,
            },
        )
        .expect("post play should succeed");

        let view = slot.view();
        let alice = view
            .players
            .iter()
            .find(|player| player.player_id == alice_id.to_string())
            .expect("alice in view");
        assert!(alice.post_piles[0].is_empty(), "emptied pile stays empty");
        assert_eq!(alice.blitz_count, 2, "blitz pile is untouched");
        assert_eq!(view.phase, GamePhase::InProgress);
        let event = last_activity(&slot);
        assert_eq!(event.details["refilled"], serde_json::json!(false));
    }

    #[tokio::test]
    async fn manual_post_to_post_emptying_leaves_source_empty() {
        let (slot, alice_id, _) = start_two("Alice", "Bob").await;
        set_hidden(&slot, alice_id, |player, _| {
            player.post_piles = vec![
                vec![hidden_card("p1", dutch_blitz_core::Color::Blue, 4)],
                vec![hidden_card("p1", dutch_blitz_core::Color::Yellow, 5)],
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ];
            player.blitz = vec![
                hidden_card("p1", dutch_blitz_core::Color::Red, 8),
                hidden_card("p1", dutch_blitz_core::Color::Red, 9),
            ];
        });

        slot.apply_action(
            alice_id,
            "manual-move-post-1".to_owned(),
            GameAction::MoveToPost {
                source: ActionSource::Post { index: 0 },
                card_id: "p1:blue:4".to_owned(),
                target_post: 1,
            },
        )
        .expect("post move should succeed");

        let view = slot.view();
        let alice = view
            .players
            .iter()
            .find(|player| player.player_id == alice_id.to_string())
            .expect("alice in view");
        assert!(alice.post_piles[0].is_empty(), "source pile stays empty");
        assert_eq!(alice.blitz_count, 2, "blitz pile is untouched");
        assert_eq!(
            alice.post_piles[1].last().expect("target top").id,
            "p1:blue:4"
        );
    }

    #[tokio::test]
    async fn manual_blitz_move_fills_empty_post() {
        let (slot, alice_id, _) = start_two("Alice", "Bob").await;
        set_hidden(&slot, alice_id, |player, _| {
            player.post_piles = vec![
                Vec::new(),
                vec![hidden_card("p1", dutch_blitz_core::Color::Yellow, 5)],
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ];
            player.blitz = vec![
                hidden_card("p1", dutch_blitz_core::Color::Red, 8),
                hidden_card("p1", dutch_blitz_core::Color::Blue, 4),
            ];
        });
        let version_before = slot.view().state_version;

        slot.apply_action(
            alice_id,
            "manual-fill-1".to_owned(),
            GameAction::MoveToPost {
                source: ActionSource::Blitz,
                card_id: "p1:blue:4".to_owned(),
                target_post: 0,
            },
        )
        .expect("fill should succeed");

        let view = slot.view();
        assert!(
            view.state_version > version_before,
            "fill advances the game"
        );
        let alice = view
            .players
            .iter()
            .find(|player| player.player_id == alice_id.to_string())
            .expect("alice in view");
        assert_eq!(
            alice.post_piles[0].last().expect("filled top").id,
            "p1:blue:4"
        );
        assert_eq!(alice.blitz_count, 1);
        assert_eq!(view.phase, GamePhase::InProgress);
    }

    #[tokio::test]
    async fn manual_wood_move_to_empty_post_returns_invalid_move_error() {
        let (slot, alice_id, _) = start_two("Alice", "Bob").await;
        set_hidden(&slot, alice_id, |player, _| {
            player.post_piles = vec![
                Vec::new(),
                vec![hidden_card("p1", dutch_blitz_core::Color::Yellow, 5)],
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ];
            player.blitz = vec![hidden_card("p1", dutch_blitz_core::Color::Red, 9)];
            player.wood = vec![hidden_card("p1", dutch_blitz_core::Color::Blue, 4)];
            player.hand = Vec::new();
        });
        let version_before = slot.view().state_version;

        let err = slot
            .apply_action(
                alice_id,
                "manual-wood-to-empty".to_owned(),
                GameAction::MoveToPost {
                    source: ActionSource::Wood,
                    card_id: "p1:blue:4".to_owned(),
                    target_post: 0,
                },
            )
            .expect_err("invalid move should return error");
        assert_eq!(err, ActionError::InvalidMove);
        assert_eq!(
            slot.view().state_version,
            version_before,
            "only a Blitz source may fill an empty Post"
        );
    }

    #[tokio::test]
    async fn post_to_empty_post_returns_invalid_move_error() {
        let (slot, alice_id, _) = start_two("Alice", "Bob").await;
        set_hidden(&slot, alice_id, |player, _| {
            player.post_piles = vec![
                Vec::new(),
                vec![hidden_card("p1", dutch_blitz_core::Color::Yellow, 5)],
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ];
            player.blitz = vec![hidden_card("p1", dutch_blitz_core::Color::Red, 9)];
            player.wood = vec![hidden_card("p1", dutch_blitz_core::Color::Blue, 4)];
            player.hand = Vec::new();
        });
        let version_before = slot.view().state_version;

        let err = slot
            .apply_action(
                alice_id,
                "manual-post-to-empty".to_owned(),
                GameAction::MoveToPost {
                    source: ActionSource::Post { index: 1 },
                    card_id: "p1:yellow:5".to_owned(),
                    target_post: 0,
                },
            )
            .expect_err("post-to-empty-post should be rejected");
        assert_eq!(err, ActionError::InvalidMove);
        assert_eq!(slot.view().state_version, version_before);
    }

    #[tokio::test]
    async fn post_to_same_post_returns_invalid_move_error() {
        let (slot, alice_id, _) = start_two("Alice", "Bob").await;
        set_hidden(&slot, alice_id, |player, _| {
            player.post_piles = vec![
                vec![hidden_card("p1", dutch_blitz_core::Color::Yellow, 5)],
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ];
            player.blitz = vec![hidden_card("p1", dutch_blitz_core::Color::Red, 9)];
            player.wood = vec![hidden_card("p1", dutch_blitz_core::Color::Blue, 4)];
            player.hand = Vec::new();
        });
        let version_before = slot.view().state_version;

        let err = slot
            .apply_action(
                alice_id,
                "post-to-same-post".to_owned(),
                GameAction::MoveToPost {
                    source: ActionSource::Post { index: 0 },
                    card_id: "p1:yellow:5".to_owned(),
                    target_post: 0,
                },
            )
            .expect_err("same-post move should be rejected");
        assert_eq!(err, ActionError::InvalidMove);
        assert_eq!(slot.view().state_version, version_before);
    }

    #[tokio::test]
    async fn manual_fill_with_last_blitz_card_ends_the_round() {
        let (slot, alice_id, _) = start_two("Alice", "Bob").await;
        set_hidden(&slot, alice_id, |player, _| {
            player.post_piles = vec![Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new()];
            player.blitz = vec![hidden_card("p1", dutch_blitz_core::Color::Blue, 4)];
        });

        slot.apply_action(
            alice_id,
            "manual-fill-last".to_owned(),
            GameAction::MoveToPost {
                source: ActionSource::Blitz,
                card_id: "p1:blue:4".to_owned(),
                target_post: 0,
            },
        )
        .expect("final fill should succeed");

        let view = slot.view();
        assert_eq!(view.phase, GamePhase::RoundOver);
        assert_eq!(view.blitzer.as_deref(), Some(alice_id.to_string().as_str()));
        let alice = view
            .players
            .iter()
            .find(|player| player.player_id == alice_id.to_string())
            .expect("alice in view");
        assert_eq!(alice.blitz_count, 0);
        assert_eq!(
            alice.post_piles[0].last().expect("filled top").id,
            "p1:blue:4"
        );
    }

    #[tokio::test]
    async fn move_to_post_activity_keeps_its_live_wording_and_fields() {
        let (slot, alice_id, _) = start_two("Alice", "Bob").await;
        set_hidden(&slot, alice_id, |player, _| {
            player.post_piles = vec![
                Vec::new(),
                vec![hidden_card("p1", dutch_blitz_core::Color::Yellow, 5)],
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ];
            player.blitz = vec![
                hidden_card("p1", dutch_blitz_core::Color::Blue, 3),
                hidden_card("p1", dutch_blitz_core::Color::Blue, 4),
            ];
        });

        slot.apply_action(
            alice_id,
            "move-1".to_owned(),
            GameAction::MoveToPost {
                source: ActionSource::Blitz,
                card_id: "p1:blue:4".to_owned(),
                target_post: 1,
            },
        )
        .expect("move should succeed");

        let event = last_activity(&slot);
        assert_eq!(event.summary, "Alice moved Blue 4 to Post Pile 1");
        assert_eq!(
            event.details,
            serde_json::json!({
                "action": "move_to_post",
                "source": "blitz",
                "card": {"id": "p1:blue:4", "owner": "p1", "color": "blue", "number": 4},
                "target_post": 1,
            })
        );
    }

    #[tokio::test]
    async fn recycle_hand_activity_keeps_its_live_wording_and_fields() {
        let (slot, alice_id, _) = start_two("Alice", "Bob").await;
        set_hidden(&slot, alice_id, |player, _| {
            player.hand = Vec::new();
            player.wood = vec![
                hidden_card("p1", dutch_blitz_core::Color::Green, 2),
                hidden_card("p1", dutch_blitz_core::Color::Green, 3),
            ];
            player.blitz = vec![
                hidden_card("p1", dutch_blitz_core::Color::Red, 1),
                hidden_card("p1", dutch_blitz_core::Color::Red, 2),
            ];
        });

        slot.apply_action(alice_id, "recycle-1".to_owned(), GameAction::RecycleHand)
            .expect("recycle should succeed");

        let event = last_activity(&slot);
        assert_eq!(event.summary, "Alice recycled their Wood Pile");
        assert_eq!(
            event.details,
            serde_json::json!({"action": "recycle_hand", "source": "wood", "count": 2})
        );
    }

    #[tokio::test]
    async fn duplicate_display_names_use_the_acting_players_card() {
        let (slot, other_id, acting_id) = start_two("Alice", "Alice").await;
        set_hidden(&slot, other_id, |player, _| {
            player.post_piles = vec![Vec::new(); 5];
            player.blitz = vec![hidden_card("other", dutch_blitz_core::Color::Red, 7)];
        });
        set_hidden(&slot, acting_id, |player, dutch_piles| {
            player.post_piles = vec![Vec::new(); 5];
            player.blitz = vec![
                hidden_card("acting", dutch_blitz_core::Color::Blue, 3),
                hidden_card("acting", dutch_blitz_core::Color::Blue, 5),
            ];
            *dutch_piles = vec![dutch_blitz_core::DutchPile {
                color: dutch_blitz_core::Color::Blue,
                cards: vec![hidden_card("dutch", dutch_blitz_core::Color::Blue, 4)],
            }];
        });

        slot.apply_action(
            acting_id,
            "same-name-play".to_owned(),
            GameAction::PlayToDutch {
                source: ActionSource::Blitz,
                card_id: "acting:blue:5".to_owned(),
                target_color: CardColor::Blue,
            },
        )
        .expect("play should succeed");

        let event = last_activity(&slot);
        assert_eq!(event.summary, "Alice played Blue 5 to a Blue Dutch Pile");
        assert_eq!(
            event.details["card"],
            serde_json::json!({
                "id": "acting:blue:5",
                "owner": "acting",
                "color": "blue",
                "number": 5,
            })
        );
    }

    #[tokio::test]
    async fn duplicate_display_names_use_the_acting_players_count() {
        let (slot, other_id, acting_id) = start_two("Alice", "Alice").await;
        set_hidden(&slot, other_id, |player, _| {
            player.hand = vec![hidden_card("other", dutch_blitz_core::Color::Red, 7); 9];
            player.wood = Vec::new();
            player.blitz = vec![hidden_card("other", dutch_blitz_core::Color::Red, 8)];
        });
        set_hidden(&slot, acting_id, |player, _| {
            player.hand = (1..=5)
                .map(|number| hidden_card("acting", dutch_blitz_core::Color::Blue, number))
                .collect();
            player.wood = Vec::new();
            player.blitz = vec![hidden_card("acting", dutch_blitz_core::Color::Blue, 6)];
        });

        slot.apply_action(acting_id, "same-name-deal".to_owned(), GameAction::DealWood)
            .expect("deal should succeed");

        let event = last_activity(&slot);
        assert_eq!(event.summary, "Alice dealt 3 cards to Wood");
        assert_eq!(
            event.details,
            serde_json::json!({"action": "deal_wood", "source": "hand", "count": 3})
        );
    }

    #[test]
    fn public_views_contain_no_credentials_or_card_data() {
        let slot = GameSlot::new(config(2));
        let alice = join(&slot, "Alice");
        join(&slot, "Bob");

        let json = serde_json::to_string(&slot.view()).expect("view serializes");
        assert!(!json.contains(&alice.token.to_string()));
        assert!(json.contains("\"hand_count\":0"));
    }

    // ---- Ticket 11: progress-based stall detection ----

    /// Seeds a jammed round shaped like the seed-94 all-simple hang: no Dutch
    /// play is available to anyone, an untaken legal Post→Post move exists
    /// (Yellow 8 → Blue 9, which kept the pre-fix `has_legal_play` gate true
    /// so scheduling never happened), Alice always has Deal/Recycle available,
    /// and both Wood piles are longer than one card so a rotation is
    /// observable.
    fn jam_round(slot: &GameSlot, alice: Uuid, bob: Uuid) {
        set_hidden(slot, alice, |player, dutch_piles| {
            player.hand = vec![
                hidden_card("p1", dutch_blitz_core::Color::Red, 2),
                hidden_card("p1", dutch_blitz_core::Color::Red, 3),
                hidden_card("p1", dutch_blitz_core::Color::Red, 4),
            ];
            player.wood = vec![
                hidden_card("p1", dutch_blitz_core::Color::Green, 3),
                hidden_card("p1", dutch_blitz_core::Color::Red, 7),
            ];
            player.blitz = vec![
                hidden_card("p1", dutch_blitz_core::Color::Yellow, 4),
                hidden_card("p1", dutch_blitz_core::Color::Red, 7),
            ];
            player.post_piles = vec![
                vec![hidden_card("p1", dutch_blitz_core::Color::Yellow, 8)],
                vec![hidden_card("p1", dutch_blitz_core::Color::Blue, 9)],
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ];
            *dutch_piles = vec![dutch_blitz_core::DutchPile {
                color: dutch_blitz_core::Color::Blue,
                cards: vec![
                    hidden_card("dutch", dutch_blitz_core::Color::Blue, 4),
                    hidden_card("dutch", dutch_blitz_core::Color::Blue, 5),
                ],
            }];
        });
        set_hidden(slot, bob, |player, _| {
            player.hand = vec![
                hidden_card("p2", dutch_blitz_core::Color::Green, 2),
                hidden_card("p2", dutch_blitz_core::Color::Green, 3),
            ];
            player.wood = vec![
                hidden_card("p2", dutch_blitz_core::Color::Yellow, 3),
                hidden_card("p2", dutch_blitz_core::Color::Blue, 7),
            ];
            player.blitz = vec![hidden_card("p2", dutch_blitz_core::Color::Green, 6)];
            player.post_piles = vec![Vec::new(); 5];
        });
    }

    /// Accepts the seed-94 deal/recycle churn for Alice. Every action is
    /// accepted; `round` keeps action ids unique so the idempotency cache
    /// cannot replay a previous churn. Ends with a non-empty hand and a
    /// three-card Wood pile.
    fn churn(slot: &GameSlot, alice: Uuid, round: usize) {
        let actions = [
            GameAction::DealWood,
            GameAction::RecycleHand,
            GameAction::DealWood,
        ];
        for (index, action) in actions.into_iter().enumerate() {
            slot.apply_action(alice, format!("churn-{round}-{index}"), action)
                .expect("churn action should be accepted");
        }
    }

    /// The public Wood top of every player, in seat order.
    fn wood_tops(slot: &GameSlot) -> Vec<Option<String>> {
        slot.view()
            .players
            .iter()
            .map(|player| player.wood_top.as_ref().map(|card| card.id.clone()))
            .collect()
    }

    /// Drives the paused clock forward by `duration` and then runs the
    /// pending stall check to completion. With a paused clock the timer
    /// driver only processes expired timers when the runtime parks, so the
    /// test parks on the check's own handle: that parks the runtime, lets
    /// the stall check run, and waits for it to finish.
    async fn advance_and_run_stall_check(slot: &GameSlot, duration: Duration) {
        tokio::time::advance(duration).await;
        let pending = {
            let mut state = slot.lock_write();
            state.stall_task.take().map(|(_, handle)| handle)
        };
        if let Some(handle) = pending {
            handle.await.expect("stall check must not panic");
        }
    }

    fn stall_rotation_count(slot: &GameSlot) -> usize {
        slot.activity()
            .iter()
            .filter(|event| event.kind == "stall_rotated")
            .count()
    }

    /// Black-box driver: advances the paused clock in bounded steps and
    /// polls the public activity log until `target` rotations appear. The
    /// pending stall task handle is never touched, so the spawned task must
    /// consume and reschedule itself without test assistance.
    async fn wait_for_rotation_count(slot: &GameSlot, target: usize) {
        for _ in 0..2_000 {
            if stall_rotation_count(slot) >= target {
                return;
            }
            tokio::time::advance(Duration::from_millis(10)).await;
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        panic!("rotation count did not reach {target} within bounded polling");
    }

    /// Gives any due spawned timer a bounded chance to fire (a few 1ms
    /// sleeps park the runtime so expired timers run), then asserts no
    /// rotation has been emitted.
    async fn assert_no_rotation_after_short_poll(slot: &GameSlot) {
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(
            stall_rotation_count(slot),
            0,
            "no rotation may fire inside the progress grace window"
        );
    }

    fn apply_ok(slot: &GameSlot, player: Uuid, action_id: &str, action: GameAction) {
        slot.apply_action(player, action_id.to_owned(), action)
            .expect("test action should be accepted");
    }

    /// Setup for the latch/recreate tests: Alice has a three-card hand and a
    /// two-card Wood pile (dealing once latches a five-card cycle), Bob has
    /// a single-card Wood pile that can never rotate or be recreated.
    fn latch_round(slot: &GameSlot, alice: Uuid, bob: Uuid) {
        set_hidden(slot, alice, |player, dutch_piles| {
            player.hand = vec![
                hidden_card("p1", dutch_blitz_core::Color::Red, 2),
                hidden_card("p1", dutch_blitz_core::Color::Red, 3),
                hidden_card("p1", dutch_blitz_core::Color::Red, 4),
            ];
            player.wood = vec![
                hidden_card("p1", dutch_blitz_core::Color::Green, 3),
                hidden_card("p1", dutch_blitz_core::Color::Red, 7),
            ];
            player.blitz = vec![
                hidden_card("p1", dutch_blitz_core::Color::Yellow, 4),
                hidden_card("p1", dutch_blitz_core::Color::Red, 7),
            ];
            player.post_piles = vec![Vec::new(); 5];
            *dutch_piles = vec![dutch_blitz_core::DutchPile {
                color: dutch_blitz_core::Color::Blue,
                cards: vec![hidden_card("dutch", dutch_blitz_core::Color::Blue, 4)],
            }];
        });
        set_hidden(slot, bob, |player, _| {
            player.hand = Vec::new();
            player.wood = vec![hidden_card("p2", dutch_blitz_core::Color::Yellow, 3)];
            player.blitz = vec![hidden_card("p2", dutch_blitz_core::Color::Green, 6)];
            player.post_piles = vec![Vec::new(); 5];
        });
    }

    /// AC 1/2/4: a rotation must fire after the grace period even while
    /// Deal/Recycle churn keeps being accepted (the churn neither counts as
    /// progress nor invalidates the schedule), and a repeated stall rotates
    /// again. Fails pre-fix: the untaken legal Post move suppressed
    /// scheduling entirely and every accepted churn bumped `stall_epoch`
    /// pre-fix.
    #[tokio::test]
    async fn stall_rotation_fires_after_grace_despite_deal_recycle_churn() {
        tokio::time::pause();
        let grace = Duration::from_millis(1000);
        let (slot, alice, bob) = start_two_with_grace("Alice", "Bob", grace).await;
        jam_round(&slot, alice, bob);

        let tops_before = wood_tops(&slot);

        // Feed deal/recycle churn at t=0, then advance past the grace period.
        churn(&slot, alice, 0);
        let version_before = slot.view().state_version;
        advance_and_run_stall_check(&slot, grace).await;

        let events = slot.activity();
        let rotations: Vec<_> = events
            .iter()
            .filter(|event| event.kind == "stall_rotated")
            .cloned()
            .collect();
        assert_eq!(
            rotations.len(),
            1,
            "a rotation must fire after the grace period despite deal/recycle churn"
        );
        let view = slot.view();
        assert!(
            view.state_version > version_before,
            "the rotation must increment the state version"
        );
        assert_ne!(
            wood_tops(&slot),
            tops_before,
            "every rotating Wood pile must expose a new top"
        );
        assert_eq!(
            rotations[0].details["rotated"],
            serde_json::json!(true),
            "rotation activity is only emitted when piles actually rotate"
        );
        assert_eq!(
            rotations[0].details["wood_tops"].as_array().map(Vec::len),
            Some(2),
            "the new public tops of both players must be broadcast"
        );
        assert_eq!(slot.phase(), GamePhase::InProgress);

        // A repeated stall rotates again (churn must not restart the cycle).
        churn(&slot, alice, 1);
        advance_and_run_stall_check(&slot, grace).await;
        let rotation_count = slot
            .activity()
            .iter()
            .filter(|event| event.kind == "stall_rotated")
            .count();
        assert_eq!(rotation_count, 2, "a repeated stall must rotate again");
        assert_eq!(
            slot.phase(),
            GamePhase::InProgress,
            "two rotations of a three-card cycle must not end the round"
        );
    }

    /// AC 4: a full rotation cycle with no play ends the round as a stall
    /// with no blitzer.
    #[tokio::test]
    async fn a_full_rotation_cycle_with_no_play_ends_the_round_as_a_stall() {
        tokio::time::pause();
        let grace = Duration::from_millis(1000);
        let (slot, alice, bob) = start_two_with_grace("Alice", "Bob", grace).await;
        jam_round(&slot, alice, bob);

        // One churn latches the rotation cycle at five: the first deal takes
        // Alice's Wood pile from two cards to five, and the cycle never
        // shrinks afterwards (the recycle-to-empty and re-deal only move
        // momentary sizes). From here nobody ever plays again, so the round
        // must end after exactly one full latched cycle.
        churn(&slot, alice, 0);
        for _ in 0..5 {
            advance_and_run_stall_check(&slot, grace).await;
        }

        let events = slot.activity();
        let rotations = events
            .iter()
            .filter(|event| event.kind == "stall_rotated")
            .count();
        let stalls = events
            .iter()
            .filter(|event| event.kind == "round_stalled")
            .count();
        assert_eq!(
            rotations, 5,
            "each grace period rotates the piles once until the latched cycle completes"
        );
        assert_eq!(
            stalls, 1,
            "a completed cycle with no play ends the round as a stall"
        );
        assert_eq!(slot.phase(), GamePhase::RoundOver);
        assert_eq!(slot.view().blitzer, None, "a stalled round has no blitzer");
    }

    /// AC 3: when no Wood pile can rotate, the grace period still ends the
    /// round as a stall — but no `stall_rotated` event is emitted.
    #[tokio::test]
    async fn no_rotation_possible_ends_the_round_without_a_rotation_event() {
        tokio::time::pause();
        let grace = Duration::from_millis(1000);
        let (slot, alice, bob) = start_two_with_grace("Alice", "Bob", grace).await;
        // Single-card Wood piles: nothing to rotate, but the untaken legal
        // Post move keeps the state jammed.
        set_hidden(&slot, alice, |player, dutch_piles| {
            player.hand = vec![hidden_card("p1", dutch_blitz_core::Color::Red, 2)];
            player.wood = vec![hidden_card("p1", dutch_blitz_core::Color::Green, 3)];
            player.blitz = vec![hidden_card("p1", dutch_blitz_core::Color::Red, 7)];
            player.post_piles = vec![
                vec![hidden_card("p1", dutch_blitz_core::Color::Yellow, 8)],
                vec![hidden_card("p1", dutch_blitz_core::Color::Blue, 9)],
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ];
            *dutch_piles = vec![dutch_blitz_core::DutchPile {
                color: dutch_blitz_core::Color::Blue,
                cards: vec![hidden_card("dutch", dutch_blitz_core::Color::Blue, 4)],
            }];
        });
        set_hidden(&slot, bob, |player, _| {
            player.hand = vec![hidden_card("p2", dutch_blitz_core::Color::Green, 2)];
            player.wood = vec![hidden_card("p2", dutch_blitz_core::Color::Yellow, 3)];
            player.blitz = vec![hidden_card("p2", dutch_blitz_core::Color::Green, 6)];
            player.post_piles = vec![Vec::new(); 5];
        });

        advance_and_run_stall_check(&slot, grace).await;

        let events = slot.activity();
        assert!(
            events.iter().all(|event| event.kind != "stall_rotated"),
            "no rotation event may be emitted when nothing rotates"
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| event.kind == "round_stalled")
                .count(),
            1,
            "the stalled round must still end"
        );
        assert_eq!(slot.phase(), GamePhase::RoundOver);
        assert_eq!(slot.view().blitzer, None);
    }

    /// Finding 4: the stall cycle length is latched per progress epoch.
    /// Dealing once latches a five-card cycle for Alice; recycling her Wood
    /// pile to empty between rotations must not collapse the cycle (a
    /// momentary recompute would shrink it to her re-dealt three cards and
    /// end the round after three rotations instead of five).
    #[tokio::test]
    async fn recycle_to_empty_between_rotations_does_not_collapse_the_latched_cycle() {
        tokio::time::pause();
        let grace = Duration::from_millis(1000);
        let (slot, alice, bob) = start_two_with_grace("Alice", "Bob", grace).await;
        latch_round(&slot, alice, bob);

        apply_ok(&slot, alice, "latch-deal", GameAction::DealWood);
        advance_and_run_stall_check(&slot, grace).await;
        assert_eq!(stall_rotation_count(&slot), 1, "first rotation");
        assert_eq!(slot.phase(), GamePhase::InProgress);

        // Recycle-to-empty, then deal back: momentary Wood lengths are 0 then
        // 3, but the latched cycle stays at the five cards seen at deal time.
        apply_ok(&slot, alice, "latch-recycle", GameAction::RecycleHand);
        apply_ok(&slot, alice, "latch-redeal", GameAction::DealWood);

        advance_and_run_stall_check(&slot, grace).await;
        advance_and_run_stall_check(&slot, grace).await;
        assert_eq!(stall_rotation_count(&slot), 3);
        assert_eq!(
            slot.phase(),
            GamePhase::InProgress,
            "three rotations must not end a five-card latched cycle"
        );

        advance_and_run_stall_check(&slot, grace).await;
        advance_and_run_stall_check(&slot, grace).await;
        assert_eq!(
            stall_rotation_count(&slot),
            5,
            "exactly one full latched cycle of rotations before stall-end"
        );
        let stalls = slot
            .activity()
            .iter()
            .filter(|event| event.kind == "round_stalled")
            .count();
        assert_eq!(stalls, 1);
        assert_eq!(slot.phase(), GamePhase::RoundOver);
        assert_eq!(slot.view().blitzer, None);
    }

    /// Finding 5: a fire that rotates nothing must not end the round while
    /// undealt hand cards could be dealt into a rotatable Wood pile. The
    /// fire counts as one tick of the latched cycle and reschedules; the
    /// round ends only when the ticked cycle completes.
    #[tokio::test]
    async fn empty_wood_fire_does_not_end_round_when_hands_can_recreate_rotatable_wood() {
        tokio::time::pause();
        let grace = Duration::from_millis(1000);
        let (slot, alice, bob) = start_two_with_grace("Alice", "Bob", grace).await;
        latch_round(&slot, alice, bob);

        apply_ok(&slot, alice, "recreate-deal", GameAction::DealWood);
        advance_and_run_stall_check(&slot, grace).await;
        assert_eq!(stall_rotation_count(&slot), 1, "first rotation");

        // Alice's Wood pile is now empty with five cards in hand (Bob's
        // single card can never rotate), so the next fire rotates nothing.
        apply_ok(&slot, alice, "recreate-recycle", GameAction::RecycleHand);
        advance_and_run_stall_check(&slot, grace).await;
        assert_eq!(
            stall_rotation_count(&slot),
            1,
            "an empty-Wood fire emits no rotation"
        );
        assert_eq!(
            slot.phase(),
            GamePhase::InProgress,
            "the round must survive a no-rotation fire while hands can recreate rotatable Wood"
        );

        apply_ok(&slot, alice, "recreate-redeal", GameAction::DealWood);
        advance_and_run_stall_check(&slot, grace).await;
        advance_and_run_stall_check(&slot, grace).await;
        advance_and_run_stall_check(&slot, grace).await;

        // Five latched ticks total: rotation, empty tick, three rotations —
        // the tick consumed one cycle slot, so stall-end comes after four
        // rotations, not five.
        assert_eq!(stall_rotation_count(&slot), 4);
        let stalls = slot
            .activity()
            .iter()
            .filter(|event| event.kind == "round_stalled")
            .count();
        assert_eq!(stalls, 1);
        assert_eq!(slot.phase(), GamePhase::RoundOver);
        assert_eq!(slot.view().blitzer, None);
    }

    /// Finding 6: a stall-ended round is scored normally, so crossing the
    /// target score finishes the game with winners instead of a plain
    /// round-over.
    #[tokio::test]
    async fn stall_end_crossing_target_finishes_the_game_with_winners() {
        tokio::time::pause();
        let grace = Duration::from_millis(1000);
        let (slot, alice, bob) = start_two_with_grace("Alice", "Bob", grace).await;
        let alice_id = alice.to_string();
        set_hidden(&slot, alice, {
            let alice_id = alice_id.clone();
            move |player, dutch_piles| {
                player.hand = Vec::new();
                player.wood = Vec::new();
                player.blitz = vec![hidden_card("p1", dutch_blitz_core::Color::Yellow, 4)];
                player.post_piles = vec![Vec::new(); 5];
                // Four Dutch cards owned by Alice: +4 this round.
                *dutch_piles = vec![dutch_blitz_core::DutchPile {
                    color: dutch_blitz_core::Color::Blue,
                    cards: (1..=4)
                        .map(|n| hidden_card(&alice_id, dutch_blitz_core::Color::Blue, n))
                        .collect(),
                }];
            }
        });
        set_hidden(&slot, bob, |player, _| {
            player.hand = Vec::new();
            player.wood = Vec::new();
            player.blitz = vec![hidden_card("p2", dutch_blitz_core::Color::Green, 6)];
            player.post_piles = vec![Vec::new(); 5];
        });
        // Alice sits one round point below the 75 target; her +4 Dutch
        // cards minus 2 for the one remaining Blitz card take her to 76.
        slot.lock_write().cumulative_scores[0] = 74;

        advance_and_run_stall_check(&slot, grace).await;

        let view = slot.view();
        assert_eq!(
            view.phase,
            GamePhase::Finished,
            "a stall score crossing the target must finish the game"
        );
        assert_eq!(view.winners, vec![alice_id.clone()]);
        assert_eq!(view.blitzer, None, "a stalled round has no blitzer");
        assert_eq!(view.scores[0].score, 76);
        let game_ended = slot
            .activity()
            .iter()
            .filter(|event| event.kind == "game_ended")
            .count();
        assert_eq!(game_ended, 1, "the finish must emit one game_ended event");
    }

    /// Finding 7: the spawned stall task must consume and reschedule itself
    /// with no test assistance. This test never touches the pending task
    /// handle; it only advances the clock and polls public state.
    #[tokio::test]
    async fn spawned_stall_task_rotates_repeatedly_without_taking_the_handle() {
        tokio::time::pause();
        let grace = Duration::from_millis(1000);
        let (slot, alice, bob) = start_two_with_grace("Alice", "Bob", grace).await;
        jam_round(&slot, alice, bob);
        churn(&slot, alice, 0);

        wait_for_rotation_count(&slot, 1).await;
        let version_after_first = slot.view().state_version;
        assert_eq!(slot.phase(), GamePhase::InProgress);

        wait_for_rotation_count(&slot, 2).await;
        assert!(
            slot.view().state_version > version_after_first,
            "the repeated spawned rotation must bump the public version"
        );
        assert_eq!(stall_rotation_count(&slot), 2);
        assert_eq!(slot.phase(), GamePhase::InProgress);
    }

    /// Counter-test: a Dutch play taken inside the grace window moves the
    /// progress epoch, so the previously scheduled rotation must find a
    /// stale epoch and not fire.
    #[tokio::test]
    async fn a_dutch_play_within_grace_suppresses_the_scheduled_rotation() {
        tokio::time::pause();
        let grace = Duration::from_millis(1000);
        let (slot, alice, bob) = start_two_with_grace("Alice", "Bob", grace).await;
        set_hidden(&slot, alice, |player, dutch_piles| {
            player.hand = vec![
                hidden_card("p1", dutch_blitz_core::Color::Red, 2),
                hidden_card("p1", dutch_blitz_core::Color::Red, 3),
                hidden_card("p1", dutch_blitz_core::Color::Red, 4),
            ];
            player.wood = vec![
                hidden_card("p1", dutch_blitz_core::Color::Green, 3),
                hidden_card("p1", dutch_blitz_core::Color::Red, 7),
            ];
            player.blitz = vec![
                hidden_card("p1", dutch_blitz_core::Color::Yellow, 4),
                hidden_card("p1", dutch_blitz_core::Color::Blue, 5),
            ];
            player.post_piles = vec![Vec::new(); 5];
            *dutch_piles = vec![dutch_blitz_core::DutchPile {
                color: dutch_blitz_core::Color::Blue,
                cards: vec![hidden_card("dutch", dutch_blitz_core::Color::Blue, 4)],
            }];
        });
        set_hidden(&slot, bob, |player, _| {
            player.hand = vec![hidden_card("p2", dutch_blitz_core::Color::Green, 2)];
            player.wood = vec![
                hidden_card("p2", dutch_blitz_core::Color::Yellow, 3),
                hidden_card("p2", dutch_blitz_core::Color::Blue, 7),
            ];
            player.blitz = vec![hidden_card("p2", dutch_blitz_core::Color::Green, 6)];
            player.post_piles = vec![Vec::new(); 5];
        });

        slot.apply_action(alice, "deal-before-play".to_owned(), GameAction::DealWood)
            .expect("deal should be accepted");
        tokio::time::advance(Duration::from_millis(100)).await;
        slot.apply_action(
            alice,
            "dutch-play".to_owned(),
            GameAction::PlayToDutch {
                source: ActionSource::Blitz,
                card_id: "p1:blue:5".to_owned(),
                target_color: CardColor::Blue,
            },
        )
        .expect("dutch play should be accepted");

        // The original schedule's deadline passes with no rotation: the play
        // moved the progress epoch, suppressing the old check. (The short
        // poll below advances the paused clock by 5ms in total.)
        tokio::time::advance(grace - Duration::from_millis(100)).await;
        assert_no_rotation_after_short_poll(&slot).await;
        assert_eq!(slot.phase(), GamePhase::InProgress);

        // Suppressed, not cancelled: with no further progress the rescheduled
        // check rotates once its own grace window (from the play) elapses.
        tokio::time::advance(Duration::from_millis(95)).await;
        wait_for_rotation_count(&slot, 1).await;
        assert_eq!(
            stall_rotation_count(&slot),
            1,
            "the rotation must fire after the new grace window, not the original one"
        );
    }

    /// Counter-test: same suppression for a taken Post move.
    #[tokio::test]
    async fn a_post_move_within_grace_suppresses_the_scheduled_rotation() {
        tokio::time::pause();
        let grace = Duration::from_millis(1000);
        let (slot, alice, bob) = start_two_with_grace("Alice", "Bob", grace).await;
        set_hidden(&slot, alice, |player, dutch_piles| {
            player.hand = vec![
                hidden_card("p1", dutch_blitz_core::Color::Red, 2),
                hidden_card("p1", dutch_blitz_core::Color::Red, 3),
            ];
            player.wood = vec![
                hidden_card("p1", dutch_blitz_core::Color::Green, 3),
                hidden_card("p1", dutch_blitz_core::Color::Red, 7),
            ];
            player.blitz = vec![
                hidden_card("p1", dutch_blitz_core::Color::Yellow, 4),
                hidden_card("p1", dutch_blitz_core::Color::Red, 7),
            ];
            player.post_piles = vec![
                vec![hidden_card("p1", dutch_blitz_core::Color::Yellow, 8)],
                vec![hidden_card("p1", dutch_blitz_core::Color::Blue, 9)],
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ];
            *dutch_piles = vec![dutch_blitz_core::DutchPile {
                color: dutch_blitz_core::Color::Blue,
                cards: vec![hidden_card("dutch", dutch_blitz_core::Color::Blue, 4)],
            }];
        });
        set_hidden(&slot, bob, |player, _| {
            player.hand = vec![hidden_card("p2", dutch_blitz_core::Color::Green, 2)];
            player.wood = vec![
                hidden_card("p2", dutch_blitz_core::Color::Yellow, 3),
                hidden_card("p2", dutch_blitz_core::Color::Blue, 7),
            ];
            player.blitz = vec![hidden_card("p2", dutch_blitz_core::Color::Green, 6)];
            player.post_piles = vec![Vec::new(); 5];
        });

        slot.apply_action(alice, "deal-before-move".to_owned(), GameAction::DealWood)
            .expect("deal should be accepted");
        tokio::time::advance(Duration::from_millis(100)).await;
        slot.apply_action(
            alice,
            "post-move".to_owned(),
            GameAction::MoveToPost {
                source: ActionSource::Post { index: 0 },
                card_id: "p1:yellow:8".to_owned(),
                target_post: 1,
            },
        )
        .expect("post move should be accepted");

        // The original schedule's deadline passes with no rotation: the move
        // counted as progress and suppressed the old check. (The short poll
        // below advances the paused clock by 5ms in total.)
        tokio::time::advance(grace - Duration::from_millis(100)).await;
        assert_no_rotation_after_short_poll(&slot).await;
        assert_eq!(slot.phase(), GamePhase::InProgress);

        // Suppressed, not cancelled: with no further progress the rescheduled
        // check rotates once its own grace window (from the move) elapses.
        tokio::time::advance(Duration::from_millis(95)).await;
        wait_for_rotation_count(&slot, 1).await;
        assert_eq!(
            stall_rotation_count(&slot),
            1,
            "the rotation must fire after the new grace window, not the original one"
        );
    }
}
