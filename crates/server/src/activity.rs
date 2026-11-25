//! Shared human-readable descriptions of gameplay actions.

use dutch_blitz_protocol::{
    ActionSource, CardColor, GameAction, PlayerView, PublicCard, PublicGameView,
};
use serde_json::{json, Value};

/// How the shared formatter identifies the acting player.
#[derive(Debug, Clone, Copy)]
enum PlayerRef<'a> {
    /// Display name, for replay data that only carries a name.
    Name(&'a str),
    /// Stable player id, for live callers and duplicate display names.
    Id(&'a str),
}

impl<'a> PlayerRef<'a> {
    fn find(self, view: &PublicGameView) -> Option<&PlayerView> {
        view.players.iter().find(|player| match self {
            Self::Name(name) => player.name == name,
            Self::Id(id) => player.player_id == id,
        })
    }
}

/// Builds the activity summary and details for an accepted action.
pub fn describe_action(
    action: &GameAction,
    before: &PublicGameView,
    after: &PublicGameView,
    player_name: &str,
) -> (String, Value) {
    describe(
        action,
        before,
        after,
        PlayerRef::Name(player_name),
        player_name,
        false,
    )
}

/// Same as [`describe_action`], identifying the player by stable id.
pub(crate) fn describe_action_by_player_id(
    action: &GameAction,
    before: &PublicGameView,
    after: &PublicGameView,
    player_id: &str,
) -> (String, Value) {
    let player_name = name_for_id(before, player_id);
    describe(
        action,
        before,
        after,
        PlayerRef::Id(player_id),
        player_name,
        false,
    )
}

/// Builds the summary and details for an action the game refused to apply.
///
/// The returned details match the accepted shape so replay can add its own
/// candidate list without changing any field names.
pub fn describe_rejected_action(
    action: &GameAction,
    before: &PublicGameView,
    after: &PublicGameView,
    player_name: &str,
) -> (String, Value) {
    describe(
        action,
        before,
        after,
        PlayerRef::Name(player_name),
        player_name,
        true,
    )
}

/// Same as [`describe_rejected_action`], identifying the player by stable id.
pub(crate) fn describe_rejected_action_by_player_id(
    action: &GameAction,
    before: &PublicGameView,
    after: &PublicGameView,
    player_id: &str,
) -> (String, Value) {
    let player_name = name_for_id(before, player_id);
    describe(
        action,
        before,
        after,
        PlayerRef::Id(player_id),
        player_name,
        true,
    )
}

fn describe(
    action: &GameAction,
    before: &PublicGameView,
    after: &PublicGameView,
    player: PlayerRef<'_>,
    player_name: &str,
    rejected: bool,
) -> (String, Value) {
    let suffix = if rejected { " (rejected)" } else { "" };
    match action {
        GameAction::PlayToDutch {
            source,
            card_id,
            target_color,
        } => {
            let card = source_card(before, player, source, card_id);
            let (summary, mut details) = match card {
                Some(card) => {
                    let color = color_name(card.color);
                    (
                        format!(
                            "{player_name} {} {color} {} to a {color} Dutch Pile{suffix}",
                            verb(rejected, "played", "attempted to play"),
                            card.number
                        ),
                        json!({
                            "action": "play_to_dutch",
                            "source": source_name(source),
                            "card": card,
                            "dutch_top": card.number,
                        }),
                    )
                }
                None => (
                    format!(
                        "{player_name} {} a card to a {} Dutch Pile{suffix}",
                        verb(rejected, "played", "attempted to play"),
                        color_name(*target_color)
                    ),
                    json!({
                        "action": "play_to_dutch",
                        "source": source_name(source),
                        "card": Value::Null,
                        "card_id": card_id,
                        "dutch_top": Value::Null,
                    }),
                ),
            };
            if matches!(source, ActionSource::Post { .. }) {
                details["refilled"] = json!(post_source_refilled(before, after, player, source));
            }
            (summary, details)
        }
        GameAction::MoveToPost {
            source,
            card_id,
            target_post,
        } => {
            let card = source_card(before, player, source, card_id);
            let (summary, mut details) = match card {
                Some(card) => {
                    let color = color_name(card.color);
                    (
                        format!(
                            "{player_name} {} {color} {} to Post Pile {target_post}{suffix}",
                            verb(rejected, "moved", "attempted to move"),
                            card.number
                        ),
                        json!({
                            "action": "move_to_post",
                            "source": source_name(source),
                            "card": card,
                            "target_post": target_post,
                        }),
                    )
                }
                None => (
                    format!(
                        "{player_name} {} a card to Post Pile {target_post}{suffix}",
                        verb(rejected, "moved", "attempted to move")
                    ),
                    json!({
                        "action": "move_to_post",
                        "source": source_name(source),
                        "card": Value::Null,
                        "card_id": card_id,
                        "target_post": target_post,
                    }),
                ),
            };
            if matches!(source, ActionSource::Post { .. }) {
                details["refilled"] = json!(post_source_refilled(before, after, player, source));
            }
            (summary, details)
        }
        GameAction::DealWood => {
            let count = deal_count(before, after, player, rejected);
            (
                format!(
                    "{player_name} {} {count} cards to Wood{suffix}",
                    verb(rejected, "dealt", "attempted to deal")
                ),
                json!({"action": "deal_wood", "source": "hand", "count": count}),
            )
        }
        GameAction::RecycleHand => {
            let count = player.find(before).map_or(0, |player| player.wood_count);
            (
                format!(
                    "{player_name} {} their Wood Pile{suffix}",
                    verb(rejected, "recycled", "attempted to recycle")
                ),
                json!({"action": "recycle_hand", "source": "wood", "count": count}),
            )
        }
    }
}

fn verb<'a>(rejected: bool, accepted: &'a str, attempted: &'a str) -> &'a str {
    if rejected {
        attempted
    } else {
        accepted
    }
}

/// Returns the acting player's display name from the before view.
fn name_for_id<'a>(view: &'a PublicGameView, player_id: &str) -> &'a str {
    view.players
        .iter()
        .find(|player| player.player_id == player_id)
        .map_or("", |player| player.name.as_str())
}

/// Whether a Post source emptied and pulled a replacement from the Blitz top.
fn post_source_refilled(
    before: &PublicGameView,
    after: &PublicGameView,
    player: PlayerRef<'_>,
    source: &ActionSource,
) -> bool {
    if !matches!(source, ActionSource::Post { .. }) {
        return false;
    }
    match (player.find(before), player.find(after)) {
        (Some(before_player), Some(after_player)) => {
            before_player
                .blitz_count
                .saturating_sub(after_player.blitz_count)
                > 0
        }
        _ => false,
    }
}

/// Number of cards dealt, from the hand delta or (failing that) the Wood delta.
///
/// Rejected transitions leave both views unchanged, so the count comes from
/// what the hand could have supplied instead.
fn deal_count(
    before: &PublicGameView,
    after: &PublicGameView,
    player: PlayerRef<'_>,
    rejected: bool,
) -> usize {
    let (Some(before_player), Some(after_player)) = (player.find(before), player.find(after))
    else {
        return 0;
    };
    if rejected {
        return before_player.hand_count.min(3);
    }
    let hand_delta = before_player
        .hand_count
        .saturating_sub(after_player.hand_count);
    if hand_delta > 0 {
        hand_delta
    } else {
        after_player
            .wood_count
            .saturating_sub(before_player.wood_count)
    }
}

/// Finds the public card an action names in its source pile.
fn source_card<'a>(
    before: &'a PublicGameView,
    player: PlayerRef<'_>,
    source: &ActionSource,
    card_id: &str,
) -> Option<&'a PublicCard> {
    player
        .find(before)
        .and_then(|player| match source {
            ActionSource::Blitz => player.blitz_top.as_ref(),
            ActionSource::Post { index } => player.post_piles.get(usize::from(*index))?.last(),
            ActionSource::Wood => player.wood_top.as_ref(),
        })
        .filter(|card| card.id == card_id)
}

fn source_name(source: &ActionSource) -> &'static str {
    match source {
        ActionSource::Blitz => "blitz",
        ActionSource::Post { .. } => "post",
        ActionSource::Wood => "wood",
    }
}

fn color_name(color: CardColor) -> &'static str {
    match color {
        CardColor::Blue => "Blue",
        CardColor::Red => "Red",
        CardColor::Yellow => "Yellow",
        CardColor::Green => "Green",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dutch_blitz_protocol::{
        ActionSource, CardColor, DeckDesign, GameAction, PlayerView, PublicCard,
    };
    use serde_json::json;

    fn card(id: &str, color: CardColor, number: u8) -> PublicCard {
        PublicCard {
            id: id.to_owned(),
            owner: "p1".to_owned(),
            color,
            number,
        }
    }

    fn player(name: &str) -> PlayerView {
        PlayerView {
            player_id: "p1".to_owned(),
            name: name.to_owned(),
            seat: 0,
            deck_design: DeckDesign::Pump,
            post_piles: Vec::new(),
            blitz_count: 0,
            blitz_top: None,
            wood_count: 0,
            wood_top: None,
            hand_count: 0,
        }
    }

    fn view(player: PlayerView) -> PublicGameView {
        let mut view = PublicGameView::waiting("game", 75);
        view.state_version = 1;
        view.players = vec![player];
        view
    }

    #[test]
    fn post_source_details_derive_refill_from_the_blitz_delta() {
        let mut before_alice = player("Alice");
        before_alice.post_piles = vec![vec![card("p1:blue:5", CardColor::Blue, 5)]];
        before_alice.blitz_count = 2;
        let before = view(before_alice);
        let mut after_alice = before.players[0].clone();
        after_alice.blitz_count = 1;
        let after = view(after_alice);
        let action = GameAction::PlayToDutch {
            source: ActionSource::Post { index: 0 },
            card_id: "p1:blue:5".to_owned(),
            target_color: CardColor::Blue,
        };

        let (_, details) = describe_action(&action, &before, &after, "Alice");

        assert_eq!(details["refilled"], json!(true));
    }

    #[test]
    fn non_post_sources_omit_refill_even_when_blitz_shrinks() {
        let mut before_alice = player("Alice");
        before_alice.blitz_top = Some(card("p1:blue:5", CardColor::Blue, 5));
        before_alice.blitz_count = 1;
        let before = view(before_alice);
        let mut after_alice = before.players[0].clone();
        after_alice.blitz_count = 0;
        after_alice.blitz_top = None;
        let after = view(after_alice);
        let action = GameAction::PlayToDutch {
            source: ActionSource::Blitz,
            card_id: "p1:blue:5".to_owned(),
            target_color: CardColor::Blue,
        };

        let (_, details) = describe_action(&action, &before, &after, "Alice");

        assert!(details.get("refilled").is_none());
    }

    #[test]
    fn id_based_entry_point_uses_the_acting_players_id() {
        let mut first = player("Alice");
        first.player_id = "first".to_owned();
        first.blitz_top = Some(card("first:red:7", CardColor::Red, 7));
        let mut second = player("Alice");
        second.player_id = "second".to_owned();
        second.blitz_top = Some(card("second:blue:5", CardColor::Blue, 5));
        let mut before = view(second);
        before.players.insert(0, first);
        let after = view(before.players[1].clone());
        let action = GameAction::PlayToDutch {
            source: ActionSource::Blitz,
            card_id: "second:blue:5".to_owned(),
            target_color: CardColor::Blue,
        };

        let (summary, details) = describe_action_by_player_id(&action, &before, &after, "second");

        assert_eq!(summary, "Alice played Blue 5 to a Blue Dutch Pile");
        assert_eq!(
            details["card"],
            json!({"id": "second:blue:5", "owner": "p1", "color": "blue", "number": 5})
        );
    }

    #[test]
    fn rejected_id_entry_point_uses_the_acting_players_details_with_duplicate_names() {
        let mut first = player("Twin");
        first.player_id = "first".to_owned();
        first.blitz_top = Some(card("first:red:4", CardColor::Red, 4));
        first.hand_count = 5;
        let mut second = player("Twin");
        second.player_id = "second".to_owned();
        second.blitz_top = Some(card("second:blue:5", CardColor::Blue, 5));
        second.hand_count = 1;
        let mut before = view(second);
        before.players.insert(0, first);
        let after = view(before.players[1].clone());
        let action = GameAction::PlayToDutch {
            source: ActionSource::Blitz,
            card_id: "second:blue:5".to_owned(),
            target_color: CardColor::Blue,
        };

        let (summary, details) =
            describe_rejected_action_by_player_id(&action, &before, &after, "second");

        assert_eq!(
            summary,
            "Twin attempted to play Blue 5 to a Blue Dutch Pile (rejected)"
        );
        assert_eq!(
            details["card"],
            json!({"id": "second:blue:5", "owner": "p1", "color": "blue", "number": 5})
        );
    }

    #[test]
    fn rejected_id_entry_point_uses_the_acting_players_count_with_duplicate_names() {
        let mut first = player("Twin");
        first.player_id = "first".to_owned();
        first.hand_count = 5;
        let mut second = player("Twin");
        second.player_id = "second".to_owned();
        second.hand_count = 1;
        let mut before = view(second);
        before.players.insert(0, first);

        let (_, details) = describe_rejected_action_by_player_id(
            &GameAction::DealWood,
            &before,
            &before,
            "second",
        );

        assert_eq!(
            details,
            json!({"action": "deal_wood", "source": "hand", "count": 1})
        );
    }

    #[test]
    fn rejected_deal_wood_uses_before_hand_count_when_views_match() {
        let mut alice = player("Alice");
        alice.hand_count = 5;
        let before = view(alice);
        let after = view(before.players[0].clone());

        let (summary, details) =
            describe_rejected_action(&GameAction::DealWood, &before, &after, "Alice");

        assert_eq!(
            summary,
            "Alice attempted to deal 3 cards to Wood (rejected)"
        );
        assert_eq!(
            details,
            json!({"action": "deal_wood", "source": "hand", "count": 3})
        );
    }

    #[test]
    fn move_to_post_missing_card_falls_back_to_target_pile() {
        let mut alice = player("Alice");
        alice.blitz_top = Some(card("p1:red:4", CardColor::Red, 4));
        let before = view(alice);
        let after = view(before.players[0].clone());
        let action = GameAction::MoveToPost {
            source: ActionSource::Blitz,
            card_id: "p1:red:9".to_owned(),
            target_post: 2,
        };

        let (summary, details) = describe_action(&action, &before, &after, "Alice");

        assert_eq!(summary, "Alice moved a card to Post Pile 2");
        assert_eq!(
            details,
            json!({
                "action": "move_to_post",
                "source": "blitz",
                "card": Value::Null,
                "card_id": "p1:red:9",
                "target_post": 2,
            })
        );
    }

    #[test]
    fn rejected_details_are_exact_for_non_play_variants() {
        let mut alice = player("Alice");
        alice.blitz_top = Some(card("p1:blue:5", CardColor::Blue, 5));
        alice.hand_count = 4;
        alice.wood_count = 2;
        let before = view(alice);
        let after = view(before.players[0].clone());

        let (_, move_details) = describe_rejected_action(
            &GameAction::MoveToPost {
                source: ActionSource::Blitz,
                card_id: "p1:blue:5".to_owned(),
                target_post: 1,
            },
            &before,
            &after,
            "Alice",
        );
        assert_eq!(
            move_details,
            json!({
                "action": "move_to_post",
                "source": "blitz",
                "card": {"id": "p1:blue:5", "owner": "p1", "color": "blue", "number": 5},
                "target_post": 1,
            })
        );

        let (_, deal_details) =
            describe_rejected_action(&GameAction::DealWood, &before, &after, "Alice");
        assert_eq!(
            deal_details,
            json!({"action": "deal_wood", "source": "hand", "count": 3})
        );

        let (_, recycle_details) =
            describe_rejected_action(&GameAction::RecycleHand, &before, &after, "Alice");
        assert_eq!(
            recycle_details,
            json!({"action": "recycle_hand", "source": "wood", "count": 2})
        );
    }

    #[test]
    fn rejected_summaries_use_attempted_wording_for_every_action() {
        let mut before_player = player("Alice");
        before_player.blitz_top = Some(card("p1:blue:5", CardColor::Blue, 5));
        before_player.hand_count = 5;
        before_player.wood_count = 2;
        let before = view(before_player);
        let mut after_player = before.players[0].clone();
        after_player.hand_count = 2;
        after_player.wood_count = 5;
        let after = view(after_player);

        let cases = [
            (
                GameAction::PlayToDutch {
                    source: ActionSource::Blitz,
                    card_id: "p1:blue:5".to_owned(),
                    target_color: CardColor::Blue,
                },
                "Alice attempted to play Blue 5 to a Blue Dutch Pile (rejected)",
            ),
            (
                GameAction::MoveToPost {
                    source: ActionSource::Blitz,
                    card_id: "p1:blue:5".to_owned(),
                    target_post: 1,
                },
                "Alice attempted to move Blue 5 to Post Pile 1 (rejected)",
            ),
            (
                GameAction::DealWood,
                "Alice attempted to deal 3 cards to Wood (rejected)",
            ),
            (
                GameAction::RecycleHand,
                "Alice attempted to recycle their Wood Pile (rejected)",
            ),
        ];

        for (action, expected) in cases {
            let (summary, _) = describe_rejected_action(&action, &before, &after, "Alice");
            assert_eq!(summary, expected);
        }
    }

    #[test]
    fn rejected_action_summary_marks_the_attempt() {
        let mut alice = player("Alice");
        alice.blitz_top = Some(card("p1:blue:5", CardColor::Blue, 5));
        let before = view(alice);
        let after = view(before.players[0].clone());
        let action = GameAction::PlayToDutch {
            source: ActionSource::Blitz,
            card_id: "p1:blue:5".to_owned(),
            target_color: CardColor::Blue,
        };

        let (summary, details) = describe_rejected_action(&action, &before, &after, "Alice");

        assert_eq!(
            summary,
            "Alice attempted to play Blue 5 to a Blue Dutch Pile (rejected)"
        );
        assert_eq!(
            details,
            json!({
                "action": "play_to_dutch",
                "source": "blitz",
                "card": {"id": "p1:blue:5", "owner": "p1", "color": "blue", "number": 5},
                "dutch_top": 5,
            })
        );
    }

    #[test]
    fn missing_card_falls_back_to_target_color_and_card_id() {
        let mut alice = player("Alice");
        alice.blitz_top = Some(card("p1:blue:5", CardColor::Blue, 5));
        let before = view(alice);
        let after = view(before.players[0].clone());
        let action = GameAction::PlayToDutch {
            source: ActionSource::Blitz,
            card_id: "p1:blue:9".to_owned(),
            target_color: CardColor::Red,
        };

        let (summary, details) = describe_action(&action, &before, &after, "Alice");

        assert_eq!(summary, "Alice played a card to a Red Dutch Pile");
        assert_eq!(
            details,
            json!({
                "action": "play_to_dutch",
                "source": "blitz",
                "card": Value::Null,
                "card_id": "p1:blue:9",
                "dutch_top": Value::Null,
            })
        );
    }

    #[test]
    fn play_to_dutch_from_wood_uses_public_wood_top() {
        let mut alice = player("Alice");
        alice.wood_count = 1;
        alice.wood_top = Some(card("p1:green:1", CardColor::Green, 1));
        let before = view(alice);
        let after = view(before.players[0].clone());
        let action = GameAction::PlayToDutch {
            source: ActionSource::Wood,
            card_id: "p1:green:1".to_owned(),
            target_color: CardColor::Green,
        };

        let (summary, details) = describe_action(&action, &before, &after, "Alice");

        assert_eq!(summary, "Alice played Green 1 to a Green Dutch Pile");
        assert_eq!(
            details,
            json!({
                "action": "play_to_dutch",
                "source": "wood",
                "card": {"id": "p1:green:1", "owner": "p1", "color": "green", "number": 1},
                "dutch_top": 1,
            })
        );
    }

    #[test]
    fn play_to_dutch_from_post_uses_indexed_pile_top() {
        let mut alice = player("Alice");
        alice.post_piles = vec![
            vec![card("p1:red:3", CardColor::Red, 3)],
            vec![card("p1:yellow:2", CardColor::Yellow, 2)],
        ];
        let before = view(alice);
        let after = view(before.players[0].clone());
        let action = GameAction::PlayToDutch {
            source: ActionSource::Post { index: 1 },
            card_id: "p1:yellow:2".to_owned(),
            target_color: CardColor::Yellow,
        };

        let (summary, details) = describe_action(&action, &before, &after, "Alice");

        assert_eq!(summary, "Alice played Yellow 2 to a Yellow Dutch Pile");
        assert_eq!(
            details,
            json!({
                "action": "play_to_dutch",
                "source": "post",
                "card": {"id": "p1:yellow:2", "owner": "p1", "color": "yellow", "number": 2},
                "dutch_top": 2,
                "refilled": false,
            })
        );
    }

    #[test]
    fn deal_wood_falls_back_to_wood_count_delta() {
        let mut before_player = player("Alice");
        before_player.hand_count = 0;
        before_player.wood_count = 1;
        let before = view(before_player);
        let mut after_player = before.players[0].clone();
        after_player.wood_count = 4;
        let after = view(after_player);

        let (summary, details) = describe_action(&GameAction::DealWood, &before, &after, "Alice");

        assert_eq!(summary, "Alice dealt 3 cards to Wood");
        assert_eq!(
            details,
            json!({"action": "deal_wood", "source": "hand", "count": 3})
        );
    }

    #[test]
    fn recycle_hand_counts_the_before_wood_pile() {
        let mut before_player = player("Alice");
        before_player.wood_count = 4;
        let before = view(before_player);
        let mut after_player = before.players[0].clone();
        after_player.wood_count = 0;
        after_player.hand_count = 4;
        let after = view(after_player);

        let (summary, details) =
            describe_action(&GameAction::RecycleHand, &before, &after, "Alice");

        assert_eq!(summary, "Alice recycled their Wood Pile");
        assert_eq!(
            details,
            json!({"action": "recycle_hand", "source": "wood", "count": 4})
        );
    }

    #[test]
    fn deal_wood_uses_hand_count_delta() {
        let mut before_player = player("Alice");
        before_player.hand_count = 5;
        before_player.wood_count = 2;
        let before = view(before_player);
        let mut after_player = before.players[0].clone();
        after_player.hand_count = 2;
        after_player.wood_count = 5;
        let after = view(after_player);

        let (summary, details) = describe_action(&GameAction::DealWood, &before, &after, "Alice");

        assert_eq!(summary, "Alice dealt 3 cards to Wood");
        assert_eq!(
            details,
            json!({"action": "deal_wood", "source": "hand", "count": 3})
        );
    }

    #[test]
    fn move_to_post_names_the_target_pile() {
        let mut alice = player("Alice");
        alice.blitz_top = Some(card("p1:red:4", CardColor::Red, 4));
        let before = view(alice);
        let after = view(before.players[0].clone());
        let action = GameAction::MoveToPost {
            source: ActionSource::Blitz,
            card_id: "p1:red:4".to_owned(),
            target_post: 2,
        };

        let (summary, details) = describe_action(&action, &before, &after, "Alice");

        assert_eq!(summary, "Alice moved Red 4 to Post Pile 2");
        assert_eq!(
            details,
            json!({
                "action": "move_to_post",
                "source": "blitz",
                "card": {"id": "p1:red:4", "owner": "p1", "color": "red", "number": 4},
                "target_post": 2,
            })
        );
    }

    #[test]
    fn play_to_dutch_from_blitz_uses_public_top_card() {
        let mut alice = player("Alice");
        alice.blitz_count = 1;
        alice.blitz_top = Some(card("p1:blue:5", CardColor::Blue, 5));
        let before = view(alice);
        let after = view(before.players[0].clone());
        let action = GameAction::PlayToDutch {
            source: ActionSource::Blitz,
            card_id: "p1:blue:5".to_owned(),
            target_color: CardColor::Blue,
        };

        let (summary, details) = describe_action(&action, &before, &after, "Alice");

        assert_eq!(summary, "Alice played Blue 5 to a Blue Dutch Pile");
        assert_eq!(
            details,
            json!({
                "action": "play_to_dutch",
                "source": "blitz",
                "card": {"id": "p1:blue:5", "owner": "p1", "color": "blue", "number": 5},
                "dutch_top": 5,
            })
        );
    }
}
