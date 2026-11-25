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

use dutch_blitz_core::{deal_round, GameConfig, HiddenGameState};
use dutch_blitz_protocol::{
    ActionSource, CardColor, DeckDesign, DutchPilesView, GameAction, GamePhase, PlayerScoreView,
    PlayerView, PublicCard, PublicGameView,
};
use serde::Serialize;
use thiserror::Error;
use tokio::sync::{broadcast, watch};
use uuid::Uuid;

use crate::{activity::describe_action_by_player_id, registry::StoredGame};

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
    /// State version after the request (unchanged for a silent no-op).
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
    stall_epoch: u64,
    stall_rotation_count: u32,
    stall_cycle_length: u32,
    activity_seq: u64,
    activity: VecDeque<ActivityEvent>,
    action_records: VecDeque<ActionRecord>,
    action_cache: HashMap<Uuid, VecDeque<(String, CachedAction)>>,
}

/// Shared handle to one game's state and start barrier.
pub struct GameSlot {
    game_id: Uuid,
    config: GameConfig,
    stall_grace: Duration,
    self_ref: std::sync::Mutex<Option<Arc<Self>>>,
    state: RwLock<GameState>,
    start_tx: watch::Sender<StartSignal>,
    activity_tx: broadcast::Sender<ActivityEvent>,
    join_id_cache: std::sync::Mutex<std::collections::HashMap<String, (String, JoinOutcome)>>,
}

impl GameSlot {
    /// Creates an empty waiting game with no players.
    pub fn new(config: GameConfig) -> Self {
        Self::new_with_stall_grace(config, Duration::from_millis(1000))
    }

    /// Creates a game slot with an explicit stall grace period.
    ///
    /// Callers that obtain the slot through an `Arc` must invoke
    /// [`GameSlot::set_self_ref`] so background stall tasks can reach it.
    pub fn new_with_stall_grace(config: GameConfig, stall_grace: Duration) -> Self {
        let game_id = Uuid::new_v4();
        let view = Arc::new(PublicGameView::waiting(
            game_id.to_string(),
            config.target_score(),
        ));
        let (start_tx, _receiver) = watch::channel(StartSignal::Pending);
        let (activity_tx, _) = broadcast::channel(1024);

        Self {
            game_id,
            config,
            stall_grace,
            self_ref: std::sync::Mutex::new(None),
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
                stall_epoch: 0,
                stall_rotation_count: 0,
                stall_cycle_length: 1,
                activity_seq: 0,
                activity: VecDeque::new(),
                action_records: VecDeque::new(),
                action_cache: HashMap::new(),
            }),
            start_tx,
            activity_tx,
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

    fn maybe_schedule_stall(&self, epoch: u64, has_legal: bool) {
        if has_legal {
            return;
        }
        let Some(slot) = self
            .self_ref
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
        else {
            return;
        };
        let grace = self.stall_grace;
        tokio::spawn(async move {
            tokio::time::sleep(grace).await;
            slot.try_rotate(epoch).await;
        });
    }

    /// Attempts a stall rotation for the given epoch. No-op if the epoch has
    /// changed or the game is no longer in progress.
    pub async fn try_rotate(&self, epoch: u64) {
        let should_schedule_next = {
            let mut state = self.lock_write();
            if state.stall_epoch != epoch {
                return;
            }
            if state.phase != GamePhase::InProgress {
                return;
            }
            let hidden = match state.hidden.as_ref() {
                Some(h) => h,
                None => return,
            };
            if has_legal_play(hidden) {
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

            state.stall_rotation_count += 1;

            let still_stalled = state
                .hidden
                .as_ref()
                .map(|h| !has_legal_play(h))
                .unwrap_or(false);

            if !still_stalled {
                false
            } else if !rotated {
                // No rotation possible; end the round as a stall.
                state.state_version += 1;
                state.phase = GamePhase::RoundOver;
                state.blitzer = None;
                score_round(&mut state);
                state.view = build_view(self.game_id, &self.config, &state);
                state.activity_seq += 1;
                let event = ActivityEvent {
                    seq: state.activity_seq,
                    ts: rfc3339_now(),
                    game_id: self.game_id.to_string(),
                    round: state.round,
                    kind: "round_stalled".to_owned(),
                    state_version: state.state_version,
                    player: None,
                    summary: "Round stalled".to_owned(),
                    details: serde_json::json!({ "blitzer": null }),
                };
                state.activity.push_back(event.clone());
                if state.activity.len() > 1024 {
                    state.activity.pop_front();
                }
                let _ = self.activity_tx.send(event);

                tracing::info!(
                    game_id = %self.game_id,
                    round = state.round,
                    blitzer = "null",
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
                false
            } else if state.stall_rotation_count >= state.stall_cycle_length {
                state.state_version += 1;
                state.phase = GamePhase::RoundOver;
                state.blitzer = None;
                score_round(&mut state);
                state.view = build_view(self.game_id, &self.config, &state);
                state.activity_seq += 1;
                let event = ActivityEvent {
                    seq: state.activity_seq,
                    ts: rfc3339_now(),
                    game_id: self.game_id.to_string(),
                    round: state.round,
                    kind: "round_stalled".to_owned(),
                    state_version: state.state_version,
                    player: None,
                    summary: "Round stalled".to_owned(),
                    details: serde_json::json!({ "blitzer": null }),
                };
                state.activity.push_back(event.clone());
                if state.activity.len() > 1024 {
                    state.activity.pop_front();
                }
                let _ = self.activity_tx.send(event);

                tracing::info!(
                    game_id = %self.game_id,
                    round = state.round,
                    blitzer = "null",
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
                false
            } else {
                true
            }
        };

        if should_schedule_next {
            self.maybe_schedule_stall(epoch, false);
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
    /// normal game flow. Only available in debug builds.
    #[cfg(debug_assertions)]
    pub fn finish_for_testing(&self) {
        let mut state = self.lock_write();
        state.phase = GamePhase::Finished;
        state.state_version += 1;
        state.view = build_view(self.game_id, &self.config, &state);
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
                return Ok(self.cache_noop(&mut state, player_id, action_id, action));
            }
        };

        let player_index = match hidden
            .players
            .iter()
            .position(|player| player.player_id == player_id.to_string())
        {
            Some(index) => index,
            None => {
                return Ok(self.cache_noop(&mut state, player_id, action_id, action));
            }
        };

        // DealWood is handled as its own action path.
        if let GameAction::DealWood = &action {
            let hand_len = hidden.players[player_index].hand.len();
            if hand_len == 0 {
                return Ok(self.cache_noop(&mut state, player_id, action_id, action));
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

            state.stall_epoch = state.stall_epoch.wrapping_add(1);
            state.stall_rotation_count = 0;
            state.stall_cycle_length = {
                let mut max_wood = 0u32;
                if let Some(hidden) = state.hidden.as_ref() {
                    for player in &hidden.players {
                        max_wood = max_wood.max(player.wood.len() as u32);
                    }
                }
                if max_wood == 0 {
                    1
                } else {
                    max_wood
                }
            };

            let has_legal = state.hidden.as_ref().map(has_legal_play).unwrap_or(false);
            let epoch = state.stall_epoch;
            if !state.replaying {
                self.maybe_schedule_stall(epoch, has_legal);
            }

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
                return Ok(self.cache_noop(&mut state, player_id, action_id, action));
            }

            {
                let player_state = &mut hidden.players[player_index];
                player_state.hand = std::mem::take(&mut player_state.wood);
            }

            state.state_version += 1;
            state.view = build_view(self.game_id, &self.config, &state);

            state.stall_epoch = state.stall_epoch.wrapping_add(1);
            state.stall_rotation_count = 0;
            state.stall_cycle_length = {
                let mut max_wood = 0u32;
                if let Some(hidden) = state.hidden.as_ref() {
                    for player in &hidden.players {
                        max_wood = max_wood.max(player.wood.len() as u32);
                    }
                }
                if max_wood == 0 {
                    1
                } else {
                    max_wood
                }
            };

            let has_legal = state.hidden.as_ref().map(has_legal_play).unwrap_or(false);
            let epoch = state.stall_epoch;
            if !state.replaying {
                self.maybe_schedule_stall(epoch, has_legal);
            }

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
                        // invalid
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
                                    if !same_post {
                                        let one_lower = top.number + 1 == target_top.number;
                                        let alt_gender =
                                            top.color.gender() != target_top.color.gender();
                                        if one_lower && alt_gender {
                                            is_valid = true;
                                            played_card = Some(top);
                                            move_target_index = Some(target_idx);
                                            source_post_index = match move_source {
                                                ActionSource::Post { index } => {
                                                    Some(*index as usize)
                                                }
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
        }

        if !is_valid {
            return Ok(self.cache_noop(&mut state, player_id, action_id, action));
        }

        // Apply the mutation.
        let played = match played_card {
            Some(card) => card,
            None => {
                return Ok(self.cache_noop(&mut state, player_id, action_id, action));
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
                        // Refill the now-empty source Post Pile from the Blitz top.
                        if player_state.post_piles[idx].is_empty() && !player_state.blitz.is_empty()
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
                if player_state.post_piles[idx].is_empty() && !player_state.blitz.is_empty() {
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
                        return Ok(self.cache_noop(&mut state, player_id, action_id, action));
                    }
                }
                Some(DutchTarget::New) => {
                    hidden.dutch_piles.push(dutch_blitz_core::DutchPile {
                        color: played.color,
                        cards: vec![played.clone()],
                    });
                }
                None => {
                    return Ok(self.cache_noop(&mut state, player_id, action_id, action));
                }
            }
        }

        let blitz_now_empty = hidden.players[player_index].blitz.is_empty();

        state.state_version += 1;
        state.view = build_view(self.game_id, &self.config, &state);

        // Reset the stall epoch on a successful player action.
        state.stall_epoch = state.stall_epoch.wrapping_add(1);
        state.stall_rotation_count = 0;
        state.stall_cycle_length = {
            let mut max_wood = 0u32;
            if let Some(hidden) = state.hidden.as_ref() {
                for player in &hidden.players {
                    max_wood = max_wood.max(player.wood.len() as u32);
                }
            }
            if max_wood == 0 {
                1
            } else {
                max_wood
            }
        };

        let has_legal = state.hidden.as_ref().map(has_legal_play).unwrap_or(false);
        let epoch = state.stall_epoch;
        if !blitz_now_empty && !state.replaying {
            self.maybe_schedule_stall(epoch, has_legal);
        }

        // Round-end guard: if Blitz is now empty, end the round.
        if blitz_now_empty {
            state.blitzer = Some(player_id);
            score_round(&mut state);

            let target = self.config.target_score() as i32;
            let finished = state.cumulative_scores.iter().any(|s| *s >= target);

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

                state.view = build_view(self.game_id, &self.config, &state);

                state.activity_seq += 1;
                let event = ActivityEvent {
                    seq: state.activity_seq,
                    ts: rfc3339_now(),
                    game_id: self.game_id.to_string(),
                    round: state.round,
                    kind: "game_ended".to_owned(),
                    state_version: state.state_version,
                    player: None,
                    summary: "Game ended".to_owned(),
                    details: serde_json::json!({
                        "winners": state.winners.iter().map(|id| id.to_string()).collect::<Vec<_>>(),
                    }),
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
            } else {
                state.phase = GamePhase::RoundOver;
                state.winners = Vec::new();
                state.view = build_view(self.game_id, &self.config, &state);

                state.activity_seq += 1;
                let event = ActivityEvent {
                    seq: state.activity_seq,
                    ts: rfc3339_now(),
                    game_id: self.game_id.to_string(),
                    round: state.round,
                    kind: "round_ended".to_owned(),
                    state_version: state.state_version,
                    player: None,
                    summary: "Round ended".to_owned(),
                    details: serde_json::json!({
                        "blitzer": player_id.to_string(),
                    }),
                };
                state.activity.push_back(event.clone());
                if state.activity.len() > 1024 {
                    state.activity.pop_front();
                }
                let _ = self.activity_tx.send(event);

                tracing::info!(
                    game_id = %self.game_id,
                    round = state.round,
                    blitzer = %player_id,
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
            }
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

    fn cache_noop(
        &self,
        state: &mut GameState,
        player_id: Uuid,
        action_id: String,
        action: GameAction,
    ) -> ActionOutcome {
        // state unchanged
        let view = Arc::clone(&state.view);
        let version = state.state_version;
        let payload_json = serde_json::to_string(&action).unwrap_or_default();

        let cache = state.action_cache.entry(player_id).or_default();
        cache.push_back((
            action_id,
            CachedAction {
                payload_json,
                state_version: version,
                view: Arc::clone(&view),
            },
        ));
        if cache.len() > 256 {
            cache.pop_front();
        }

        ActionOutcome {
            state_version: version,
            view,
        }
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
        state.stall_epoch = 0;
        state.stall_rotation_count = 0;
        state.stall_cycle_length = 1;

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
    /// IDs never appear in the serialized public view. Compiled out of release
    /// builds so hidden card identities stay private in production.
    #[cfg(debug_assertions)]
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

                // Reset stall epoch for the new round.
                state.stall_epoch = state.stall_epoch.wrapping_add(1);
                state.stall_rotation_count = 0;
                state.stall_cycle_length = {
                    let mut max_wood = 0u32;
                    if let Some(hidden) = state.hidden.as_ref() {
                        for player in &hidden.players {
                            max_wood = max_wood.max(player.wood.len() as u32);
                        }
                    }
                    if max_wood == 0 {
                        1
                    } else {
                        max_wood
                    }
                };

                let has_legal = state.hidden.as_ref().map(has_legal_play).unwrap_or(false);
                let epoch = state.stall_epoch;
                if !state.replaying {
                    self.maybe_schedule_stall(epoch, has_legal);
                }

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

fn has_legal_play(hidden: &dutch_blitz_core::HiddenGameState) -> bool {
    for player in &hidden.players {
        // Dutch plays.
        if let Some(top) = player.blitz.last() {
            let target_color = match top.color {
                dutch_blitz_core::Color::Blue => CardColor::Blue,
                dutch_blitz_core::Color::Red => CardColor::Red,
                dutch_blitz_core::Color::Yellow => CardColor::Yellow,
                dutch_blitz_core::Color::Green => CardColor::Green,
            };
            if dutch_target_for(&hidden.dutch_piles, top, target_color).is_some() {
                return true;
            }
        }
        for pile in &player.post_piles {
            if let Some(top) = pile.last() {
                let target_color = match top.color {
                    dutch_blitz_core::Color::Blue => CardColor::Blue,
                    dutch_blitz_core::Color::Red => CardColor::Red,
                    dutch_blitz_core::Color::Yellow => CardColor::Yellow,
                    dutch_blitz_core::Color::Green => CardColor::Green,
                };
                if dutch_target_for(&hidden.dutch_piles, top, target_color).is_some() {
                    return true;
                }
            }
        }
        if let Some(top) = player.wood.last() {
            let target_color = match top.color {
                dutch_blitz_core::Color::Blue => CardColor::Blue,
                dutch_blitz_core::Color::Red => CardColor::Red,
                dutch_blitz_core::Color::Yellow => CardColor::Yellow,
                dutch_blitz_core::Color::Green => CardColor::Green,
            };
            if dutch_target_for(&hidden.dutch_piles, top, target_color).is_some() {
                return true;
            }
        }

        // Post moves.
        if let Some(top) = player.blitz.last() {
            for target in &player.post_piles {
                if !target.is_empty() {
                    if let Some(tt) = target.last() {
                        if top.number + 1 == tt.number && top.color.gender() != tt.color.gender() {
                            return true;
                        }
                    }
                }
            }
        }
        for (si, src) in player.post_piles.iter().enumerate() {
            if let Some(top) = src.last() {
                for (ti, target) in player.post_piles.iter().enumerate() {
                    if si == ti || target.is_empty() {
                        continue;
                    }
                    if let Some(tt) = target.last() {
                        if top.number + 1 == tt.number && top.color.gender() != tt.color.gender() {
                            return true;
                        }
                    }
                }
            }
        }
        if let Some(top) = player.wood.last() {
            for target in &player.post_piles {
                if !target.is_empty() {
                    if let Some(tt) = target.last() {
                        if top.number + 1 == tt.number && top.color.gender() != tt.color.gender() {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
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
        let slot = Arc::new(GameSlot::new_with_stall_grace(
            config(2),
            Duration::from_secs(60),
        ));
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
}
