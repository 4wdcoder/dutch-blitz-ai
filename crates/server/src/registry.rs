//! In-memory game registry.

use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};

use std::time::Duration;

use dutch_blitz_core::GameConfig;
use dutch_blitz_protocol::PublicGameView;
use uuid::Uuid;

use crate::game::GameSlot;

/// Thread-safe registry of games created in this process.
#[derive(Clone)]
pub struct GameRegistry {
    games: Arc<RwLock<HashMap<Uuid, Arc<GameSlot>>>>,
}

impl GameRegistry {
    /// Returns an empty registry.
    pub fn new() -> Self {
        Self {
            games: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Stores a newly created game and returns its snapshot.
    pub fn create(&self, config: GameConfig, stall_grace: Option<Duration>) -> StoredGame {
        let slot = Arc::new(GameSlot::new_with_stall_grace(
            config,
            stall_grace.unwrap_or_else(|| Duration::from_millis(1000)),
        ));
        slot.set_self_ref(Arc::clone(&slot));
        let snapshot = slot.snapshot();

        // Recover the map from a poisoned lock: values are inserted whole, so the
        // data is still consistent, and a panic here would drop the response
        // instead of returning the `internal` error envelope.
        let mut games = self
            .games
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        games.insert(slot.game_id(), slot);
        snapshot
    }

    /// Returns a stored game by identifier.
    pub fn get(&self, game_id: Uuid) -> Option<StoredGame> {
        self.games
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&game_id)
            .map(|slot| slot.snapshot())
    }

    /// Returns the live handle for a game by identifier.
    pub fn get_slot(&self, game_id: Uuid) -> Option<Arc<GameSlot>> {
        self.games
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&game_id)
            .cloned()
    }
}

impl Default for GameRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// Immutable snapshot of a stored game.
#[derive(Debug, Clone)]
pub struct StoredGame {
    game_id: Uuid,
    config: GameConfig,
    view: Arc<PublicGameView>,
}

impl StoredGame {
    pub(crate) fn new(game_id: Uuid, config: GameConfig, view: Arc<PublicGameView>) -> Self {
        Self {
            game_id,
            config,
            view,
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
        Arc::clone(&self.view)
    }
}
