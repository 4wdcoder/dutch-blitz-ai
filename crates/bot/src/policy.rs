//! Bot policies and the shared observation type.

use dutch_blitz_protocol::{
    ActionSource, CardColor, GameAction, GamePhase, PublicCard, PublicGameView,
};

/// A client-computed observation passed to a policy.
#[derive(Debug, Clone)]
pub struct Observation {
    /// The acting player's id.
    pub you: String,
    /// The current public view.
    pub view: PublicGameView,
}

/// A single candidate action with a human-readable label.
#[derive(Debug, Clone)]
pub struct Candidate {
    /// The action to submit.
    pub action: GameAction,
    /// A short label used in logs.
    pub label: String,
}

/// A policy chooses the next action (or `None` to wait/poll).
pub trait Policy {
    /// Returns the next action to submit, if any.
    fn choose(&mut self, obs: &Observation) -> Option<GameAction>;
}

/// Simple policy module.
pub mod simple {
    use super::*;

    /// Chooses the next action for the simple sequential bot.
    pub fn choose(obs: &Observation) -> Option<GameAction> {
        let view = &obs.view;
        if view.phase != GamePhase::InProgress {
            return None;
        }
        let me = view.players.iter().find(|p| p.player_id == obs.you)?;
        let dutch = &view.dutch_piles;

        // 1. First legal Dutch play in Blitz -> Posts -> Wood order.
        if let Some(card) = &me.blitz_top {
            if let Some(action) = dutch_play(card, &ActionSource::Blitz, dutch) {
                return Some(action);
            }
        }
        for (i, pile) in me.post_piles.iter().enumerate() {
            if let Some(card) = pile.last() {
                let source = ActionSource::Post { index: i as u8 };
                if let Some(action) = dutch_play(card, &source, dutch) {
                    return Some(action);
                }
            }
        }
        if let Some(card) = &me.wood_top {
            if let Some(action) = dutch_play(card, &ActionSource::Wood, dutch) {
                return Some(action);
            }
        }

        // 2. Deal wood if hand non-empty.
        if me.hand_count > 0 {
            return Some(GameAction::DealWood);
        }

        // 3. Recycle hand if wood non-empty.
        if me.wood_count > 0 {
            return Some(GameAction::RecycleHand);
        }

        // 4. Last resort: move_to_post when the deal/recycle cycle is exhausted.
        last_resort_move(me, dutch)
    }

    fn dutch_play(
        card: &PublicCard,
        source: &ActionSource,
        dutch: &dutch_blitz_protocol::DutchPilesView,
    ) -> Option<GameAction> {
        let target = match card.color {
            CardColor::Blue => &dutch.blue,
            CardColor::Red => &dutch.red,
            CardColor::Yellow => &dutch.yellow,
            CardColor::Green => &dutch.green,
        };
        let legal = match target.top {
            None => card.number == 1,
            Some(top) => !target.complete && top + 1 == card.number,
        };
        if !legal {
            return None;
        }
        Some(GameAction::PlayToDutch {
            source: source.clone(),
            card_id: card.id.clone(),
            target_color: card.color,
        })
    }

    fn last_resort_move(
        me: &dutch_blitz_protocol::PlayerView,
        dutch: &dutch_blitz_protocol::DutchPilesView,
    ) -> Option<GameAction> {
        // Accessible cards in Blitz -> Posts -> Wood order, with the card beneath for posts.
        let mut sources: Vec<(ActionSource, &PublicCard, Option<&PublicCard>)> = Vec::new();
        if let Some(card) = &me.blitz_top {
            sources.push((ActionSource::Blitz, card, None));
        }
        for (i, pile) in me.post_piles.iter().enumerate() {
            if let Some(card) = pile.last() {
                let beneath = if pile.len() >= 2 {
                    Some(&pile[pile.len() - 2])
                } else {
                    None
                };
                sources.push((ActionSource::Post { index: i as u8 }, card, beneath));
            }
        }
        if let Some(card) = &me.wood_top {
            sources.push((ActionSource::Wood, card, None));
        }

        for (source, card, beneath) in &sources {
            for (target_post, target_pile) in me.post_piles.iter().enumerate() {
                if let ActionSource::Post { index } = source {
                    if *index as usize == target_post {
                        continue;
                    }
                }
                if target_pile.is_empty() {
                    continue;
                }
                let target_top = match target_pile.last() {
                    Some(t) => t,
                    None => continue,
                };
                let one_lower = card.number + 1 == target_top.number;
                let gender_diff = card.color.gender() != target_top.color.gender();
                if !(one_lower && gender_diff) {
                    continue;
                }
                // Only the card the server actually exposes after the move counts.
                // For a multi-card post pile that is the card beneath; for a
                // single-card post (refilled from the Blitz pile) exposure is
                // unverifiable, so the move is not considered useful.
                let exposed_playable = beneath
                    .map(|c| is_dutch_playable(c, dutch))
                    .unwrap_or(false);
                if !exposed_playable {
                    continue;
                }
                return Some(GameAction::MoveToPost {
                    source: source.clone(),
                    card_id: card.id.clone(),
                    target_post: target_post as u8,
                });
            }
        }
        None
    }

    fn is_dutch_playable(card: &PublicCard, dutch: &dutch_blitz_protocol::DutchPilesView) -> bool {
        let target = match card.color {
            CardColor::Blue => &dutch.blue,
            CardColor::Red => &dutch.red,
            CardColor::Yellow => &dutch.yellow,
            CardColor::Green => &dutch.green,
        };
        match target.top {
            None => card.number == 1,
            Some(top) => !target.complete && top + 1 == card.number,
        }
    }
}

/// A no-op policy used as the default for the template bot.
pub struct NoopPolicy;

impl Policy for NoopPolicy {
    fn choose(&mut self, _obs: &Observation) -> Option<GameAction> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dutch_blitz_protocol::{
        CardColor, DeckDesign, DutchPilesView, GamePhase, PlayerView, PublicCard, PublicGameView,
    };

    fn base_view() -> PublicGameView {
        let mut view = PublicGameView::waiting("g-1", 75);
        view.phase = GamePhase::InProgress;
        view.round = 1;
        view.state_version = 1;
        view.dutch_piles = DutchPilesView::empty();
        view
    }

    fn player_with(
        blitz_top: Option<PublicCard>,
        blitz_count: usize,
        wood_top: Option<PublicCard>,
        wood_count: usize,
        hand_count: usize,
        post_piles: Vec<Vec<PublicCard>>,
    ) -> PlayerView {
        PlayerView {
            player_id: "p1".to_string(),
            name: "Alice".to_string(),
            seat: 0,
            deck_design: DeckDesign::Pump,
            post_piles,
            blitz_count,
            blitz_top,
            wood_count,
            wood_top,
            hand_count,
        }
    }

    fn card(id: &str, color: CardColor, number: u8) -> PublicCard {
        PublicCard {
            id: id.to_string(),
            owner: "p1".to_string(),
            color,
            number,
        }
    }

    #[test]
    fn plays_first_legal_dutch_from_blitz() {
        let mut view = base_view();
        let blitz_top = Some(card("p1:blue:1", CardColor::Blue, 1));
        view.players = vec![player_with(blitz_top, 5, None, 0, 0, vec![vec![]])];
        let obs = Observation {
            you: "p1".to_string(),
            view,
        };
        let action = simple::choose(&obs).unwrap();
        match action {
            GameAction::PlayToDutch { target_color, .. } => {
                assert_eq!(target_color, CardColor::Blue);
            }
            _ => panic!("expected play_to_dutch"),
        }
    }

    #[test]
    fn falls_back_to_deal_wood() {
        let mut view = base_view();
        // no legal dutch play (blitz top 5, dutch empty)
        let blitz_top = Some(card("p1:blue:5", CardColor::Blue, 5));
        view.players = vec![player_with(blitz_top, 5, None, 0, 3, vec![vec![]])];
        let obs = Observation {
            you: "p1".to_string(),
            view,
        };
        assert!(matches!(simple::choose(&obs), Some(GameAction::DealWood)));
    }

    #[test]
    fn falls_back_to_recycle_hand() {
        let mut view = base_view();
        let blitz_top = Some(card("p1:blue:5", CardColor::Blue, 5));
        view.players = vec![player_with(
            blitz_top,
            5,
            Some(card("p1:red:2", CardColor::Red, 2)),
            4,
            0,
            vec![vec![]],
        )];
        let obs = Observation {
            you: "p1".to_string(),
            view,
        };
        assert!(matches!(
            simple::choose(&obs),
            Some(GameAction::RecycleHand)
        ));
    }

    #[test]
    fn last_resort_move_to_post() {
        let mut view = base_view();
        view.dutch_piles.red.top = Some(2);
        view.dutch_piles.red.complete = false;
        let source_top = card("p1:blue:4", CardColor::Blue, 4);
        let beneath = card("p1:red:3", CardColor::Red, 3);
        let target_top = card("p1:yellow:5", CardColor::Yellow, 5);
        view.players = vec![player_with(
            None,
            0,
            None,
            0,
            0,
            vec![vec![target_top], vec![beneath, source_top]],
        )];
        let obs = Observation {
            you: "p1".to_string(),
            view,
        };
        let action = simple::choose(&obs).unwrap();
        assert!(matches!(action, GameAction::MoveToPost { .. }));
    }

    #[test]
    fn returns_none_when_stuck() {
        let mut view = base_view();
        // blitz top not playable, hand/wood empty, no useful move
        let blitz_top = Some(card("p1:blue:5", CardColor::Blue, 5));
        let post_top = card("p1:blue:7", CardColor::Blue, 7); // same gender as blue -> not legal move
        view.players = vec![player_with(blitz_top, 1, None, 0, 0, vec![vec![post_top]])];
        let obs = Observation {
            you: "p1".to_string(),
            view,
        };
        assert!(simple::choose(&obs).is_none());
    }
}
