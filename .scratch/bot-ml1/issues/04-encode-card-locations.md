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
- [ ] No snapshot can assign two locations to one card; validation errors surface rather
      than being masked.
