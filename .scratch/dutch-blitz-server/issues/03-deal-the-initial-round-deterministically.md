# 03: Deal the initial round deterministically

**What to build:** When the start barrier releases, players see the correct initial deal for their game size, hidden cards stay hidden, and a replay-ready snapshot is recorded.

**Blocked by:** 02: Join and start a game together.

**Status:** ready-for-agent

- [ ] A 2-player game deals 5 Post Piles per player; 3- and 4-player games deal 3.
- [ ] Each Blitz Pile has 10 cards: 9 hidden plus 1 public top card; hand counts are 25 for 2 players and 27 for 3-4 players.
- [ ] A player redeals when the first 3 Post cards plus the Blitz top total more than 30; the check ignores extra Post Piles and terminates.
- [ ] The same seed produces the same deals and a different seed produces different deals.
- [ ] Deck designs are assigned by seat in Pump, Carriage, Pail, Plow order.
- [ ] The public view exposes only public cards; hand cards, Blitz cards below the top, and Wood cards below the top are never revealed.
- [ ] A full hidden-state round-start snapshot is logged, while public views and activity contain no hidden data.
- [ ] Formatting, lint, and workspace tests pass.

## Comments

- **Rusty-reviewer pass 1** (two-axis review): verdict "fit for user verification", no blockers. User-approved subset addressed: T3-ST-1 (dead `let _ = state;`), T3-ST-4 (round-start serialization errors now warn), T3-ST-5 (safe dutch_piles indexing), T3-SP-3 (hidden Blitz IDs asserted absent from serialized view). Checks re-run: fmt/clippy clean, 40 tests passed. Remaining findings backlogged in `.scratch/dutch-blitz-server/review-findings.md`.
