//! In-memory game registry.

use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};

use std::time::Duration;

use dutch_blitz_core::GameConfig;
use dutch_blitz_protocol::PublicGameView;
use uuid::Uuid;

use crate::{game::GameSlot, game_log::GameLogger};

/// Thread-safe registry of games created in this process.
#[derive(Clone)]
pub struct GameRegistry {
    games: Arc<RwLock<HashMap<Uuid, Arc<GameSlot>>>>,
    logger: Option<GameLogger>,
}

impl GameRegistry {
    /// Returns an empty registry.
    pub fn new() -> Self {
        Self {
            games: Arc::new(RwLock::new(HashMap::new())),
            logger: None,
        }
    }

    /// Returns a copy with game logging attached to every slot created
    /// from now on.
    #[must_use]
    pub fn with_game_logger(mut self, logger: GameLogger) -> Self {
        self.logger = Some(logger);
        self
    }

    /// Stores a newly created game and returns its snapshot.
    pub fn create(&self, config: GameConfig, stall_grace: Option<Duration>) -> StoredGame {
        let slot = Arc::new(GameSlot::new_with_stall_grace(
            config,
            stall_grace.unwrap_or(crate::game::DEFAULT_STALL_GRACE),
        ));
        slot.set_self_ref(Arc::clone(&slot));
        if let Some(logger) = &self.logger {
            slot.set_game_logger(Some(logger.clone()));
            slot.log_event(crate::game_log::GameLogEvent::GameCreated {
                game_id: slot.game_id(),
                seed: config.seed().unwrap_or(0),
                players: config.player_count().get(),
                target_score: config.target_score(),
                post_refill: config.post_refill(),
            });
        }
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

    /// Returns snapshots of every stored game.
    ///
    /// Slot handles are cloned under the read lock; snapshots are taken after
    /// the lock is released so view cloning cannot stall other readers.
    pub fn list(&self) -> Vec<StoredGame> {
        let slots: Vec<Arc<GameSlot>> = self
            .games
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .cloned()
            .collect();
        let mut snapshots: Vec<StoredGame> =
            slots.into_iter().map(|slot| slot.snapshot()).collect();
        snapshots.sort_by_key(|stored| stored.game_id());
        snapshots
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

#[cfg(test)]
mod tests {
    use super::*;
    use dutch_blitz_core::GameConfig;

    #[test]
    fn list_returns_created_games() {
        let registry = GameRegistry::new();
        let config = GameConfig::new(2, 75, None).expect("valid config");
        let stored = registry.create(config, None);
        let listed = registry.list();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].game_id(), stored.game_id());
    }

    #[test]
    fn list_empty_initially() {
        let registry = GameRegistry::new();
        assert!(registry.list().is_empty());
    }
}
