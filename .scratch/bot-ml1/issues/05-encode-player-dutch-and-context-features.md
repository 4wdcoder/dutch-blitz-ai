# 05: Encode player, Dutch, and context features

**What to build:** Complete feature schema v1 by adding the player, central-Dutch, and
game-context groups, plus normalization and presence masks. Produce one fixed-length
`EncodedState` per public view and a serializable schema descriptor.

**Blocked by:** 04: Encode card locations.

**Status:** ready-for-agent

- [ ] Per-player features are emitted in seat order and include score and round score
      normalized by the target score, Blitz/Wood/hand counts, three post counts, presence
      masks for Blitz/Wood/post tops, and top-card colour (one-hot) plus number.
- [ ] Central Dutch features are 4 colours × 4 slots in the protocol's creation order, each
      with occupied, top number, card count, and complete. More than four piles of a colour
      is a validation error.
- [ ] Context features include round, target score, phase (one-hot), completed pile count,
      and total Dutch-pile cards. Game ID, names, timestamps, winners, and blitzer are
      excluded.
- [ ] Normalization parameters live in a serializable `Normalization` value; the final
      input dimension and every group offset are fixed and exposed by `FeatureSchema`.
- [ ] `StateEncoder::encode` returns compact card classes, numeric values, and binary
      values, with a `to_dense()` path that matches the schema dimension.
- [ ] All emitted values are finite and within their documented ranges; counts are clipped;
      absent tops use masks rather than sentinel card identities.
- [ ] Tests assert the dimension, deterministic output, value ranges, unknown/absent tops,
      score mapping, context encoding, and that no terminal outcome leaks into inputs.
- [ ] The schema descriptor round-trips through JSON and still passes compatibility checks.

## Comments

### Implementation notes

- Added `features/player_encoder.rs`, `features/dutch_encoder.rs`, `features/context_encoder.rs`, and expanded `features/state_encoder.rs`.
- `FeatureSchema::v1()` fixes dimension 3745 with groups: card_location 0..3520, player 3520..3672, central_dutch 3672..3736, context 3736..3745.
- Per player 38 features × 4 seats = 152; central Dutch 64; context 9.
- `EncodedState` exposes `card_classes`/`classes`, `numeric_values`/`numeric`, `binary_values`/`binary`, and `dense`; `to_dense()` returns group-ordered vector.
- `Normalization` is serializable with default maxima; score/round score normalized by target score; counts clipped.
- `StateEncoder::encode` (associated) plus `encode_view`/`encode_with` instance methods.
- All non-card features split into numeric (88) and binary (137) values.

## Comments

- Rusty-reviewer fixes applied: zero-division guards in all normalization divisions; strengthened
  `no_terminal_outcome` test to assert dense equality; cached binary mask with `LazyLock` and a
  runtime length assertion; `EncodedState` now derives `Serialize`/`Deserialize` (card classes
  stored as `Vec<u8>`); removed unused `_norm` parameter; `fill_top` uses it no longer.
  Deferred: duplicate alias fields removed, 2-player post-pile slot limitation documented in
  schema comments if needed.
