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
    sync::{Arc, RwLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use dutch_blitz_core::{deal_round, GameConfig, HiddenGameState};
use dutch_blitz_protocol::{
    CardColor, DeckDesign, DutchPilesView, GamePhase, PlayerScoreView, PlayerView, PublicCard,
    PublicGameView,
};
use thiserror::Error;
use tokio::sync::watch;
use uuid::Uuid;

use crate::registry::StoredGame;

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
#[derive(Debug)]
struct GameState {
    phase: GamePhase,
    round: u32,
    state_version: u64,
    started_at: Option<String>,
    players: Vec<PlayerRecord>,
    registered: Vec<Uuid>,
    view: Arc<PublicGameView>,
    hidden: Option<HiddenGameState>,
}

/// Shared handle to one game's state and start barrier.
#[derive(Debug)]
pub struct GameSlot {
    game_id: Uuid,
    config: GameConfig,
    state: RwLock<GameState>,
    start_tx: watch::Sender<StartSignal>,
}

impl GameSlot {
    /// Creates an empty waiting game with no players.
    pub fn new(config: GameConfig) -> Self {
        let game_id = Uuid::new_v4();
        let view = Arc::new(PublicGameView::waiting(
            game_id.to_string(),
            config.target_score(),
        ));
        let (start_tx, _receiver) = watch::channel(StartSignal::Pending);

        Self {
            game_id,
            config,
            state: RwLock::new(GameState {
                phase: GamePhase::Waiting,
                round: 0,
                state_version: 0,
                started_at: None,
                players: Vec::new(),
                registered: Vec::new(),
                view,
                hidden: None,
            }),
            start_tx,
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

    /// Returns the latest public view.
    pub fn view(&self) -> Arc<PublicGameView> {
        self.lock_read().view.clone()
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
        let deck_design =
            DeckDesign::for_seat(seat).expect("seat is below the configured player count");
        state.players.push(PlayerRecord {
            player_id,
            name,
            seat,
            deck_design,
            token,
        });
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
        .map(|hidden| DutchPilesView {
            blue: dutch_pile_view(hidden.dutch_piles.first().map(Vec::as_slice).unwrap_or(&[])),
            red: dutch_pile_view(hidden.dutch_piles.get(1).map(Vec::as_slice).unwrap_or(&[])),
            yellow: dutch_pile_view(hidden.dutch_piles.get(2).map(Vec::as_slice).unwrap_or(&[])),
            green: dutch_pile_view(hidden.dutch_piles.get(3).map(Vec::as_slice).unwrap_or(&[])),
        })
        .unwrap_or_else(DutchPilesView::empty);

    let scores = state
        .players
        .iter()
        .map(|player| PlayerScoreView {
            player_id: player.player_id.to_string(),
            name: player.name.clone(),
            score: 0,
            round_score: 0,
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
        blitzer: None,
        winners: Vec::new(),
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
fn rfc3339_now() -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn config(player_count: u8) -> GameConfig {
        GameConfig::new(player_count, 75, Some(1234)).expect("valid test config")
    }

    fn join(slot: &GameSlot, name: &str) -> JoinOutcome {
        slot.join(name.to_owned()).expect("join should succeed")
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
