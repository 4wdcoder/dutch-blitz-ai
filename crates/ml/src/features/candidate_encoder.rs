//! Fixed-dimension, deterministic encoding of candidate actions (ticket 11).
//!
//! Every legal action is expanded into the same fixed-width vector so a policy
//! head can score a variable-length candidate list by stacking these rows. The
//! layout is deliberately explicit about *absent* fields: card-less actions
//! ([`GameAction::DealWood`] and [`GameAction::RecycleHand`]) carry a zero
//! `card_present` flag and the `none` category in every card, source, and
//! target slot, rather than borrowing an existing category.
//!
//! The encoder is a pure function of the [`GameAction`]: no game state, RNG, or
//! hidden information is consulted. Card colour and number are read from the
//! trailing `colour:number` part of `card_id` (the format produced by the
//! protocol and the bot's `candidates()` helper). Unparseable ids fall back to
//! the `none` category, which keeps encoding total and deterministic.

use dutch_blitz_protocol::{ActionSource, CardColor, GameAction};

use crate::features::card_encoder::color_index;

/// Schema version recorded in policy artifacts and checked on load.
pub const CANDIDATE_SCHEMA_VERSION: &str = "ml-candidate-schema-v1";

/// Number of action-type slots (one-hot).
pub const ACTION_TYPE_COUNT: usize = 4;
/// Number of source-type slots: `none`, post, blitz, wood.
pub const SOURCE_TYPE_COUNT: usize = 4;
/// Number of source-index slots: `none`, 0, 1, 2, other.
pub const SOURCE_INDEX_COUNT: usize = 5;
/// Number of colour slots: `none`, blue, red, yellow, green.
pub const COLOR_SLOT_COUNT: usize = 5;
/// Number of card-number slots: `none`, 1..=10.
pub const NUMBER_SLOT_COUNT: usize = 11;
/// Number of target-post slots: `none`, 0, 1, 2, other.
pub const TARGET_POST_COUNT: usize = 5;
/// Width of the explicit `card_present` flag.
pub const CARD_PRESENT_COUNT: usize = 1;

/// Total fixed width of one encoded candidate.
pub const CANDIDATE_DIM: usize = ACTION_TYPE_COUNT
    + SOURCE_TYPE_COUNT
    + SOURCE_INDEX_COUNT
    + COLOR_SLOT_COUNT
    + NUMBER_SLOT_COUNT
    + COLOR_SLOT_COUNT
    + TARGET_POST_COUNT
    + CARD_PRESENT_COUNT;

// Segment offsets, kept public so artifact validation can report a mismatch
// with a useful message instead of an opaque index.
/// Offset of the action-type one-hot.
pub const ACTION_TYPE_OFFSET: usize = 0;
/// Offset of the source-type one-hot.
pub const SOURCE_TYPE_OFFSET: usize = ACTION_TYPE_OFFSET + ACTION_TYPE_COUNT;
/// Offset of the source-index one-hot.
pub const SOURCE_INDEX_OFFSET: usize = SOURCE_TYPE_OFFSET + SOURCE_TYPE_COUNT;
/// Offset of the card-colour one-hot.
pub const COLOR_OFFSET: usize = SOURCE_INDEX_OFFSET + SOURCE_INDEX_COUNT;
/// Offset of the card-number one-hot.
pub const NUMBER_OFFSET: usize = COLOR_OFFSET + COLOR_SLOT_COUNT;
/// Offset of the target-colour one-hot.
pub const TARGET_COLOR_OFFSET: usize = NUMBER_OFFSET + NUMBER_SLOT_COUNT;
/// Offset of the target-post one-hot.
pub const TARGET_POST_OFFSET: usize = TARGET_COLOR_OFFSET + COLOR_SLOT_COUNT;
/// Offset of the explicit `card_present` flag.
pub const CARD_PRESENT_OFFSET: usize = TARGET_POST_OFFSET + TARGET_POST_COUNT;

const _: () = assert!(CANDIDATE_DIM == 40);
const _: () = assert!(CARD_PRESENT_OFFSET + CARD_PRESENT_COUNT == CANDIDATE_DIM);

/// The four action families, in candidate-layout order.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Default,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ActionType {
    /// Play a card to a central Dutch pile.
    #[default]
    PlayToDutch,
    /// Move a card to a post pile.
    MoveToPost,
    /// Deal a hand group onto the wood pile (card-less).
    DealWood,
    /// Recycle the wood pile into a new hand (card-less).
    RecycleHand,
}

impl ActionType {
    /// All action types in layout order.
    pub const ALL: [Self; ACTION_TYPE_COUNT] = [
        Self::PlayToDutch,
        Self::MoveToPost,
        Self::DealWood,
        Self::RecycleHand,
    ];

    /// Candidate-layout index of this action type.
    pub const fn index(self) -> usize {
        match self {
            Self::PlayToDutch => 0,
            Self::MoveToPost => 1,
            Self::DealWood => 2,
            Self::RecycleHand => 3,
        }
    }

    /// Stable snake-case name used in metrics and artifacts.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PlayToDutch => "play_to_dutch",
            Self::MoveToPost => "move_to_post",
            Self::DealWood => "deal_wood",
            Self::RecycleHand => "recycle_hand",
        }
    }

    /// Build from a layout index, returning `None` when out of range.
    pub const fn from_index(index: usize) -> Option<Self> {
        match index {
            0 => Some(Self::PlayToDutch),
            1 => Some(Self::MoveToPost),
            2 => Some(Self::DealWood),
            3 => Some(Self::RecycleHand),
            _ => None,
        }
    }

    /// Whether this action family carries a card.
    pub const fn has_card(self) -> bool {
        matches!(self, Self::PlayToDutch | Self::MoveToPost)
    }
}

impl std::fmt::Display for ActionType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<&GameAction> for ActionType {
    fn from(action: &GameAction) -> Self {
        match action {
            GameAction::PlayToDutch { .. } => Self::PlayToDutch,
            GameAction::MoveToPost { .. } => Self::MoveToPost,
            GameAction::DealWood => Self::DealWood,
            GameAction::RecycleHand => Self::RecycleHand,
        }
    }
}

/// Errors from encoding a candidate list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CandidateEncodingError {
    /// An empty list carries no supervision target and is rejected.
    #[error("candidate list is empty")]
    EmptyCandidates,
}

/// Stateless candidate encoder.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CandidateEncoder;

impl CandidateEncoder {
    /// Version of this candidate layout.
    pub const VERSION: &'static str = CANDIDATE_SCHEMA_VERSION;

    /// Width of one encoded candidate.
    pub const DIM: usize = CANDIDATE_DIM;

    /// Encode a single action.
    pub fn encode(action: &GameAction) -> Vec<f32> {
        encode_candidate(action)
    }

    /// Encode a whole candidate list in order, rejecting empty lists.
    pub fn encode_all(candidates: &[GameAction]) -> Result<Vec<f32>, CandidateEncodingError> {
        encode_candidates(candidates)
    }
}

/// Colour slot, with 0 reserved for `none` and 1..=4 for the four colours.
///
/// The ordering matches [`color_index`] shifted by one so that slot 0 stays
/// unambiguously "absent".
fn colour_slot(text: &str) -> usize {
    match text {
        "blue" => color_index(CardColor::Blue) + 1,
        "red" => color_index(CardColor::Red) + 1,
        "yellow" => color_index(CardColor::Yellow) + 1,
        "green" => color_index(CardColor::Green) + 1,
        _ => 0,
    }
}

/// Colour slot for a typed [`CardColor`].
fn target_colour_slot(color: CardColor) -> usize {
    color_index(color) + 1
}

/// Set a one-hot group, first clearing it to the `none` category at index 0.
fn set_onehot(row: &mut [f32], offset: usize, width: usize, index: usize) {
    for value in &mut row[offset..offset + width] {
        *value = 0.0;
    }
    row[offset + index] = 1.0;
}

/// Source-type slot (0 = absent, 1 = post, 2 = blitz, 3 = wood).
fn source_type_slot(source: &ActionSource) -> usize {
    match source {
        ActionSource::Post { .. } => 1,
        ActionSource::Blitz => 2,
        ActionSource::Wood => 3,
    }
}

/// Index slot: `none` (0), 0/1/2 (1..=3), or "other" (4).
fn index_slot(index: u8) -> usize {
    match index {
        0..=2 => usize::from(index) + 1,
        _ => 4,
    }
}

/// Parse the trailing `{colour}:{number}` of a card id.
fn card_faces(card_id: &str) -> (usize, usize) {
    let mut parts = card_id.rsplit(':');
    let number_text = parts.next().unwrap_or_default();
    let colour_text = parts.next().unwrap_or_default();
    let number = number_text
        .parse::<u8>()
        .ok()
        .filter(|n| (1..=10).contains(n));
    (colour_slot(colour_text), number.map_or(0, usize::from))
}

/// Encode one action into [`CANDIDATE_DIM`] floats.
///
/// The result depends only on `action`; equal actions always encode equally.
pub fn encode_candidate(action: &GameAction) -> Vec<f32> {
    let mut row = vec![0.0f32; CANDIDATE_DIM];
    let action_type = ActionType::from(action);
    row[ACTION_TYPE_OFFSET + action_type.index()] = 1.0;
    // Every optional group starts at its explicit `none` category.
    set_onehot(&mut row, SOURCE_TYPE_OFFSET, SOURCE_TYPE_COUNT, 0);
    set_onehot(&mut row, SOURCE_INDEX_OFFSET, SOURCE_INDEX_COUNT, 0);
    set_onehot(&mut row, COLOR_OFFSET, COLOR_SLOT_COUNT, 0);
    set_onehot(&mut row, NUMBER_OFFSET, NUMBER_SLOT_COUNT, 0);
    set_onehot(&mut row, TARGET_COLOR_OFFSET, COLOR_SLOT_COUNT, 0);
    set_onehot(&mut row, TARGET_POST_OFFSET, TARGET_POST_COUNT, 0);

    match action {
        GameAction::PlayToDutch {
            source,
            card_id,
            target_color,
        } => {
            set_onehot(
                &mut row,
                SOURCE_TYPE_OFFSET,
                SOURCE_TYPE_COUNT,
                source_type_slot(source),
            );
            if let ActionSource::Post { index } = source {
                set_onehot(
                    &mut row,
                    SOURCE_INDEX_OFFSET,
                    SOURCE_INDEX_COUNT,
                    index_slot(*index),
                );
            }
            let (colour, number) = card_faces(card_id);
            set_onehot(&mut row, COLOR_OFFSET, COLOR_SLOT_COUNT, colour);
            set_onehot(&mut row, NUMBER_OFFSET, NUMBER_SLOT_COUNT, number);
            set_onehot(
                &mut row,
                TARGET_COLOR_OFFSET,
                COLOR_SLOT_COUNT,
                target_colour_slot(*target_color),
            );
            row[CARD_PRESENT_OFFSET] = 1.0;
        }
        GameAction::MoveToPost {
            source,
            card_id,
            target_post,
        } => {
            set_onehot(
                &mut row,
                SOURCE_TYPE_OFFSET,
                SOURCE_TYPE_COUNT,
                source_type_slot(source),
            );
            if let ActionSource::Post { index } = source {
                set_onehot(
                    &mut row,
                    SOURCE_INDEX_OFFSET,
                    SOURCE_INDEX_COUNT,
                    index_slot(*index),
                );
            }
            let (colour, number) = card_faces(card_id);
            set_onehot(&mut row, COLOR_OFFSET, COLOR_SLOT_COUNT, colour);
            set_onehot(&mut row, NUMBER_OFFSET, NUMBER_SLOT_COUNT, number);
            set_onehot(
                &mut row,
                TARGET_POST_OFFSET,
                TARGET_POST_COUNT,
                index_slot(*target_post),
            );
            row[CARD_PRESENT_OFFSET] = 1.0;
        }
        GameAction::DealWood | GameAction::RecycleHand => {
            // Explicit card-less encoding: every card/source/target slot stays
            // in its `none` category and the flag is zero.
            row[CARD_PRESENT_OFFSET] = 0.0;
        }
    }
    debug_assert_eq!(row.len(), CANDIDATE_DIM);
    row
}

/// Encode a candidate list as a row-major `[n, CANDIDATE_DIM]` vector.
///
/// # Errors
/// Returns [`CandidateEncodingError::EmptyCandidates`] for an empty list: a
/// listwise loss needs at least one scored action, and padding is never added.
pub fn encode_candidates(candidates: &[GameAction]) -> Result<Vec<f32>, CandidateEncodingError> {
    if candidates.is_empty() {
        return Err(CandidateEncodingError::EmptyCandidates);
    }
    let mut flat = Vec::with_capacity(candidates.len() * CANDIDATE_DIM);
    for action in candidates {
        flat.extend_from_slice(&encode_candidate(action));
    }
    Ok(flat)
}

/// Action type recovered from an encoded row's one-hot segment.
pub fn action_type_from_row(row: &[f32]) -> Option<ActionType> {
    if row.len() != CANDIDATE_DIM {
        return None;
    }
    (0..ACTION_TYPE_COUNT)
        .find(|&i| row[ACTION_TYPE_OFFSET + i] == 1.0)
        .and_then(ActionType::from_index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dutch_blitz_protocol::CardColor;

    fn play(source: ActionSource, id: &str, target: CardColor) -> GameAction {
        GameAction::PlayToDutch {
            source,
            card_id: id.to_owned(),
            target_color: target,
        }
    }

    fn move_to_post(source: ActionSource, id: &str, post: u8) -> GameAction {
        GameAction::MoveToPost {
            source,
            card_id: id.to_owned(),
            target_post: post,
        }
    }

    #[test]
    fn dimension_matches_layout() {
        assert_eq!(CANDIDATE_DIM, 40);
        assert_eq!(CANDIDATE_DIM, CandidateEncoder::DIM);
        assert_eq!(CandidateEncoder::VERSION, CANDIDATE_SCHEMA_VERSION);
        let row = encode_candidate(&GameAction::DealWood);
        assert_eq!(row.len(), CANDIDATE_DIM);
    }

    #[test]
    fn encoding_is_deterministic_and_distinguishes_actions() {
        let a = play(ActionSource::Blitz, "p1:red:7", CardColor::Blue);
        let b = move_to_post(ActionSource::Post { index: 2 }, "p1:green:3", 1);
        assert_eq!(encode_candidate(&a), encode_candidate(&a));
        assert_ne!(encode_candidate(&a), encode_candidate(&b));
        assert_eq!(encode_candidate(&a), CandidateEncoder::encode(&a));
    }

    #[test]
    fn card_less_actions_use_explicit_none_and_zero_flag() {
        for action in [GameAction::DealWood, GameAction::RecycleHand] {
            let row = encode_candidate(&action);
            assert_eq!(row[CARD_PRESENT_OFFSET], 0.0);
            for &slot in &[
                SOURCE_TYPE_OFFSET,
                SOURCE_INDEX_OFFSET,
                COLOR_OFFSET,
                NUMBER_OFFSET,
                TARGET_COLOR_OFFSET,
                TARGET_POST_OFFSET,
            ] {
                assert_eq!(row[slot], 1.0, "slot {slot} should be the none category");
            }
            assert_ne!(
                ActionType::from(&action),
                ActionType::from(&play(ActionSource::Blitz, "p:blue:1", CardColor::Blue))
            );
        }
    }

    #[test]
    fn card_actions_set_faces_and_targets() {
        let dutch = play(ActionSource::Blitz, "p1:blue:10", CardColor::Red);
        let row = encode_candidate(&dutch);
        assert_eq!(row[CARD_PRESENT_OFFSET], 1.0);
        assert_eq!(row[SOURCE_TYPE_OFFSET + 2], 1.0);
        assert_eq!(row[COLOR_OFFSET + 1], 1.0);
        assert_eq!(row[NUMBER_OFFSET + 10], 1.0);
        assert_eq!(row[TARGET_COLOR_OFFSET + 2], 1.0);

        let post = move_to_post(ActionSource::Post { index: 1 }, "p1:yellow:2", 2);
        let row = encode_candidate(&post);
        assert_eq!(row[SOURCE_INDEX_OFFSET + 2], 1.0);
        assert_eq!(row[COLOR_OFFSET + 3], 1.0);
        assert_eq!(row[NUMBER_OFFSET + 2], 1.0);
        assert_eq!(row[TARGET_POST_OFFSET + 3], 1.0);
    }

    #[test]
    fn varying_candidate_counts_and_empty_rejection() {
        let actions = [
            play(ActionSource::Blitz, "p:red:1", CardColor::Red),
            GameAction::DealWood,
            move_to_post(ActionSource::Wood, "p:green:9", 0),
            GameAction::RecycleHand,
        ];
        assert_eq!(
            encode_candidates(&actions[..0]).unwrap_err(),
            CandidateEncodingError::EmptyCandidates
        );
        for n in 1..=actions.len() {
            let flat = encode_candidates(&actions[..n]).unwrap();
            assert_eq!(flat.len(), n * CANDIDATE_DIM);
            assert_eq!(flat, encode_candidates(&actions[..n]).unwrap());
            for row in flat.as_chunks::<CANDIDATE_DIM>().0 {
                assert!(action_type_from_row(row).is_some());
                assert!(row.contains(&1.0));
                let action = action_type_from_row(row).unwrap();
                assert_eq!(
                    row[CARD_PRESENT_OFFSET],
                    if action.has_card() { 1.0 } else { 0.0 }
                );
            }
        }
    }

    /// A Manual-mode Blitz → empty-Post fill is an ordinary `MoveToPost`
    /// on the wire, so it encodes through the same target-post slots as a
    /// stack onto a non-empty Post (ticket 40).
    #[test]
    fn blitz_fill_of_empty_post_encodes_as_move_to_post() {
        let fill = move_to_post(ActionSource::Blitz, "p1:blue:5", 0);
        let row = encode_candidate(&fill);
        assert_eq!(row[CARD_PRESENT_OFFSET], 1.0);
        assert_eq!(row[SOURCE_TYPE_OFFSET + 2], 1.0, "blitz source");
        assert_eq!(row[TARGET_POST_OFFSET + 1], 1.0, "target post 0");
        assert_eq!(ActionType::from(&fill), ActionType::MoveToPost);
    }

    #[test]
    fn malformed_card_id_is_deterministic() {
        let weird = play(ActionSource::Blitz, "no-faces", CardColor::Blue);
        let row = encode_candidate(&weird);
        assert_eq!(row[COLOR_OFFSET], 1.0);
        assert_eq!(row[NUMBER_OFFSET], 1.0);
        assert_eq!(encode_candidate(&weird), row);
    }
}
