//! Scaffold policy for bot-ml1. Real inference arrives in ticket 12.

use std::path::PathBuf;

use crate::policy::{Observation, Policy};
use dutch_blitz_protocol::GameAction;

/// Policy used by `bot-ml1`.
///
/// The model directory is retained so later tickets can load an artifact without
/// changing the binary's command line. Inference currently delegates to the mid
/// policy.
#[derive(Debug, Clone)]
pub struct Ml1Policy {
    /// Directory containing a trained artifact, when supplied.
    pub model_dir: Option<PathBuf>,
}

impl Ml1Policy {
    /// Creates a scaffold policy.
    #[must_use]
    pub fn new(model_dir: Option<PathBuf>) -> Self {
        Self { model_dir }
    }
}

impl Policy for Ml1Policy {
    fn choose(&mut self, obs: &Observation) -> Option<GameAction> {
        crate::policy::mid::choose(obs)
    }
}

const _: () = {
    let _ = dutch_blitz_ml::FeatureSchema::VERSION;
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::{self, Observation};
    use dutch_blitz_protocol::{
        CardColor, DeckDesign, DutchPilesView, GamePhase, PlayerView, PublicCard, PublicGameView,
    };

    #[test]
    fn ml1_policy_delegates_to_mid() {
        let mut view = PublicGameView::waiting("g-1", 75);
        view.phase = GamePhase::InProgress;
        view.round = 1;
        view.state_version = 1;
        view.dutch_piles = DutchPilesView::empty();
        let blitz_top = Some(PublicCard {
            id: "p1:blue:1".to_string(),
            owner: "p1".to_string(),
            color: CardColor::Blue,
            number: 1,
        });
        view.players = vec![PlayerView {
            player_id: "p1".to_string(),
            name: "Alice".to_string(),
            seat: 0,
            deck_design: DeckDesign::Pump,
            post_piles: vec![vec![]],
            blitz_count: 5,
            blitz_top,
            wood_count: 0,
            wood_top: None,
            hand_count: 0,
        }];
        let cands = policy::candidates("p1", &view);
        let obs = Observation {
            you: "p1".to_string(),
            view,
            candidates: cands,
        };
        let mut ml1 = Ml1Policy::new(None);
        let mut mid = crate::policy::MidPolicy;
        assert_eq!(ml1.choose(&obs), mid.choose(&obs));
    }
}
