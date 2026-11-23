# 29: Allow multiple Dutch piles per color

**What to build:** The rules engine, protocol, server, and clients support any number of Dutch piles per color. A 1 always starts a new pile of its color, even if that color already has piles. A 2-10 extends the first same-color pile whose top is exactly one lower and is not complete. `play_to_dutch` keeps `target_color`; the server selects the first accepting same-color pile (creation order) or creates a new pile for a 1. The public view exposes a list of piles per color.

**Blocked by:** 28: Document and integration-test the bots.

**Status:** ready-for-agent

- [ ] `crates/core` adds `DutchPile { color, cards }`; `HiddenGameState.dutch_piles` becomes `Vec<DutchPile>`; `deal_round` starts with no piles; `DutchPile::accepts` covers empty/new pile, next number, wrong color, and complete-at-10.
- [ ] `crates/protocol` changes `DutchPilesView` to `blue/red/yellow/green: Vec<DutchPileView>`; adds `piles_for(color)` and `accepts(color, number)` where a 1 is always accepted; updates `PlayToDutch.target_color` docs.
- [ ] Server `play_to_dutch` starts a new pile for a 1 and extends the first accepting same-color pile otherwise; wrong color, wrong number, skipped number, and complete-pile targets are silent no-ops.
- [ ] Server `has_legal_play`, `score_round`, and `build_view` use the pile list.
- [ ] Activity summary says "a {color} Dutch Pile" (and may note when a new pile was started).
- [ ] Bot policy and render, and the test client, handle multiple piles per color.
- [ ] Deterministic server tests cover: a second Blue 1 creates a second Blue pile; a Blue 2 extends the matching pile; a complete pile is skipped; two concurrent same-color 1s both apply.
- [ ] The existing seed-6 concurrency test is rewritten because both Blue 1s now apply; a new race test covers two players competing for the only accepting pile.
- [ ] Formatting, lint, and workspace tests pass.
