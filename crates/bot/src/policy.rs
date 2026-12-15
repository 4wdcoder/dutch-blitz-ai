//! Bot policies and the shared observation type.

use dutch_blitz_protocol::{
    ActionSource, GameAction, GamePhase, PostRefill, PublicCard, PublicGameView,
};

// #region Shared - observation, candidates, and helpers shared by simple and mid.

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
///
/// `PartialEq` lets tests assert that the candidate list itself is invariant
/// to information a legal player cannot see.
#[derive(Debug, Clone, PartialEq, Eq)]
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
/// `recycle_hand`, Blitz → empty-Post fills (Manual refill mode only),
/// then legal `move_to_post` moves onto non-empty Posts.
///
/// WARNING: the included `move_to_post` candidates are round-advancing per
/// the protocol classification (an accepted Post move counts as progress
/// and suppresses stall rotation), so they can ping-pong/cycle; fixed
/// `simple`/`mid` refuse longer→shorter and single-card Post moves whose
/// emptied pile could not be filled/refilled in `last_resort_move`, but
/// this candidate list does not filter them.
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

    // Manual-mode Post fills: the Blitz top onto each empty Post. In
    // Automatic mode empty Posts never persist during play and the server
    // rejects empty targets, so no fill candidates are offered.
    if view.post_refill == PostRefill::Manual {
        if let Some(card) = &me.blitz_top {
            for (i, pile) in me.post_piles.iter().enumerate() {
                if pile.is_empty() {
                    out.push(Candidate {
                        action: GameAction::MoveToPost {
                            source: ActionSource::Blitz,
                            card_id: card.id.clone(),
                            target_post: i as u8,
                        },
                        label: format!("fill_post blitz {} -> post {}", card.id, i),
                    });
                }
            }
        }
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
            if post_pair_legal(card, target_top) {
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

/// A policy chooses the next action (or `None` to wait/poll).
pub trait Policy {
    /// Returns the next action to submit, if any.
    fn choose(&mut self, obs: &Observation) -> Option<GameAction>;
}

/// Is `card` legally movable from a Post source onto `target_top`?
///
/// The single Post-pair rule the whole file shares: exactly one lower — via
/// `checked_add`, which never underflows the way `card.number -
/// target_top.number` did — and alternating gender (`RULES.MD` "Post Piles").
fn post_pair_legal(card: &PublicCard, target_top: &PublicCard) -> bool {
    card.number.checked_add(1) == Some(target_top.number)
        && card.color.gender() != target_top.color.gender()
}

/// Fill the lowest-indexed empty Post Pile from the Blitz top (Manual mode).
///
/// This is the player-decision replacement for the server's automatic
/// refill: it sheds a Blitz card and restores a playable slot, and it is
/// deliberately a policy step — taken promptly by `simple`/`mid` in normal
/// play, delayed by endgame farming policies. Returns `None` in Automatic
/// mode (empty Posts never persist and the server rejects empty targets),
/// when the Blitz pile is empty, or when no Post Pile is empty.
fn fill_empty_post(
    me: &dutch_blitz_protocol::PlayerView,
    post_refill: PostRefill,
) -> Option<GameAction> {
    if post_refill != PostRefill::Manual {
        return None;
    }
    let card = me.blitz_top.as_ref()?;
    let target_post = me.post_piles.iter().position(|pile| pile.is_empty())? as u8;
    Some(GameAction::MoveToPost {
        source: ActionSource::Blitz,
        card_id: card.id.clone(),
        target_post,
    })
}

/// Last-resort `move_to_post` decided from visible information only.
///
/// Sources are tried in Blitz -> Posts -> Wood order, consulting only public
/// card tops, Post pile lengths, and the visible Blitz top:
///
/// - `Blitz -> Post` and `Wood -> Post` keep their existing checks (one lower
///   and alternating gender). The `Wood` arm is shadowed in practice: both
///   callers return `RecycleHand` whenever `wood_count > 0`, so this helper is
///   only reached with an empty Wood pile and therefore no `wood_top`.
/// - A `Post -> Post` source additionally obeys the Post rule: a single-card
///   source only moves when the visible Blitz top can refill the emptied pile
///   (Automatic mode) or fill it on a later step (Manual mode) — the gate is
///   Blitz availability either way — and a longer source is never split onto
///   a shorter target. Taking a Post top onto a target at least as long as
///   the source strictly increases `Σ len²`, so Post tops can never cycle
///   forever (an empty target can only shrink `Σ len²`, which is why this
///   helper never targets one; fills are the explicit `fill_empty_post`
///   step). That matters because an accepted Post move counts as progress
///   on the server — it suppresses the scheduled stall rotation — and a
///   ping-pong loop would hang the round instead of letting `try_rotate`
///   end it.
///
/// No card hidden under a Post top is ever read: a buried card is face down
/// for every player (`RULES.MD` "Replacing Empty Post Piles").
fn last_resort_move(me: &dutch_blitz_protocol::PlayerView) -> Option<GameAction> {
    // Accessible cards in Blitz -> Posts -> Wood order.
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
        // Source-level Post rule, decided once per source: emptying a
        // single-card Post refills it from the visible Blitz top (Automatic)
        // or leaves it empty to be filled from that same top (Manual); with
        // no Blitz top the pile would only lose a playable slot, so refuse.
        let post_source = match source {
            ActionSource::Post { index } => {
                // ISSUE-39 DEPENDENCY: this depth only means something while
                // the view keeps the acting player's own Post piles at full
                // length. If issue 39 truncates them to `[top]`, every pile
                // reads as 1 here and the length rule below silently
                // degenerates — with no compile error.
                let source_len = me.post_piles[*index as usize].len();
                if source_len == 1 && me.blitz_top.is_none() {
                    continue;
                }
                Some((*index as usize, source_len))
            }
            ActionSource::Blitz | ActionSource::Wood => None,
        };

        for (target_post, target_pile) in me.post_piles.iter().enumerate() {
            // Target-level Post rules: never move onto the source pile, and
            // never split a longer source onto a shorter target — only moves
            // that raise `Σ len²` are allowed, which rules out a cycle.
            if let Some((source_index, source_len)) = post_source {
                if source_index == target_post || target_pile.len() < source_len {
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
            if !post_pair_legal(card, target_top) {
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
// #endregion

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

        // 2. Fill an empty Post from Blitz (Manual mode): restoring the
        //    playable slot the automatic refill used to provide for free.
        if let Some(action) = fill_empty_post(me, view.post_refill) {
            return Some(action);
        }

        // 3. Deal wood if hand non-empty.
        if me.hand_count > 0 {
            return Some(GameAction::DealWood);
        }

        // 4. Recycle hand if wood non-empty.
        if me.wood_count > 0 {
            return Some(GameAction::RecycleHand);
        }

        // 5. Last resort: move_to_post when the deal/recycle cycle is exhausted.
        last_resort_move(me)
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

        // 1. Dutch plays: blitz first, then posts, then wood. Post order is
        //    empty-pile-first in Automatic mode (emptying sheds a Blitz card
        //    via the refill) and plain index in Manual mode (emptying sheds
        //    nothing, so the preference has no effect to buy).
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
        // Sort: Automatic mode prefers the play that empties a pile (its
        // refill sheds a visible Blitz card); Manual mode is index-only.
        // The buried cards under the tops are never consulted either way.
        let automatic = view.post_refill == PostRefill::Automatic;
        post_plays.sort_by_key(|(i, _)| {
            let empty = if automatic && me.post_piles[*i].len() == 1 {
                0
            } else {
                1
            };
            (empty, *i)
        });
        if let Some((_, action)) = post_plays.into_iter().next() {
            return Some(action);
        }
        if let Some(card) = &me.wood_top {
            if let Some(action) = dutch_play(card, &ActionSource::Wood, dutch) {
                return Some(action);
            }
        }

        // 2. Fill an empty Post from Blitz (Manual mode): shed a -2 Blitz
        //    card and restore the playable slot, before any other offload.
        if let Some(action) = fill_empty_post(me, view.post_refill) {
            return Some(action);
        }

        // 3. Blitz offloads: shed a -2 Blitz card before dealing.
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
                if !post_pair_legal(card, target_top) {
                    continue;
                }
                return Some(GameAction::MoveToPost {
                    source: ActionSource::Blitz,
                    card_id: card.id.clone(),
                    target_post: target_post as u8,
                });
            }
        }
        // b. post -> post emptying the source (Automatic: the refill sheds
        //    at once; Manual: step 2 fills the emptied slot next tick, and
        //    that fill is what sheds), only worthwhile when there is a
        //    Blitz card to shed.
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
                    if !post_pair_legal(card, target_top) {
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
        // 4. Deal wood if hand non-empty.
        if me.hand_count > 0 {
            return Some(GameAction::DealWood);
        }
        // 5. Recycle hand if wood non-empty.
        if me.wood_count > 0 {
            return Some(GameAction::RecycleHand);
        }
        // 6. Last-resort move, decided from visible information only.
        if let Some(action) = last_resort_move(me) {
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
}

// #endregion

// #region PointyPolicy - Endgame point-farming variant of mid (bot-pointy ticket 01).

/// Error produced when a [`PointyPolicy`] threshold is outside `1..=9`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PointyThresholdError {
    /// The threshold was zero or greater than nine.
    #[error("pointy threshold must be between 1 and 9; got {value}")]
    Invalid {
        /// The rejected threshold value.
        value: u8,
    },
}

/// Endgame point-farming variant of [`MidPolicy`]: identical to `mid`
/// outside the endgame (see [`pointy::is_endgame`]), and inside it never
/// sheds a Blitz card — Wood/Post Dutch plays first, then hunting through
/// the Wood pile, then the unchanged `mid` fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointyPolicy {
    /// Endgame Blitz-count threshold, validated to `1..=9` by [`Self::try_new`].
    threshold: u8,
}

impl PointyPolicy {
    /// Creates a policy with the given endgame threshold.
    ///
    /// # Errors
    ///
    /// Returns [`PointyThresholdError`] when `threshold` is outside `1..=9`;
    /// out-of-range values are rejected, never clamped.
    pub fn try_new(threshold: u8) -> Result<Self, PointyThresholdError> {
        if (pointy::MIN_THRESHOLD..=pointy::MAX_THRESHOLD).contains(&threshold) {
            Ok(Self { threshold })
        } else {
            Err(PointyThresholdError::Invalid { value: threshold })
        }
    }

    /// Returns the endgame Blitz-count threshold this policy was built with.
    #[must_use]
    pub const fn threshold(&self) -> u8 {
        self.threshold
    }
}

impl Default for PointyPolicy {
    fn default() -> Self {
        Self {
            threshold: pointy::DEFAULT_THRESHOLD,
        }
    }
}

impl Policy for PointyPolicy {
    fn choose(&mut self, obs: &Observation) -> Option<GameAction> {
        pointy::choose(obs, self.threshold)
    }
}

/// Pointy policy module: `mid` plus endgame point farming.
pub mod pointy {
    use super::*;

    /// Default endgame threshold: farm once at most this many Blitz cards remain.
    pub const DEFAULT_THRESHOLD: u8 = 5;
    /// Smallest accepted threshold.
    pub const MIN_THRESHOLD: u8 = 1;
    /// Largest accepted threshold.
    pub const MAX_THRESHOLD: u8 = 9;

    /// Is the acting player in the pointy endgame for `threshold`?
    ///
    /// All of: the acting player is found, `1 <= blitz_count <= threshold`,
    /// and there is at least one opponent with **every** opponent's
    /// `blitz_count` strictly greater. A tie for lowest (or any opponent
    /// at/below) is not endgame, so plain `mid` resumes.
    pub fn is_endgame(view: &PublicGameView, you: &str, threshold: u8) -> bool {
        let Some(me) = view.players.iter().find(|p| p.player_id == you) else {
            return false;
        };
        if me.blitz_count == 0 || me.blitz_count > usize::from(threshold) {
            return false;
        }
        // Single pass over the opponents (at most three in a real game):
        // `None` (solo view) is not endgame — `all` alone would be
        // vacuously true — and the check short-circuits at the first
        // opponent not strictly above me.
        let mut opponents = view.players.iter().filter(|p| p.player_id != you);
        match opponents.next() {
            Some(first) => {
                first.blitz_count > me.blitz_count
                    && opponents.all(|p| p.blitz_count > me.blitz_count)
            }
            None => false,
        }
    }

    /// Chooses the next action for the pointy bot.
    ///
    /// Outside the endgame this is exactly [`super::mid::choose`]. Inside
    /// it, Blitz cards are never shed, in this order:
    ///
    /// 1. Wood → Dutch, if the Wood top is Dutch-playable.
    /// 2. Post → Dutch by index. In Manual refill mode any pile length
    ///    farms (emptying leaves the pile empty, Blitz untouched); in
    ///    Automatic mode single-card piles are excluded, because playing
    ///    one triggers a Blitz refill. Filling an empty Post from Blitz
    ///    is itself shedding and is reached only via the fallback.
    /// 3. Hunt: `DealWood` if the hand is non-empty, else `RecycleHand`
    ///    if the Wood pile is non-empty. Returning `Some` here (rather
    ///    than `None`) matters: the runner's simple-policy fallback on
    ///    `None` would shed Blitz instead.
    /// 4. Fallback: [`super::mid::choose`] unchanged.
    ///
    /// `threshold` must be in `1..=9` ([`PointyPolicy::try_new`] enforces
    /// this for the binary path).
    pub fn choose(obs: &Observation, threshold: u8) -> Option<GameAction> {
        debug_assert!(
            (MIN_THRESHOLD..=MAX_THRESHOLD).contains(&threshold),
            "pointy threshold must be within 1..=9; use PointyPolicy::try_new"
        );
        let view = &obs.view;
        if view.phase != GamePhase::InProgress {
            return None;
        }
        if !is_endgame(view, &obs.you, threshold) {
            return mid::choose(obs);
        }
        let me = view.players.iter().find(|p| p.player_id == obs.you)?;
        let dutch = &view.dutch_piles;

        // 1. Farm the Wood top before anything that sheds Blitz.
        if let Some(card) = &me.wood_top {
            if let Some(action) = mid::dutch_play(card, &ActionSource::Wood, dutch) {
                return Some(action);
            }
        }

        // 2. Farm Post tops by index (mode-aware; see above). The buried
        //    cards under the tops are never consulted.
        for (i, pile) in me.post_piles.iter().enumerate() {
            if pile.is_empty() {
                continue;
            }
            if view.post_refill == PostRefill::Automatic && pile.len() == 1 {
                continue;
            }
            if let Some(card) = pile.last() {
                let source = ActionSource::Post { index: i as u8 };
                if let Some(action) = mid::dutch_play(card, &source, dutch) {
                    return Some(action);
                }
            }
        }

        // 3. Hunt through the Wood pile for a farmed card.
        if me.hand_count > 0 {
            return Some(GameAction::DealWood);
        }
        if me.wood_count > 0 {
            return Some(GameAction::RecycleHand);
        }

        // 4. Nothing to farm and nowhere to hunt: plain mid, shedding and
        //    all (fills, offloads, emptying plays) in mid's order.
        mid::choose(obs)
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
        // Legacy tests pin the Automatic refill rules they were written
        // under; Manual-mode tests flip this explicitly.
        view.post_refill = PostRefill::Automatic;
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

    fn obs_for(view: PublicGameView) -> Observation {
        let candidates = candidates("p1", &view);
        Observation {
            you: "p1".to_string(),
            view,
            candidates,
        }
    }

    fn dutch_pile(top: Option<u8>) -> dutch_blitz_protocol::DutchPileView {
        dutch_blitz_protocol::DutchPileView {
            cards: vec![],
            top,
            complete: false,
        }
    }

    /// The card physically buried under `top`: per `RULES.MD` "Post Piles" a
    /// Post descends by one and alternates gender, so the card under `top` is
    /// always `top + 1` in the opposite gender. Only the color — and therefore
    /// its Dutch-playability — may vary between two otherwise identical views.
    fn buried_for(top: &PublicCard, color: CardColor) -> PublicCard {
        let number = top.number + 1;
        let name = match color {
            CardColor::Blue => "blue",
            CardColor::Red => "red",
            CardColor::Yellow => "yellow",
            CardColor::Green => "green",
        };
        card(&format!("p1:{name}:{number}"), color, number)
    }

    /// Two views that differ only in the identity of the face-down cards under
    /// Post tops must produce the same candidates and the same action: a legal
    /// player never sees them. Every buried slot is varied in turn.
    #[test]
    fn buried_post_cards_do_not_change_the_action() {
        let target_top = card("p1:blue:3", CardColor::Blue, 3);
        let source_top = card("p1:green:2", CardColor::Green, 2);
        let filler_top = card("p1:yellow:7", CardColor::Yellow, 7);
        // Legal piles, bottom -> top: [top + 1, opposite gender, top].
        let base_buried = [
            buried_for(&target_top, CardColor::Yellow),
            // Dutch-playable to the red pile (top 2) in the base view only.
            buried_for(&source_top, CardColor::Red),
            buried_for(&filler_top, CardColor::Blue),
        ];
        let alt_buried = [
            buried_for(&target_top, CardColor::Green),
            buried_for(&source_top, CardColor::Blue),
            buried_for(&filler_top, CardColor::Red),
        ];

        let view_with = |buried: &[PublicCard; 3]| {
            let mut view = base_view();
            view.dutch_piles.red = vec![dutch_pile(Some(2))];
            view.players = vec![player_with(
                None,
                0,
                None,
                0,
                0,
                vec![
                    vec![buried[0].clone(), target_top.clone()],
                    vec![buried[1].clone(), source_top.clone()],
                    vec![buried[2].clone(), filler_top.clone()],
                ],
            )];
            view
        };

        let expected = GameAction::MoveToPost {
            source: ActionSource::Post { index: 1 },
            card_id: source_top.id.clone(),
            target_post: 0,
        };
        let view_a = view_with(&base_buried);

        for slot in 0..base_buried.len() {
            let mut flipped = base_buried.clone();
            flipped[slot] = alt_buried[slot].clone();
            let view_b = view_with(&flipped);
            assert_eq!(
                candidates("p1", &view_a),
                candidates("p1", &view_b),
                "candidates must not read the buried Post card (slot {slot})"
            );
        }

        // `mid` is checked before `simple`: on the pre-fix code
        // `simple::last_resort_move` underflows on any legal pair, so running
        // it first would crash before the oracle check gets to fail.
        for choose in [
            mid::choose as fn(&Observation) -> Option<GameAction>,
            simple::choose,
        ] {
            for slot in 0..base_buried.len() {
                let mut flipped = base_buried.clone();
                flipped[slot] = alt_buried[slot].clone();
                let view_b = view_with(&flipped);
                let a = choose(&obs_for(view_a.clone()));
                let b = choose(&obs_for(view_b));
                assert_eq!(
                    a, b,
                    "the action must not depend on the buried Post card (slot {slot})"
                );
                assert_eq!(
                    a,
                    Some(expected.clone()),
                    "the same legal move must be chosen in both views (slot {slot})"
                );
            }
        }
    }

    /// Both Post tops are Dutch-playable and both piles are the same length,
    /// so `mid`'s Post-play sort falls back to the index — never to the
    /// Dutch-playability of a buried card. The two views flip which buried
    /// card is Dutch-playable, which is the only thing the old `chain` key
    /// could see.
    #[test]
    fn mid_post_play_sort_is_invariant_to_buried_cards() {
        let p0_top = card("p1:blue:2", CardColor::Blue, 2);
        let p1_top = card("p1:blue:4", CardColor::Blue, 4);
        let view_with = |p0_buried: PublicCard, p1_buried: PublicCard| {
            let mut view = base_view();
            view.dutch_piles.blue = vec![dutch_pile(Some(1)), dutch_pile(Some(3))];
            // Accepts yellow 3 and yellow 5, so exactly one of the two legal
            // identities of each buried card is Dutch-playable.
            view.dutch_piles.yellow = vec![dutch_pile(Some(2)), dutch_pile(Some(4))];
            view.players = vec![player_with(
                None,
                0,
                None,
                0,
                0,
                vec![
                    vec![p0_buried, p0_top.clone()],
                    vec![p1_buried, p1_top.clone()],
                ],
            )];
            view
        };
        let view_a = view_with(
            buried_for(&p0_top, CardColor::Green),  // not Dutch-playable
            buried_for(&p1_top, CardColor::Yellow), // Dutch-playable (yellow top 4)
        );
        let view_b = view_with(
            buried_for(&p0_top, CardColor::Yellow), // Dutch-playable (yellow top 2)
            buried_for(&p1_top, CardColor::Green),  // not Dutch-playable
        );

        assert_eq!(
            candidates("p1", &view_a),
            candidates("p1", &view_b),
            "candidates must not read the buried Post cards"
        );

        let expected = GameAction::PlayToDutch {
            source: ActionSource::Post { index: 0 },
            card_id: p0_top.id.clone(),
            target_color: CardColor::Blue,
        };
        for choose in [
            mid::choose as fn(&Observation) -> Option<GameAction>,
            simple::choose,
        ] {
            let a = choose(&obs_for(view_a.clone()));
            let b = choose(&obs_for(view_b.clone()));
            assert_eq!(a, b, "the sort must not depend on the buried Post cards");
            assert_eq!(a, Some(expected.clone()), "index 0 must win in both views");
        }
    }

    /// Splitting a longer Post onto a shorter one is rejected: it would let
    /// Post tops cycle forever, and since every accepted Post move counts as
    /// progress, the round could never stall.
    #[test]
    fn longer_pile_is_not_split_onto_a_shorter_one() {
        let mut view = base_view();
        // The yellow Dutch pile (top 4) makes the source's buried card
        // Dutch-playable — exactly what the pre-fix oracle required — so this
        // test fails on the old code instead of passing vacuously.
        view.dutch_piles.yellow = vec![dutch_pile(Some(4))];
        let target_top = card("p1:green:5", CardColor::Green, 5);
        let source_under = card("p1:yellow:5", CardColor::Yellow, 5);
        let source_top = card("p1:blue:4", CardColor::Blue, 4);
        view.players = vec![player_with(
            None,
            0,
            None,
            0,
            0,
            vec![vec![target_top], vec![source_under, source_top]],
        )];
        let obs = obs_for(view);
        assert!(
            simple::choose(&obs).is_none(),
            "simple must not split a 2-card Post onto a 1-card Post"
        );
        assert!(
            mid::choose(&obs).is_none(),
            "mid must not split a 2-card Post onto a 1-card Post"
        );
    }

    /// Emptying a single-card Post refills it from the Blitz top; with an
    /// empty Blitz it would only remove a playable slot, so the move is
    /// rejected.
    #[test]
    fn single_card_source_is_rejected_when_blitz_is_empty() {
        let mut view = base_view();
        let target_under = card("p1:blue:6", CardColor::Blue, 6);
        let target_top = card("p1:yellow:5", CardColor::Yellow, 5);
        let source_top = card("p1:blue:4", CardColor::Blue, 4);
        view.players = vec![player_with(
            None,
            0,
            None,
            0,
            0,
            vec![vec![target_under, target_top], vec![source_top]],
        )];
        let obs = obs_for(view);
        assert!(
            simple::choose(&obs).is_none(),
            "simple must not empty a Post when the Blitz top cannot refill it"
        );
        assert!(
            mid::choose(&obs).is_none(),
            "mid must not empty a Post when the Blitz top cannot refill it"
        );
    }

    /// The old `card.number - target_top.number` check underflowed `u8` when
    /// the source card was lower than the target top (blue 2 vs yellow 5).
    #[test]
    fn simple_does_not_panic_when_source_number_is_below_target_top() {
        let mut view = base_view();
        view.dutch_piles.red = vec![dutch_pile(Some(2))];
        let target_under = card("p1:blue:6", CardColor::Blue, 6);
        let target_top = card("p1:yellow:5", CardColor::Yellow, 5);
        let source_under = card("p1:yellow:3", CardColor::Yellow, 3);
        let source_top = card("p1:blue:2", CardColor::Blue, 2);
        view.players = vec![player_with(
            None,
            0,
            None,
            0,
            0,
            vec![
                vec![target_under, target_top],
                vec![source_under, source_top],
            ],
        )];
        let obs = obs_for(view);
        assert!(
            simple::choose(&obs).is_none(),
            "blue 2 is not one below yellow 5, so no move is legal"
        );
        assert!(mid::choose(&obs).is_none());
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
        view.dutch_piles.red = vec![dutch_pile(Some(2))];
        let source_top = card("p1:blue:4", CardColor::Blue, 4);
        let target_top = card("p1:yellow:5", CardColor::Yellow, 5);
        // The source Post holds a single card, so emptying it refills from the
        // visible Blitz top: a legal move with known consequences.
        view.players = vec![player_with(
            Some(card("p1:blue:9", CardColor::Blue, 9)),
            3,
            None,
            0,
            0,
            vec![vec![target_top], vec![source_top]],
        )];
        let obs = obs_for(view);
        let action = simple::choose(&obs).expect("simple should move the single-card Post top");
        assert!(
            matches!(
                action,
                GameAction::MoveToPost {
                    source: ActionSource::Post { index: 1 },
                    target_post: 0,
                    ..
                }
            ),
            "expected post 1 -> post 0, got {action:?}"
        );
        let mid_action = mid::choose(&obs).expect("mid should move the single-card Post top");
        assert!(
            matches!(
                mid_action,
                GameAction::MoveToPost {
                    source: ActionSource::Post { index: 1 },
                    target_post: 0,
                    ..
                }
            ),
            "expected post 1 -> post 0, got {mid_action:?}"
        );
    }

    /// The re-enabled `Blitz -> Post` last resort: hand and wood are empty, no
    /// Dutch play exists, and the visible Blitz top fits a Post top. The old
    /// `beneath` gate could never accept a Blitz source (`beneath` is `None`
    /// for a non-Post pile), so this move was unreachable before ticket 38.
    #[test]
    fn simple_moves_blitz_to_post_as_a_last_resort() {
        let mut view = base_view();
        // Post-playable (yellow 6 is one higher and the other gender) but not
        // Dutch-playable: `base_view` has no Dutch piles at all.
        let blitz_top = Some(card("p1:blue:5", CardColor::Blue, 5));
        let target_top = card("p1:yellow:6", CardColor::Yellow, 6);
        view.players = vec![player_with(
            blitz_top,
            3,
            None,
            0,
            0,
            vec![vec![target_top]],
        )];
        let obs = obs_for(view);
        assert_eq!(
            simple::choose(&obs),
            Some(GameAction::MoveToPost {
                source: ActionSource::Blitz,
                card_id: "p1:blue:5".to_string(),
                target_post: 0,
            }),
            "simple should shed the visible Blitz top onto a Post"
        );
    }

    struct CannedPolicy(GameAction);

    impl Policy for CannedPolicy {
        fn choose(&mut self, _obs: &Observation) -> Option<GameAction> {
            Some(self.0.clone())
        }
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
        // Legally buried under blue:4 (one higher, opposite gender).
        let c1b = card("p1:green:5", CardColor::Green, 5);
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

    /// Post plays are ordered by (empty pile first, index). The old sort key
    /// preferred the Post whose *buried* card was Dutch-playable, which reads
    /// hidden information; both piles here are non-empty and equal length, so
    /// only the index decides. The yellow Dutch piles make the buried card
    /// under post 1 Dutch-playable and the one under post 0 not, so the old
    /// key would have ordered the plays the other way round.
    #[test]
    fn mid_orders_post_plays_by_index_not_by_buried_cards() {
        let mut view = base_view();
        view.dutch_piles.blue = vec![dutch_pile(Some(1)), dutch_pile(Some(3))];
        view.dutch_piles.yellow = vec![dutch_pile(Some(4))];
        let p0_buried = card("p1:green:3", CardColor::Green, 3); // not Dutch-playable
        let p0_top = card("p1:blue:2", CardColor::Blue, 2); // playable to top 1
        let p1_buried = card("p1:yellow:5", CardColor::Yellow, 5); // Dutch-playable to yellow top 4
        let p1_top = card("p1:blue:4", CardColor::Blue, 4); // playable to top 3
        view.players = vec![player_with(
            None,
            0,
            None,
            0,
            0,
            vec![vec![p0_buried, p0_top], vec![p1_buried, p1_top]],
        )];
        let obs = obs_for(view);
        let action = mid::choose(&obs).expect("mid has two legal Post plays");
        match action {
            GameAction::PlayToDutch { source, .. } => match source {
                ActionSource::Post { index } => {
                    assert_eq!(index, 0, "index decides, not the buried card")
                }
                _ => panic!("expected post source"),
            },
            other => panic!("expected play_to_dutch, got {other:?}"),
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

    /// Manual mode: an empty Post is filled from Blitz after Dutch plays
    /// and before dealing (the player-decision refill step).
    #[test]
    fn manual_simple_fills_empty_post_before_dealing() {
        let mut view = base_view();
        view.post_refill = PostRefill::Manual;
        let blitz_top = Some(card("p1:blue:5", CardColor::Blue, 5));
        view.players = vec![player_with(
            blitz_top,
            5,
            None,
            0,
            3,
            vec![vec![], vec![card("p1:yellow:6", CardColor::Yellow, 6)]],
        )];
        let obs = obs_for(view);
        assert_eq!(
            simple::choose(&obs),
            Some(GameAction::MoveToPost {
                source: ActionSource::Blitz,
                card_id: "p1:blue:5".to_string(),
                target_post: 0,
            }),
            "simple fills the empty Post instead of dealing while one is empty"
        );
        assert_eq!(
            mid::choose(&obs),
            simple::choose(&obs),
            "mid fills before its offloads and dealing too"
        );
    }

    /// Manual mode: a Dutch-playable Blitz top is still played before any
    /// fill, exactly as the Dutch-first step dictates.
    #[test]
    fn manual_dutch_play_precedes_fill() {
        let mut view = base_view();
        view.post_refill = PostRefill::Manual;
        let blitz_top = Some(card("p1:blue:1", CardColor::Blue, 1));
        view.players = vec![player_with(blitz_top, 5, None, 0, 3, vec![vec![]])];
        let obs = obs_for(view);
        assert!(matches!(
            simple::choose(&obs),
            Some(GameAction::PlayToDutch {
                source: ActionSource::Blitz,
                ..
            })
        ));
    }

    /// Automatic mode never offers (or takes) a fill: the candidate the
    /// Manual server accepts onto an empty Post is absent entirely.
    #[test]
    fn automatic_mode_has_no_fill_candidate() {
        let mut view = base_view();
        let blitz_top = Some(card("p1:blue:5", CardColor::Blue, 5));
        view.players = vec![player_with(
            blitz_top,
            5,
            None,
            0,
            0,
            vec![vec![], vec![card("p1:yellow:6", CardColor::Yellow, 6)]],
        )];
        let automatic = candidates("p1", &view);
        assert!(
            !automatic.iter().any(|c| matches!(
                &c.action,
                GameAction::MoveToPost {
                    source: ActionSource::Blitz,
                    target_post: 0,
                    ..
                }
            )),
            "Automatic views offer no Blitz fill onto the empty Post"
        );

        view.post_refill = PostRefill::Manual;
        let manual = candidates("p1", &view);
        assert!(
            manual.iter().any(|c| matches!(
                &c.action,
                GameAction::MoveToPost {
                    source: ActionSource::Blitz,
                    target_post: 0,
                    ..
                }
            )),
            "Manual views offer the Blitz fill onto the empty Post"
        );
    }

    /// Post-play ordering follows the refill mode: Automatic prefers the
    /// emptying play (its refill sheds Blitz); Manual is index-only.
    #[test]
    fn mid_post_order_depends_on_refill_mode() {
        let build = |post_refill: PostRefill| {
            let mut view = base_view();
            view.post_refill = post_refill;
            view.dutch_piles.blue = vec![dutch_pile(Some(1)), dutch_pile(Some(3))];
            let len2_top = card("p1:blue:2", CardColor::Blue, 2);
            let buried = card("p1:green:3", CardColor::Green, 3);
            let len1_top = card("p1:blue:4", CardColor::Blue, 4);
            view.players = vec![player_with(
                None,
                0,
                None,
                0,
                0,
                vec![vec![buried, len2_top], vec![len1_top]],
            )];
            obs_for(view)
        };

        let source_index =
            |obs: &Observation, choose: fn(&Observation) -> Option<GameAction>| match choose(obs) {
                Some(GameAction::PlayToDutch {
                    source: ActionSource::Post { index },
                    ..
                }) => index,
                other => panic!("expected a Post Dutch play, got {other:?}"),
            };

        assert_eq!(
            source_index(&build(PostRefill::Automatic), mid::choose),
            1,
            "Automatic prefers the emptying Post (refill sheds Blitz)"
        );
        assert_eq!(
            source_index(&build(PostRefill::Manual), mid::choose),
            0,
            "Manual ordering is plain index: emptying sheds nothing"
        );
    }

    fn opponent_with(id: &str, blitz_count: usize) -> PlayerView {
        PlayerView {
            player_id: id.to_string(),
            name: id.to_string(),
            seat: 1,
            deck_design: DeckDesign::Carriage,
            post_piles: vec![vec![]; 3],
            blitz_count,
            blitz_top: None,
            wood_count: 0,
            wood_top: None,
            hand_count: 0,
        }
    }

    /// Farm scene: my Blitz top (blue 2), Wood top (red 1) and single-card
    /// Post top (yellow 3) are all Dutch-playable; I have 3 Blitz cards and
    /// both opponents are strictly above me.
    fn farm_view(post_refill: PostRefill) -> PublicGameView {
        let mut view = base_view();
        view.post_refill = post_refill;
        view.dutch_piles.blue = vec![dutch_pile(Some(1))];
        view.dutch_piles.yellow = vec![dutch_pile(Some(2))];
        view.players = vec![
            player_with(
                Some(card("p1:blue:2", CardColor::Blue, 2)),
                3,
                Some(card("p1:red:1", CardColor::Red, 1)),
                4,
                0,
                vec![vec![card("p1:yellow:3", CardColor::Yellow, 3)]],
            ),
            opponent_with("p2", 5),
            opponent_with("p3", 7),
        ];
        view
    }

    #[test]
    fn pointy_is_mid_above_threshold() {
        let mut view = farm_view(PostRefill::Manual);
        view.players[0].blitz_count = 6;
        let obs = obs_for(view);
        assert_eq!(pointy::choose(&obs, 5), mid::choose(&obs));
        assert!(matches!(
            pointy::choose(&obs, 5),
            Some(GameAction::PlayToDutch {
                source: ActionSource::Blitz,
                ..
            })
        ));
    }

    #[test]
    fn pointy_endgame_active_at_threshold() {
        let view = farm_view(PostRefill::Manual);
        assert!(pointy::is_endgame(&view, "p1", 3), "blitz_count == N farms");
        assert!(
            !pointy::is_endgame(&view, "p1", 2),
            "blitz_count == N + 1 does not"
        );
        let obs = obs_for(view);
        assert!(matches!(
            pointy::choose(&obs, 3),
            Some(GameAction::PlayToDutch {
                source: ActionSource::Wood,
                ..
            })
        ));
    }

    #[test]
    fn pointy_tie_or_lower_opponent_reverts_to_mid() {
        for opponent_count in [3usize, 2] {
            let mut view = farm_view(PostRefill::Manual);
            view.players[1].blitz_count = opponent_count;
            assert!(!pointy::is_endgame(&view, "p1", 5));
            let obs = obs_for(view);
            assert_eq!(
                pointy::choose(&obs, 5),
                mid::choose(&obs),
                "opponent at {opponent_count} turns pointy mode off"
            );
        }
        // The tied opponent need not be the first one checked: with the
        // first opponent strictly above, a later tie still fails `all`.
        let mut view = farm_view(PostRefill::Manual);
        view.players[2].blitz_count = 3;
        assert!(!pointy::is_endgame(&view, "p1", 5));
        let obs = obs_for(view);
        assert_eq!(pointy::choose(&obs, 5), mid::choose(&obs));
    }

    #[test]
    fn pointy_single_player_falls_back_to_mid() {
        let mut view = farm_view(PostRefill::Manual);
        view.players.truncate(1);
        assert!(!pointy::is_endgame(&view, "p1", 5));
        let obs = obs_for(view);
        assert_eq!(pointy::choose(&obs, 5), mid::choose(&obs));
    }

    #[test]
    fn pointy_farms_wood_before_blitz_and_single_post() {
        let obs = obs_for(farm_view(PostRefill::Manual));
        assert_eq!(
            pointy::choose(&obs, 5),
            Some(GameAction::PlayToDutch {
                source: ActionSource::Wood,
                card_id: "p1:red:1".to_string(),
                target_color: CardColor::Red,
            })
        );
    }

    #[test]
    fn pointy_manual_single_card_post_farms_before_blitz() {
        let mut view = farm_view(PostRefill::Manual);
        view.players[0].wood_top = None;
        view.players[0].wood_count = 0;
        let obs = obs_for(view);
        assert_eq!(
            pointy::choose(&obs, 5),
            Some(GameAction::PlayToDutch {
                source: ActionSource::Post { index: 0 },
                card_id: "p1:yellow:3".to_string(),
                target_color: CardColor::Yellow,
            })
        );
    }

    #[test]
    fn pointy_automatic_post_farm_excludes_single_card() {
        let mut view = base_view(); // Automatic (pinned by base_view)
        view.dutch_piles.blue = vec![dutch_pile(Some(1))];
        view.dutch_piles.green = vec![dutch_pile(Some(1))];
        view.dutch_piles.yellow = vec![dutch_pile(Some(2))];
        view.players = vec![
            player_with(
                Some(card("p1:green:2", CardColor::Green, 2)),
                3,
                None,
                0,
                0,
                vec![
                    vec![card("p1:yellow:3", CardColor::Yellow, 3)],
                    vec![
                        card("p1:green:4", CardColor::Green, 4),
                        card("p1:blue:2", CardColor::Blue, 2),
                    ],
                ],
            ),
            opponent_with("p2", 5),
        ];
        let obs = obs_for(view);
        assert!(
            pointy::is_endgame(&obs.view, "p1", 5),
            "scene is in the endgame under Automatic too"
        );
        assert_eq!(
            pointy::choose(&obs, 5),
            Some(GameAction::PlayToDutch {
                source: ActionSource::Post { index: 1 },
                card_id: "p1:blue:2".to_string(),
                target_color: CardColor::Blue,
            }),
            "Automatic farm skips the single-card Post (refill would shed) for the length>1 Post"
        );
    }

    #[test]
    fn pointy_hunts_before_shedding() {
        let build = |hand_count: usize| {
            let mut view = base_view();
            view.post_refill = PostRefill::Manual;
            view.dutch_piles.blue = vec![dutch_pile(Some(1))];
            view.players = vec![
                player_with(
                    Some(card("p1:blue:2", CardColor::Blue, 2)),
                    3,
                    Some(card("p1:red:9", CardColor::Red, 9)),
                    5,
                    hand_count,
                    vec![vec![], vec![card("p1:yellow:9", CardColor::Yellow, 9)]],
                ),
                opponent_with("p2", 5),
            ];
            obs_for(view)
        };
        assert_eq!(
            pointy::choose(&build(3), 5),
            Some(GameAction::DealWood),
            "hunt deals before any Blitz-shedding fill/offload/play"
        );
        assert_eq!(
            pointy::choose(&build(0), 5),
            Some(GameAction::RecycleHand),
            "hunt recycles before shedding when the hand is empty"
        );
    }

    #[test]
    fn pointy_falls_back_to_mid_when_hunt_exhausted() {
        // Manual: no farmable card, no hunt available -> mid plays Blitz.
        let mut view = farm_view(PostRefill::Manual);
        view.players[0].wood_top = None;
        view.players[0].wood_count = 0;
        view.players[0].post_piles = vec![vec![card("p1:yellow:9", CardColor::Yellow, 9)]];
        let obs = obs_for(view.clone());
        assert_eq!(pointy::choose(&obs, 5), mid::choose(&obs));
        assert!(matches!(
            pointy::choose(&obs, 5),
            Some(GameAction::PlayToDutch {
                source: ActionSource::Blitz,
                ..
            })
        ));

        // Automatic: the lone single-card Post play is reached only via
        // the mid fallback (the farm step excludes it).
        let mut view = base_view();
        view.dutch_piles.blue = vec![dutch_pile(Some(1))];
        view.dutch_piles.yellow = vec![dutch_pile(Some(2))];
        view.players = vec![
            player_with(
                Some(card("p1:blue:9", CardColor::Blue, 9)),
                3,
                None,
                0,
                0,
                vec![vec![card("p1:yellow:3", CardColor::Yellow, 3)]],
            ),
            opponent_with("p2", 5),
        ];
        let obs = obs_for(view);
        assert_eq!(
            pointy::choose(&obs, 5),
            Some(GameAction::PlayToDutch {
                source: ActionSource::Post { index: 0 },
                card_id: "p1:yellow:3".to_string(),
                target_color: CardColor::Yellow,
            })
        );
    }

    #[test]
    fn pointy_threshold_parameter_moves_gate() {
        let mut view = farm_view(PostRefill::Manual);
        view.players[0].blitz_count = 2;
        let obs = obs_for(view);
        assert_eq!(
            pointy::choose(&obs, 1),
            mid::choose(&obs),
            "blitz_count 2 is above N = 1: plain mid"
        );
        // blitz_count 2 is within N = 5: farm the Wood top.
        assert!(matches!(
            pointy::choose(&obs, 5),
            Some(GameAction::PlayToDutch {
                source: ActionSource::Wood,
                ..
            })
        ));
    }

    #[test]
    fn pointy_farm_action_invariant_to_buried_cards() {
        let build = |buried0: PublicCard, buried1: PublicCard| {
            let mut view = base_view();
            view.post_refill = PostRefill::Manual;
            view.dutch_piles.blue = vec![dutch_pile(Some(1))];
            view.dutch_piles.yellow = vec![dutch_pile(Some(2))];
            let top0 = card("p1:blue:2", CardColor::Blue, 2);
            let top1 = card("p1:yellow:3", CardColor::Yellow, 3);
            view.players = vec![
                player_with(
                    None,
                    3,
                    None,
                    0,
                    0,
                    vec![vec![buried0, top0], vec![buried1, top1]],
                ),
                opponent_with("p2", 5),
            ];
            obs_for(view)
        };
        let top0 = card("p1:blue:2", CardColor::Blue, 2);
        let top1 = card("p1:yellow:3", CardColor::Yellow, 3);
        // One buried card is Dutch-playable in each view, flipped between
        // views; farming by index must not notice.
        let a = build(
            buried_for(&top0, CardColor::Green),
            buried_for(&top1, CardColor::Yellow),
        );
        let b = build(
            buried_for(&top0, CardColor::Yellow),
            buried_for(&top1, CardColor::Green),
        );
        assert_eq!(pointy::choose(&a, 5), pointy::choose(&b, 5));
        assert_eq!(
            pointy::choose(&a, 5),
            Some(GameAction::PlayToDutch {
                source: ActionSource::Post { index: 0 },
                card_id: "p1:blue:2".to_string(),
                target_color: CardColor::Blue,
            })
        );
    }

    #[test]
    fn pointy_policy_validates_threshold_and_delegates() {
        assert_eq!(
            PointyPolicy::try_new(0),
            Err(PointyThresholdError::Invalid { value: 0 })
        );
        assert_eq!(
            PointyPolicy::try_new(10),
            Err(PointyThresholdError::Invalid { value: 10 })
        );
        assert_eq!(PointyPolicy::try_new(1).expect("1 is valid").threshold(), 1);
        assert_eq!(PointyPolicy::try_new(9).expect("9 is valid").threshold(), 9);
        assert_eq!(
            PointyPolicy::default().threshold(),
            pointy::DEFAULT_THRESHOLD
        );
        assert_eq!(pointy::DEFAULT_THRESHOLD, 5);

        let obs = obs_for(farm_view(PostRefill::Manual));
        let mut policy = PointyPolicy::try_new(5).expect("5 is valid");
        assert_eq!(
            policy.choose(&obs),
            pointy::choose(&obs, 5),
            "PointyPolicy delegates to pointy::choose"
        );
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
