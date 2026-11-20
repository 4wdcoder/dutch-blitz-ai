//! In-memory game registry.

use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};

use dutch_blitz_core::GameConfig;
use dutch_blitz_protocol::PublicGameView;
use uuid::Uuid;

/// Thread-safe registry of games created in this process.
#[derive(Debug, Clone)]
pub struct GameRegistry {
    games: Arc<RwLock<HashMap<Uuid, StoredGame>>>,
}

impl GameRegistry {
    /// Returns an empty registry.
    pub fn new() -> Self {
        Self {
            games: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Stores a newly created game and returns its record.
    pub fn create(&self, config: GameConfig) -> StoredGame {
        let game_id = Uuid::new_v4();
        let view = Arc::new(PublicGameView::waiting(
            game_id.to_string(),
            config.target_score(),
        ));
        let record = StoredGame {
            game_id,
            config,
            view,
        };

        // Recover the map from a poisoned lock: values are inserted whole, so the
        // data is still consistent, and a panic here would drop the response
        // instead of returning the `internal` error envelope.
        let mut games = self
            .games
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        games.insert(game_id, record.clone());
        record
    }

    /// Returns a stored game by identifier.
    pub fn get(&self, game_id: Uuid) -> Option<StoredGame> {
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
    /// Returns the game identifier.
    pub const fn game_id(&self) -> Uuid {
        self.game_id
    }

    /// Returns the validated game configuration.
    pub const fn config(&self) -> GameConfig {
        self.config
    }

    /// Returns the public waiting view.
    pub fn view(&self) -> Arc<PublicGameView> {
        Arc::clone(&self.view)
    }
}
