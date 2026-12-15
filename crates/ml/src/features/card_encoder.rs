//! Card identity and location encoding for feature schema v1.
//!
//! This module is independent of Burn. It maps each of the 160 physical cards
//! to a single location class (0 = unknown, 1..=20 = per-seat Blitz/Post/Wood
//! slots, 21 = central Dutch pile) and expands that compact representation into
//! a fixed 160 × 22 one-hot vector.
//!
//! Visibility: only Blitz, Post, and Wood *tops* and all central Dutch pile
//! cards are encoded here. Buried post-pile cards stay class 0 (unknown) because
//! the plan's visibility table exposes only three post tops per player; their
//! full contents remain in the snapshot for future policy work. Duplicate
//! locations among visible tops and Dutch cards are rejected by validation.

use std::collections::HashMap;

use crate::features::validation::GameViewRef;
use dutch_blitz_protocol::{CardColor, PublicGameView};

// ---------------------------------------------------------------------------
// Schema metadata (kept in sync with the rest of feature schema v1).
// ---------------------------------------------------------------------------

/// Number of physical cards across the four possible players.
pub const CARD_COUNT: usize = 160;

/// Number of location classes (unknown + 4 players × 5 slots + central Dutch).
pub const LOCATION_CLASSES: usize = 22;

/// Alias for [`CARD_COUNT`].
pub const NUM_CARDS: usize = CARD_COUNT;

/// Alias for [`LOCATION_CLASSES`].
pub const NUM_CLASSES: usize = LOCATION_CLASSES;

/// Alias for [`LOCATION_CLASSES`].
pub const NUM_LOCATIONS: usize = LOCATION_CLASSES;

/// Offset of the card-location group within a dense feature vector.
pub const GROUP_OFFSET: usize = 0;

/// Alias for [`GROUP_OFFSET`].
pub const CARD_LOCATION_OFFSET: usize = GROUP_OFFSET;

/// Alias for [`GROUP_OFFSET`].
pub const OFFSET: usize = GROUP_OFFSET;

/// Schema version string shared with the rest of the ML feature schema.
pub const SCHEMA_VERSION: &str = "ml-feature-schema-v1";

/// Alias for [`SCHEMA_VERSION`].
pub const VERSION: &str = SCHEMA_VERSION;

/// Dense dimension of the card-location group (`CARD_COUNT * LOCATION_CLASSES`).
pub const DENSE_DIM: usize = CARD_COUNT * LOCATION_CLASSES;

// ---------------------------------------------------------------------------
// Color / seat helpers.
// ---------------------------------------------------------------------------

/// Color order used by the card identity index: blue, red, yellow, green.
pub const fn color_index(color: CardColor) -> usize {
    match color {
        CardColor::Blue => 0,
        CardColor::Red => 1,
        CardColor::Yellow => 2,
        CardColor::Green => 3,
    }
}

/// Card identity index: `seat * 40 + color_index * 10 + (number - 1)`.
pub fn card_index(seat: u8, color: CardColor, number: u8) -> Option<usize> {
    if seat >= 4 {
        return None;
    }
    if !(1..=10).contains(&number) {
        return None;
    }
    Some(seat as usize * 40 + color_index(color) * 10 + (number as usize - 1))
}

/// Location class for a per-seat slot.
///
/// `slot` is 0..=4 mapping to Blitz, Post1, Post2, Post3, Wood.
pub const fn seat_slot_class(seat: u8, slot: u8) -> u8 {
    seat * 5 + 1 + slot
}

// Slot constants for documentation / callers.
pub const SLOT_BLITZ: u8 = 0;
pub const SLOT_POST1: u8 = 1;
pub const SLOT_POST2: u8 = 2;
pub const SLOT_POST3: u8 = 3;
pub const SLOT_WOOD: u8 = 4;

/// Central Dutch pile location class.
pub const CENTRAL_DUTCH_CLASS: u8 = 21;

// ---------------------------------------------------------------------------
// Feature type.
// ---------------------------------------------------------------------------

/// Compact card-location features: one class per physical card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CardLocationFeatures {
    /// Compact class array, length [`CARD_COUNT`].
    pub classes: [u8; CARD_COUNT],
}

impl CardLocationFeatures {
    /// Encode a public game view into card-location features.
    pub fn encode<T>(view: &T) -> Self
    where
        T: GameViewRef,
    {
        encode_card_locations(view)
    }

    /// Alias for [`Self::encode`].
    pub fn from_view<T>(view: &T) -> Self
    where
        T: GameViewRef,
    {
        encode_card_locations(view)
    }

    /// Alias for [`Self::encode`].
    pub fn from_game_view<T>(view: &T) -> Self
    where
        T: GameViewRef,
    {
        encode_card_locations(view)
    }

    /// Alias for [`Self::encode`].
    pub fn new<T>(view: &T) -> Self
    where
        T: GameViewRef,
    {
        encode_card_locations(view)
    }

    /// Expand the compact class array into a 160 × 22 one-hot vector.
    pub fn to_dense(&self) -> [f32; DENSE_DIM] {
        let mut out = [0.0f32; DENSE_DIM];
        for (card, &class) in self.classes.iter().enumerate() {
            let c = class as usize;
            if c < LOCATION_CLASSES {
                out[card * LOCATION_CLASSES + c] = 1.0;
            }
        }
        out
    }

    /// Returns the compact class array.
    pub fn classes(&self) -> [u8; CARD_COUNT] {
        self.classes
    }

    /// Returns the compact class array as a slice.
    pub fn as_slice(&self) -> &[u8] {
        &self.classes
    }
}

impl std::ops::Deref for CardLocationFeatures {
    type Target = [u8; CARD_COUNT];

    fn deref(&self) -> &Self::Target {
        &self.classes
    }
}

impl AsRef<[u8]> for CardLocationFeatures {
    fn as_ref(&self) -> &[u8] {
        &self.classes
    }
}

impl<T> From<&T> for CardLocationFeatures
where
    T: GameViewRef,
{
    fn from(view: &T) -> Self {
        encode_card_locations(view)
    }
}

impl Default for CardLocationFeatures {
    fn default() -> Self {
        Self {
            classes: [0u8; CARD_COUNT],
        }
    }
}

impl From<PublicGameView> for CardLocationFeatures {
    fn from(view: PublicGameView) -> Self {
        encode_card_locations(&view)
    }
}

impl From<crate::features::validation::GameSnapshot> for CardLocationFeatures {
    fn from(snapshot: crate::features::validation::GameSnapshot) -> Self {
        encode_card_locations(&snapshot)
    }
}

// ---------------------------------------------------------------------------
// Encoder.
// ---------------------------------------------------------------------------

/// Encode a public game view (or any [`GameViewRef`]) into card-location features.
pub fn encode_card_locations<T>(view: &T) -> CardLocationFeatures
where
    T: GameViewRef,
{
    let view = view.as_game_view();

    // Map player id -> seat.
    let mut seat_of: HashMap<&str, u8> = HashMap::new();
    for player in &view.players {
        seat_of.insert(player.player_id.as_str(), player.seat);
    }

    let mut features = CardLocationFeatures::default();

    // Per-player visible tops.
    for player in &view.players {
        let seat = player.seat;
        if seat >= 4 {
            continue;
        }

        // Blitz top.
        if let Some(card) = &player.blitz_top {
            if let Some(idx) = card_index(seat, card.color, card.number) {
                let class = seat_slot_class(seat, SLOT_BLITZ);
                debug_assert_eq!(features.classes[idx], 0, "duplicate card location");
                features.classes[idx] = class;
            }
        }

        // Post pile tops (first three piles only; schema has Post1..3).
        for (pile_idx, pile) in player.post_piles.iter().enumerate().take(3) {
            if let Some(card) = pile.last() {
                if let Some(idx) = card_index(seat, card.color, card.number) {
                    let class = seat_slot_class(seat, SLOT_POST1 + pile_idx as u8);
                    debug_assert_eq!(features.classes[idx], 0, "duplicate card location");
                    features.classes[idx] = class;
                }
            }
        }

        // Wood top.
        if let Some(card) = &player.wood_top {
            if let Some(idx) = card_index(seat, card.color, card.number) {
                let class = seat_slot_class(seat, SLOT_WOOD);
                debug_assert_eq!(features.classes[idx], 0, "duplicate card location");
                features.classes[idx] = class;
            }
        }
    }

    // Central Dutch piles: every card gets class 21.
    for color in [
        CardColor::Blue,
        CardColor::Red,
        CardColor::Yellow,
        CardColor::Green,
    ] {
        for pile in view.dutch_piles.piles_for(color) {
            for card in &pile.cards {
                let seat = match seat_of.get(card.owner.as_str()) {
                    Some(s) => *s,
                    None => continue,
                };
                if let Some(idx) = card_index(seat, card.color, card.number) {
                    features.classes[idx] = CENTRAL_DUTCH_CLASS;
                }
            }
        }
    }

    features
}

/// Alias for [`encode_card_locations`].
pub fn encode<T>(view: &T) -> CardLocationFeatures
where
    T: GameViewRef,
{
    encode_card_locations(view)
}

/// Alias for [`encode_card_locations`].
pub fn encode_card_location<T>(view: &T) -> CardLocationFeatures
where
    T: GameViewRef,
{
    encode_card_locations(view)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dutch_blitz_protocol::{DutchPilesView, PlayerView, PublicCard, PublicGameView};

    fn make_view() -> PublicGameView {
        let p0 = "p0".to_owned();
        let p1 = "p1".to_owned();
        let p2 = "p2".to_owned();
        let p3 = "p3".to_owned();

        // minimal post piles
        let mut post0 = vec![vec![]; 3];
        post0[0] = vec![PublicCard {
            id: format!("{p0}:blue:2"),
            owner: p0.clone(),
            color: CardColor::Blue,
            number: 2,
        }];
        let mut post1 = vec![vec![]; 3];
        post1[1] = vec![PublicCard {
            id: format!("{p1}:red:3"),
            owner: p1.clone(),
            color: CardColor::Red,
            number: 3,
        }];

        let mut dutch = DutchPilesView::empty();
        dutch.blue.push(dutch_blitz_protocol::DutchPileView {
            cards: vec![PublicCard {
                id: format!("{p0}:blue:1"),
                owner: p0.clone(),
                color: CardColor::Blue,
                number: 1,
            }],
            top: Some(1),
            complete: false,
        });

        PublicGameView {
            game_id: "g".to_owned(),
            phase: dutch_blitz_protocol::GamePhase::InProgress,
            round: 1,
            target_score: 75,
            post_refill: dutch_blitz_protocol::PostRefill::Manual,
            state_version: 1,
            started_at: None,
            scores: vec![],
            dutch_piles: dutch,
            players: vec![
                PlayerView {
                    player_id: p0.clone(),
                    name: "P0".to_owned(),
                    seat: 0,
                    deck_design: dutch_blitz_protocol::DeckDesign::Pump,
                    post_piles: post0,
                    blitz_count: 1,
                    blitz_top: Some(PublicCard {
                        id: format!("{p0}:yellow:4"),
                        owner: p0.clone(),
                        color: CardColor::Yellow,
                        number: 4,
                    }),
                    wood_count: 1,
                    wood_top: Some(PublicCard {
                        id: format!("{p0}:green:5"),
                        owner: p0.clone(),
                        color: CardColor::Green,
                        number: 5,
                    }),
                    hand_count: 0,
                },
                PlayerView {
                    player_id: p1.clone(),
                    name: "P1".to_owned(),
                    seat: 1,
                    deck_design: dutch_blitz_protocol::DeckDesign::Carriage,
                    post_piles: post1,
                    blitz_count: 0,
                    blitz_top: None,
                    wood_count: 0,
                    wood_top: None,
                    hand_count: 0,
                },
                PlayerView {
                    player_id: p2.clone(),
                    name: "P2".to_owned(),
                    seat: 2,
                    deck_design: dutch_blitz_protocol::DeckDesign::Pail,
                    post_piles: vec![vec![]; 3],
                    blitz_count: 0,
                    blitz_top: None,
                    wood_count: 0,
                    wood_top: None,
                    hand_count: 0,
                },
                PlayerView {
                    player_id: p3.clone(),
                    name: "P3".to_owned(),
                    seat: 3,
                    deck_design: dutch_blitz_protocol::DeckDesign::Plow,
                    post_piles: vec![vec![]; 3],
                    blitz_count: 0,
                    blitz_top: None,
                    wood_count: 0,
                    wood_top: None,
                    hand_count: 0,
                },
            ],
            blitzer: None,
            winners: vec![],
        }
    }

    #[test]
    fn hand_built_view_encodes() {
        let view = make_view();
        let f = encode_card_locations(&view);
        // p0 blitz yellow 4 -> seat0 slot0 class 1, index seat0*40 + 2*10 +3 = 0+20+3=23
        let idx = card_index(0, CardColor::Yellow, 4).unwrap();
        assert_eq!(f.classes[idx], 1);
        // p0 wood green 5 -> class 5, index 0*40+3*10+4=34
        let idxw = card_index(0, CardColor::Green, 5).unwrap();
        assert_eq!(f.classes[idxw], 5);
        // p0 post1 blue 2 -> class 2, index 0*40+0*10+1=1
        let idxp = card_index(0, CardColor::Blue, 2).unwrap();
        assert_eq!(f.classes[idxp], 2);
        // p1 post2 red 3 -> seat1 post2 class 8? seat1 base 6, post2 slot2 => 6+2=8? wait slot indices: post1=1,post2=2,post3=3; class=seat*5+1+pile_idx. pile_idx=1 (second) => 5+1+1? Let's compute: seat1*5+1+1 = 5+2=7? Actually seat1*5=5, +1=6 Blitz, +1 Post1=7, +2 Post2=8. Yes class 8.
        let idxp1 = card_index(1, CardColor::Red, 3).unwrap();
        assert_eq!(f.classes[idxp1], 8);
        // dutch blue 1 -> class 21
        let idxd = card_index(0, CardColor::Blue, 1).unwrap();
        assert_eq!(f.classes[idxd], 21);
    }

    #[test]
    fn hidden_cards_remain_zero() {
        let view = make_view();
        let f = encode_card_locations(&view);
        // a card not visible
        let idx = card_index(0, CardColor::Blue, 10).unwrap();
        // blue:10 not in dutch or tops -> 0 (unless duplicate)
        assert_eq!(f.classes[idx], 0);
    }

    #[test]
    fn dense_roundtrip_argmax() {
        let view = make_view();
        let f = encode_card_locations(&view);
        let dense = f.to_dense();
        for card in 0..CARD_COUNT {
            let class = f.classes[card] as usize;
            // argmax
            let mut best = 0usize;
            let mut bestv = dense[card * LOCATION_CLASSES];
            for c in 1..LOCATION_CLASSES {
                if dense[card * LOCATION_CLASSES + c] > bestv {
                    bestv = dense[card * LOCATION_CLASSES + c];
                    best = c;
                }
            }
            assert_eq!(best, class);
        }
    }

    #[test]
    fn stable_seat_mapping() {
        // players in reverse order still map by seat
        let mut view = make_view();
        view.players.reverse();
        let f1 = encode_card_locations(&view);
        let view2 = make_view();
        let f2 = encode_card_locations(&view2);
        assert_eq!(f1.classes, f2.classes);
    }

    #[test]
    fn one_dutch_pile_per_color_encodes() {
        let mut view = make_view();
        view.dutch_piles
            .red
            .push(dutch_blitz_protocol::DutchPileView {
                cards: vec![dutch_blitz_protocol::PublicCard {
                    id: "p1:red:1".to_owned(),
                    owner: "p1".to_owned(),
                    color: dutch_blitz_protocol::CardColor::Red,
                    number: 1,
                }],
                top: Some(1),
                complete: false,
            });
        view.dutch_piles
            .yellow
            .push(dutch_blitz_protocol::DutchPileView {
                cards: vec![dutch_blitz_protocol::PublicCard {
                    id: "p2:yellow:1".to_owned(),
                    owner: "p2".to_owned(),
                    color: dutch_blitz_protocol::CardColor::Yellow,
                    number: 1,
                }],
                top: Some(1),
                complete: false,
            });
        view.dutch_piles
            .green
            .push(dutch_blitz_protocol::DutchPileView {
                cards: vec![dutch_blitz_protocol::PublicCard {
                    id: "p3:green:1".to_owned(),
                    owner: "p3".to_owned(),
                    color: dutch_blitz_protocol::CardColor::Green,
                    number: 1,
                }],
                top: Some(1),
                complete: false,
            });
        let f = encode_card_locations(&view);
        for (seat, color) in [
            (0u8, dutch_blitz_protocol::CardColor::Blue),
            (1u8, dutch_blitz_protocol::CardColor::Red),
            (2u8, dutch_blitz_protocol::CardColor::Yellow),
            (3u8, dutch_blitz_protocol::CardColor::Green),
        ] {
            let idx = card_index(seat, color, 1).unwrap();
            assert_eq!(f.classes[idx], 21, "color {:?} seat {}", color, seat);
        }
    }

    #[test]
    fn no_duplicate_locations() {
        let view = make_view();
        let f = encode_card_locations(&view);
        // non-central classes (1..=20) should appear at most once
        let mut seen = std::collections::HashSet::new();
        for &c in f.classes.iter() {
            if c != 0 && c != 21 {
                assert!(seen.insert(c), "duplicate location class {c}");
            }
        }
    }
}
