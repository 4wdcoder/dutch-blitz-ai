# 35: Abbreviate cards and reorder printed bot state

**What to build:** Reorder each printed player line to name, round, score, then pile details, and abbreviate cards as `{color_initial}-{number}` (e.g. `Y-8`, `R-2`). Applies to both the compact and debug views, plus the test client, so there is one formatter.

**Blocked by:** 31: Bots continue into the next round.

**Status:** ready-for-agent

- [ ] `card_str` and `card_short` produce `{initial}-{number}` (e.g. `Y-8`, `R-2`, `B-5`); empty pile stays `-`.
- [ ] Player line becomes `{name}: round {round}, score {score} (+{round_score}) | blitz {n} ({card}) wood {n} ({card}) hand {n} posts [{n}:{card}, ...]`.
- [ ] `DUTCH:` line becomes `B:2,2 R:7 Y:4,1 G:3` (keeping the `*` complete marker).
- [ ] Field order is name, round, score, then pile details in both views.
- [ ] Test client `print_view` adopts the same format.
- [ ] Unit tests assert the abbreviated card format and the field order.
- [ ] `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` pass.