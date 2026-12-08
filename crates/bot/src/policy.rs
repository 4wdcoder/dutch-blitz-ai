//! Bot policies and the shared observation type.

use dutch_blitz_protocol::{ActionSource, GameAction, GamePhase, PublicCard, PublicGameView};

/// A client-computed observation passed to a policy.
#[derive(Debug, Clone)]
pub struct Observation {
    /// The acting player's id.
    pub you: String,
    /// The current public view.
    pub view: PublicGameView,
    /// Client-computed candidate actions.
    pub candidates: Vec<Candidate>,
}

/// A single candidate action with a human-readable label.
#[derive(Debug, Clone)]
pub struct Candidate {
    /// The action to submit.
    pub action: GameAction,
    /// A short label used in logs.
    pub label: String,
}

/// Computes all legal candidate actions for the current view.
///
/// Returns an empty list unless the game is `InProgress`. Candidates are
/// ordered: Dutch plays (Blitz, then Posts, then Wood), `deal_wood`,
/// `recycle_hand`, then legal `move_to_post` moves.
pub fn candidates(you: &str, view: &PublicGameView) -> Vec<Candidate> {
    if view.phase != GamePhase::InProgress {
        return Vec::new();
    }
    let mut out = Vec::new();
    let me = match view.players.iter().find(|p| p.player_id == you) {
        Some(m) => m,
        None => return out,
    };
    let dutch = &view.dutch_piles;

    // Dutch plays.
    if let Some(card) = &me.blitz_top {
        if let Some(action) = simple::dutch_play(card, &ActionSource::Blitz, dutch) {
            out.push(Candidate {
                action,
                label: format!("play_to_dutch blitz {}", card.id),
            });
        }
    }
    for (i, pile) in me.post_piles.iter().enumerate() {
        if let Some(card) = pile.last() {
            let src = ActionSource::Post { index: i as u8 };
            if let Some(action) = simple::dutch_play(card, &src, dutch) {
                out.push(Candidate {
                    action,
                    label: format!("play_to_dutch post {} {}", i, card.id),
                });
            }
        }
    }
    if let Some(card) = &me.wood_top {
        if let Some(action) = simple::dutch_play(card, &ActionSource::Wood, dutch) {
            out.push(Candidate {
                action,
                label: format!("play_to_dutch wood {}", card.id),
            });
        }
    }

    if me.hand_count > 0 {
        out.push(Candidate {
            action: GameAction::DealWood,
            label: "deal_wood".to_string(),
        });
    }
    if me.wood_count > 0 && me.hand_count == 0 {
        out.push(Candidate {
            action: GameAction::RecycleHand,
            label: "recycle_hand".to_string(),
        });
    }

    // Legal move_to_post moves (all, not just useful ones).
    let mut sources: Vec<(ActionSource, &PublicCard)> = Vec::new();
    if let Some(card) = &me.blitz_top {
        sources.push((ActionSource::Blitz, card));
    }
    for (i, pile) in me.post_piles.iter().enumerate() {
        if let Some(card) = pile.last() {
            sources.push((ActionSource::Post { index: i as u8 }, card));
        }
    }
    if let Some(card) = &me.wood_top {
        sources.push((ActionSource::Wood, card));
    }
    for (source, card) in &sources {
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
            if one_lower && gender_diff {
                out.push(Candidate {
                    action: GameAction::MoveToPost {
                        source: source.clone(),
                        card_id: card.id.clone(),
                        target_post: target_post as u8,
                    },
                    label: format!(
                        "move_to_post {:?} {} -> post {}",
                        source, card.id, target_post
                    ),
                });
            }
        }
    }
    out
}

/// Model decision hook. Replace this body with real inference.
///
/// Example:
/// ```ignore
/// let features = encode(obs);
/// let action_index = model.predict(&features);
/// return decode(action_index, &obs.candidates);
/// ```
pub fn model_decision(obs: &Observation) -> Option<GameAction> {
    let _ = obs;
    None
}

/// A policy chooses the next action (or `None` to wait/poll).
pub trait Policy {
    /// Returns the next action to submit, if any.
    fn choose(&mut self, obs: &Observation) -> Option<GameAction>;
}

// #region SimplePolicy - The simple policy is a baseline bot that plays the first legal Dutch play, then deals/recycles, then moves to post.

/// A policy that delegates to the simple sequential policy.
#[derive(Debug, Clone, Copy)]
pub struct SimplePolicy;

impl Policy for SimplePolicy {
    fn choose(&mut self, obs: &Observation) -> Option<GameAction> {
        simple::choose(obs)
    }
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

    /// Returns a Dutch play for `card` if `dutch` accepts it.
    pub fn dutch_play(
        card: &PublicCard,
        source: &ActionSource,
        dutch: &dutch_blitz_protocol::DutchPilesView,
    ) -> Option<GameAction> {
        if !dutch.accepts(card.color, card.number) {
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
                // Ignore if cards are the same gender.
                if card.color.gender() == target_top.color.gender() {
                    continue;
                }
                // Ignore card if not one digit lower.
                if card.number - target_top.number != 1{
                    continue;
                }
                // For a multi-card post pile that is the card beneath; for a
                // single-card post (refilled from the Blitz pile) exposure is
                // unverifiable, so the move is not considered useful.
                if !(beneath
                        .map(|c| is_dutch_playable(c, dutch))
                        .unwrap_or(false)) {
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
        dutch.accepts(card.color, card.number)
    }
}

// #endregion

// #region MidPolicy - The mid policy is a slightly more effective variant of the simple policy.

/// A policy that delegates to the mid policy.
#[derive(Debug, Clone, Copy)]
pub struct MidPolicy;

impl Policy for MidPolicy {
    fn choose(&mut self, obs: &Observation) -> Option<GameAction> {
        mid::choose(obs)
    }
}


/// Mid policy module: a slightly more effective variant of `simple`.
pub mod mid {
    use super::*;

    /// Chooses the next action for the mid bot.
    pub fn choose(obs: &Observation) -> Option<GameAction> {
        let view = &obs.view;
        if view.phase != GamePhase::InProgress {
            return None;
        }
        let me = view.players.iter().find(|p| p.player_id == obs.you)?;
        let dutch = &view.dutch_piles;

        // 1. Dutch plays: blitz first, then posts (empty-pile, chaining, then index), then wood.
        if let Some(card) = &me.blitz_top {
            if let Some(action) = dutch_play(card, &ActionSource::Blitz, dutch) {
                return Some(action);
            }
        }
        // Collect legal post plays.
        let mut post_plays: Vec<(usize, GameAction)> = Vec::new();
        for (i, pile) in me.post_piles.iter().enumerate() {
            if let Some(card) = pile.last() {
                let source = ActionSource::Post { index: i as u8 };
                if let Some(action) = dutch_play(card, &source, dutch) {
                    post_plays.push((i, action));
                }
            }
        }
        // Sort: empty pile first, then chaining (beneath playable), then index.
        post_plays.sort_by_key(|(i, _)| {
            let pile = &me.post_piles[*i];
            let empty = if pile.len() == 1 { 0 } else { 1 };
            let beneath_playable = if pile.len() >= 2 {
                is_dutch_playable(&pile[pile.len() - 2], dutch)
            } else {
                false
            };
            let chain = if beneath_playable { 0 } else { 1 };
            (empty, chain, *i)
        });
        if let Some((_, action)) = post_plays.into_iter().next() {
            return Some(action);
        }
        if let Some(card) = &me.wood_top {
            if let Some(action) = dutch_play(card, &ActionSource::Wood, dutch) {
                return Some(action);
            }
        }

        // 2. Blitz offloads: shed a -2 Blitz card before dealing.
        // a. blitz -> post (direct reduction + reveal).
        if let Some(card) = &me.blitz_top {
            for (target_post, target_pile) in me.post_piles.iter().enumerate() {
                if target_pile.is_empty() {
                    continue;
                }
                let target_top = match target_pile.last() {
                    Some(t) => t,
                    None => continue,
                };
                if card.number.checked_add(1) != Some(target_top.number) {
                    continue;
                }
                if card.color.gender() == target_top.color.gender() {
                    continue;
                }
                return Some(GameAction::MoveToPost {
                    source: ActionSource::Blitz,
                    card_id: card.id.clone(),
                    target_post: target_post as u8,
                });
            }
        }
        // b. post -> post emptying the source (triggers Blitz refill), only
        //    worthwhile when there is a Blitz card to shed.
        if me.blitz_top.is_some() {
            for (i, pile) in me.post_piles.iter().enumerate() {
                if pile.len() != 1 {
                    continue;
                }
                let card = match pile.last() {
                    Some(c) => c,
                    None => continue,
                };
                for (target_post, target_pile) in me.post_piles.iter().enumerate() {
                    if target_post == i {
                        continue;
                    }
                    if target_pile.is_empty() {
                        continue;
                    }
                    let target_top = match target_pile.last() {
                        Some(t) => t,
                        None => continue,
                    };
                    if card.number.checked_add(1) != Some(target_top.number) {
                        continue;
                    }
                    if card.color.gender() == target_top.color.gender() {
                        continue;
                    }
                    return Some(GameAction::MoveToPost {
                        source: ActionSource::Post { index: i as u8 },
                        card_id: card.id.clone(),
                        target_post: target_post as u8,
                    });
                }
            }
        }
        // 3. Deal wood if hand non-empty.
        if me.hand_count > 0 {
            return Some(GameAction::DealWood);
        }
        // 4. Recycle hand if wood non-empty.
        if me.wood_count > 0 {
            return Some(GameAction::RecycleHand);
        }
        // 5. simple's last-resort move (exposed card must be Dutch-playable).
        if let Some(action) = last_resort_move(me, dutch) {
            return Some(action);
        }
        None
    }

    /// Returns a Dutch play for `card` if `dutch` accepts it.
    pub fn dutch_play(
        card: &PublicCard,
        source: &ActionSource,
        dutch: &dutch_blitz_protocol::DutchPilesView,
    ) -> Option<GameAction> {
        if !dutch.accepts(card.color, card.number) {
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
                let one_lower = card.number.checked_add(1) == Some(target_top.number);
                let gender_diff = card.color.gender() != target_top.color.gender();
                if !(one_lower && gender_diff) {
                    continue;
                }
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
        dutch.accepts(card.color, card.number)
    }
}

// #endregion

// #region NoopPolicy - A no-op policy used as the default for the template bot.

/// A no-op policy used as the default for the template bot.
#[derive(Debug, Clone, Copy)]
pub struct NoopPolicy;

impl Policy for NoopPolicy {
    fn choose(&mut self, obs: &Observation) -> Option<GameAction> {
        model_decision(obs)
    }
}

// #endregion

// #region RandomPolicy

/// A policy that chooses uniformly among the candidate actions.
#[derive(Debug)]
pub struct RandomPolicy {
    rng: rand::rngs::StdRng,
}

impl RandomPolicy {
    /// Creates a deterministic random policy from `seed`.
    #[must_use]
    pub fn new(seed: u64) -> Self {
        Self {
            rng: rand::SeedableRng::seed_from_u64(seed),
        }
    }
}

impl Policy for RandomPolicy {
    fn choose(&mut self, obs: &Observation) -> Option<GameAction> {
        use rand::Rng;
        if obs.candidates.is_empty() {
            return None;
        }
        let index = self.rng.gen_range(0..obs.candidates.len());
        Some(obs.candidates[index].action.clone())
    }
}

// #endregion RandomPolicy

// #region Tests

#[cfg(test)]
mod tests {
    use super::*;
    use dutch_blitz_protocol::{
        ActionSource, CardColor, DeckDesign, DutchPilesView, GamePhase, PlayerView, PublicCard,
        PublicGameView,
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
        let cands = candidates("p1", &view);
        let obs = Observation {
            you: "p1".to_string(),
            view,
            candidates: cands,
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
        let cands = candidates("p1", &view);
        let obs = Observation {
            you: "p1".to_string(),
            view,
            candidates: cands,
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
        let cands = candidates("p1", &view);
        let obs = Observation {
            you: "p1".to_string(),
            view,
            candidates: cands,
        };
        assert!(matches!(
            simple::choose(&obs),
            Some(GameAction::RecycleHand)
        ));
    }

    #[test]
    fn last_resort_move_to_post() {
        let mut view = base_view();
        view.dutch_piles.red = vec![dutch_blitz_protocol::DutchPileView {
            cards: vec![],
            top: Some(2),
            complete: false,
        }];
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
        let cands = candidates("p1", &view);
        let obs = Observation {
            you: "p1".to_string(),
            view,
            candidates: cands,
        };
        let action = simple::choose(&obs).unwrap();
        assert!(matches!(action, GameAction::MoveToPost { .. }));
    }

    struct CannedPolicy(GameAction);

    impl Policy for CannedPolicy {
        fn choose(&mut self, _obs: &Observation) -> Option<GameAction> {
            Some(self.0.clone())
        }
    }

    #[test]
    fn noop_policy_returns_none_by_default() {
        let view = base_view();
        let cands = candidates("p1", &view);
        let obs = Observation {
            you: "p1".to_string(),
            view,
            candidates: cands,
        };
        let mut policy = NoopPolicy;
        assert!(policy.choose(&obs).is_none());
    }

    #[test]
    fn candidates_empty_outside_in_progress() {
        let mut view = base_view();
        view.phase = GamePhase::Waiting;
        let cands = candidates("p1", &view);
        assert!(cands.is_empty());
    }

    #[test]
    fn candidates_include_deal_wood() {
        let mut view = base_view();
        let blitz_top = Some(card("p1:blue:5", CardColor::Blue, 5));
        view.players = vec![player_with(blitz_top, 5, None, 0, 3, vec![vec![]])];
        let cands = candidates("p1", &view);
        assert!(cands
            .iter()
            .any(|c| matches!(c.action, GameAction::DealWood)));
    }

    #[test]
    fn candidates_include_recycle_hand() {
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
        let cands = candidates("p1", &view);
        assert!(cands
            .iter()
            .any(|c| matches!(c.action, GameAction::RecycleHand)));
    }

    #[test]
    fn custom_policy_returns_canned_action() {
        let view = base_view();
        let cands = candidates("p1", &view);
        let obs = Observation {
            you: "p1".to_string(),
            view,
            candidates: cands,
        };
        let mut policy = CannedPolicy(GameAction::DealWood);
        assert!(matches!(policy.choose(&obs), Some(GameAction::DealWood)));
    }

    #[test]
    fn returns_none_when_stuck() {
        let mut view = base_view();
        // blitz top not playable, hand/wood empty, no useful move
        let blitz_top = Some(card("p1:blue:5", CardColor::Blue, 5));
        let post_top = card("p1:blue:7", CardColor::Blue, 7); // same gender as blue -> not legal move
        view.players = vec![player_with(blitz_top, 1, None, 0, 0, vec![vec![post_top]])];
        let cands = candidates("p1", &view);
        let obs = Observation {
            you: "p1".to_string(),
            view,
            candidates: cands,
        };
        assert!(simple::choose(&obs).is_none());
        assert!(mid::choose(&obs).is_none());
    }

    #[test]
    fn mid_plays_blitz_dutch_first() {
        let mut view = base_view();
        let blitz_top = Some(card("p1:blue:1", CardColor::Blue, 1));
        view.players = vec![player_with(blitz_top, 5, None, 0, 0, vec![vec![]])];
        let cands = candidates("p1", &view);
        let obs = Observation {
            you: "p1".to_string(),
            view,
            candidates: cands,
        };
        let action = mid::choose(&obs).unwrap();
        match action {
            GameAction::PlayToDutch { target_color, .. } => {
                assert_eq!(target_color, CardColor::Blue);
            }
            _ => panic!("expected play_to_dutch"),
        }
    }

    #[test]
    fn mid_prefers_post_emptying_play() {
        // Two posts: post0 has a single card (emptying -> blitz refill), post1 has two cards.
        // Both tops playable to Dutch. mid should pick the one that empties post0.
        let mut view = base_view();
        view.dutch_piles = DutchPilesView::empty();
        // two piles: one accepts blue 2 (top 1), one accepts blue 4 (top 3)
        view.dutch_piles.blue = vec![
            dutch_blitz_protocol::DutchPileView {
                cards: vec![],
                top: Some(1),
                complete: false,
            },
            dutch_blitz_protocol::DutchPileView {
                cards: vec![],
                top: Some(3),
                complete: false,
            },
        ];
        let c0 = card("p1:blue:2", CardColor::Blue, 2);
        let c1a = card("p1:blue:4", CardColor::Blue, 4);
        let c1b = card("p1:blue:3", CardColor::Blue, 3);
        view.players = vec![player_with(
            None,
            0,
            None,
            0,
            0,
            vec![vec![c0], vec![c1b, c1a]],
        )];
        let cands = candidates("p1", &view);
        let obs = Observation {
            you: "p1".to_string(),
            view,
            candidates: cands,
        };
        let action = mid::choose(&obs).unwrap();
        match action {
            GameAction::PlayToDutch { source, .. } => match source {
                ActionSource::Post { index } => assert_eq!(index, 0),
                _ => panic!("expected post source"),
            },
            _ => panic!("expected play_to_dutch"),
        }
    }

    #[test]
    fn mid_offloads_blitz_when_no_dutch_play() {
        // blitz top 5 (not playable, dutch empty), a legal blitz->post move exists.
        let mut view = base_view();
        let blitz_top = Some(card("p1:blue:5", CardColor::Blue, 5));
        let target_top = card("p1:yellow:6", CardColor::Yellow, 6); // opposite gender, one higher
        view.players = vec![player_with(
            blitz_top,
            5,
            None,
            0,
            0,
            vec![vec![target_top]],
        )];
        let cands = candidates("p1", &view);
        let obs = Observation {
            you: "p1".to_string(),
            view,
            candidates: cands,
        };
        let action = mid::choose(&obs);
        assert!(matches!(
            action,
            Some(GameAction::MoveToPost {
                source: ActionSource::Blitz,
                ..
            })
        ));
    }

    #[test]
    fn mid_falls_back_to_deal_wood() {
        let mut view = base_view();
        let blitz_top = Some(card("p1:blue:5", CardColor::Blue, 5));
        view.players = vec![player_with(blitz_top, 5, None, 0, 3, vec![vec![]])];
        let cands = candidates("p1", &view);
        let obs = Observation {
            you: "p1".to_string(),
            view,
            candidates: cands,
        };
        assert!(matches!(mid::choose(&obs), Some(GameAction::DealWood)));
    }

    #[test]
    fn mid_prefers_chaining_post() {
        // Two posts, both playable to Dutch (blue 2, blue 4 with dutch top 1 and 3).
        // post0's beneath (blue 1) is NOT playable (1 already top? actually 1 playable as start).
        // Make post1 chain: top blue 4, beneath blue 3, and dutch has top 3 so blue 4 playable,
        // and beneath blue 3 is playable (top 2? no). Simpler: ensure post0 beneath is playable.
        let mut view = base_view();
        view.dutch_piles.blue = vec![dutch_blitz_protocol::DutchPileView {
            cards: vec![],
            top: Some(1),
            complete: false,
        }];
        // also a pile accepting blue 4 (top 3)
        view.dutch_piles
            .blue
            .push(dutch_blitz_protocol::DutchPileView {
                cards: vec![],
                top: Some(3),
                complete: false,
            });
        let p0_top = card("p1:blue:2", CardColor::Blue, 2); // playable (top 1)
        let p0_beneath = card("p1:blue:5", CardColor::Blue, 5); // not playable
        let p1_top = card("p1:blue:4", CardColor::Blue, 4); // playable (top 3)
        let p1_beneath = card("p1:blue:2", CardColor::Blue, 2); // playable (top 1) -> chain
        view.players = vec![player_with(
            None,
            0,
            None,
            0,
            0,
            vec![vec![p0_beneath, p0_top], vec![p1_beneath, p1_top]],
        )];
        let cands = candidates("p1", &view);
        let obs = Observation {
            you: "p1".to_string(),
            view,
            candidates: cands,
        };
        let action = mid::choose(&obs).unwrap();
        match action {
            GameAction::PlayToDutch { source, .. } => match source {
                ActionSource::Post { index } => assert_eq!(index, 1),
                _ => panic!("expected post source"),
            },
            _ => panic!("expected play_to_dutch"),
        }
    }

    #[test]
    fn mid_post_emptying_offload() {
        // No Dutch play. post0 has a single card that can move to post1, emptying post0
        // -> blitz refill. Should be chosen.
        let mut view = base_view();
        let blitz_top = Some(card("p1:blue:9", CardColor::Blue, 9));
        let moving = card("p1:blue:5", CardColor::Blue, 5);
        let target_top = card("p1:yellow:6", CardColor::Yellow, 6);
        view.players = vec![player_with(
            blitz_top,
            2,
            None,
            0,
            0,
            vec![vec![moving], vec![target_top]],
        )];
        let cands = candidates("p1", &view);
        let obs = Observation {
            you: "p1".to_string(),
            view,
            candidates: cands,
        };
        let action = mid::choose(&obs);
        assert!(matches!(
            action,
            Some(GameAction::MoveToPost {
                source: ActionSource::Post { index: 0 },
                ..
            })
        ));
    }

    #[test]
    fn mid_falls_back_to_recycle_hand() {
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
        let cands = candidates("p1", &view);
        let obs = Observation {
            you: "p1".to_string(),
            view,
            candidates: cands,
        };
        assert!(matches!(mid::choose(&obs), Some(GameAction::RecycleHand)));
    }

    #[test]
    fn mid_policy_delegates() {
        let mut view = base_view();
        let blitz_top = Some(card("p1:blue:1", CardColor::Blue, 1));
        view.players = vec![player_with(blitz_top, 5, None, 0, 0, vec![vec![]])];
        let cands = candidates("p1", &view);
        let obs = Observation {
            you: "p1".to_string(),
            view,
            candidates: cands,
        };
        let mut policy = MidPolicy;
        assert!(matches!(
            policy.choose(&obs),
            Some(GameAction::PlayToDutch { .. })
        ));
    }
}

#[cfg(test)]
mod random_policy_tests {
    use super::{Observation, Policy, RandomPolicy};
    use dutch_blitz_protocol::{GameAction, GamePhase, PublicGameView};

    fn candidate(action: GameAction) -> super::Candidate {
        super::Candidate {
            action,
            label: "c".to_string(),
        }
    }

    #[test]
    fn random_policy_returns_none_for_empty_candidates() {
        let mut view = PublicGameView::waiting("g", 75);
        view.phase = GamePhase::InProgress;
        let obs = Observation {
            you: "p1".to_string(),
            view,
            candidates: Vec::new(),
        };
        let mut policy = RandomPolicy::new(1);
        assert!(policy.choose(&obs).is_none());
    }

    #[test]
    fn random_policy_chooses_a_listed_candidate() {
        let mut view = PublicGameView::waiting("g", 75);
        view.phase = GamePhase::InProgress;
        let candidates = vec![
            candidate(GameAction::DealWood),
            candidate(GameAction::RecycleHand),
        ];
        let obs = Observation {
            you: "p1".to_string(),
            view,
            candidates: candidates.clone(),
        };
        let mut policy = RandomPolicy::new(42);
        let chosen = policy.choose(&obs).expect("choice");
        assert!(candidates.iter().any(|c| c.action == chosen));
    }

    #[test]
    fn random_policy_is_deterministic_for_a_seed() {
        let mut view = PublicGameView::waiting("g", 75);
        view.phase = GamePhase::InProgress;
        let candidates = vec![
            candidate(GameAction::DealWood),
            candidate(GameAction::RecycleHand),
        ];
        let obs = Observation {
            you: "p1".to_string(),
            view: view.clone(),
            candidates: candidates.clone(),
        };
        let mut a = RandomPolicy::new(7);
        let mut b = RandomPolicy::new(7);
        let first = a.choose(&obs).unwrap();
        let second = b.choose(&obs).unwrap();
        assert_eq!(first, second);
    }
}

// #endregion