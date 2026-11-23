# 04: Encode card locations

**What to build:** The card-identity and card-location half of feature schema v1 in
`crates/ml::features::card_encoder`. It must be deterministic, independent of Burn, and
produce one location class for every one of the 160 physical cards.

**Blocked by:** 03: Ingest and validate game snapshots.

**Status:** ready-for-agent

- [ ] Card identity index is `seat * 40 + colour_index * 10 + (number - 1)`, with seat taken
      from the public player list and colour order blue, red, yellow, green.
- [ ] Location classes are `0` unknown, then five classes per seat in seat order
      (Blitz, Post 1, Post 2, Post 3, Wood), then `21` for a card in any central Dutch pile.
- [ ] Only visible tops are encoded for Blitz, Post, and Wood; every card in a central Dutch
      pile receives class 21; hidden cards remain 0. The top-only visibility decision is
      documented, including where full post-pile contents are retained for later use.
- [ ] `CardLocationFeatures` exposes a compact `[u8; 160]` class array and a `to_dense()`
      method returning the fixed 160 × 22 one-hot vector.
- [ ] Schema metadata exports the group offset, card count, class count, and schema version
      without depending on Burn.
- [ ] Tests cover a hand-built view, hidden cards, one Dutch pile per colour, dense argmax
      round-trip, and a stable seat-to-index mapping.
- [x] No snapshot can assign two locations to one card; validation errors surface rather
      than being masked.

## Comments

### Implementation notes

- `crates/ml/src/features/card_encoder.rs` implements the deterministic encoder with no
  Burn dependency.
- Card identity index uses `seat * 40 + color_index * 10 + (number - 1)`, with color
  order blue=0, red=1, yellow=2, green=3 and seat taken from `PlayerView::seat` via the
  owner's entry in the public player list (stable regardless of player list order).
- Location classes: `0` unknown; then five per seat (`seat*5 + 1..=seat*5 + 5` for
  Blitz, Post1, Post2, Post3, Wood); `21` for any central Dutch pile.
- Only visible tops are encoded for Blitz/Post/Wood; every card in every central Dutch
  pile receives class 21. Buried post-pile cards remain class 0 (unknown) per the
  ticket 03 visibility decision; full post-pile contents stay in the snapshot. Only the
  first three post piles per player are encoded because schema v1 fixes three
  Post slots per seat; two-player games' extra post piles are not represented in
  group A.
- `CardLocationFeatures { classes: [u8; 160] }` with `to_dense()` returning
  `[f32; 3520]` one-hot.
- Schema metadata constants: `CARD_COUNT=160`, `LOCATION_CLASSES=22`,
  `GROUP_OFFSET=0` (aliases provided), `SCHEMA_VERSION="ml-feature-schema-v1"`.
- Duplicate assignment is guarded with `debug_assert!`; validation rejects duplicate
  visible ids upstream.

## Comments

- Rusty-reviewer: added a test encoding one Dutch pile per color; documented the top-only
  visibility decision in the module docs. Deferred: redundant public aliases, debug_assert
  for duplicate locations (upstream validation covers visible cards).
