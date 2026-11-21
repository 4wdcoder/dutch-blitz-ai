# 05: Play a Blitz card to a Dutch pile

**What to build:** A player can play the visible Blitz top onto the correct shared Dutch Pile and see that change reflected in the view, activity feed, and training log.

**Blocked by:** 03: Deal the initial round deterministically.

**Status:** ready-for-agent

- [ ] The action endpoint accepts an action ID and a play-to-Dutch action sourced from the Blitz top.
- [ ] Dutch Pile validation accepts only a 1 on an empty pile or the next higher number of the matching color, and locks a pile at 10.
- [ ] An applied play increments the state version, reveals the next Blitz top, writes a public before/after action record, emits an activity event, and updates the live monitor stream.
- [ ] A rule-invalid play returns the current view with an unchanged state version and no reason, log record, or monitor event.
- [ ] No hidden card data appears in public views, activity events, or per-action log observations.
- [ ] Formatting, lint, and workspace tests pass.

## Comments

- **Rusty-reviewer pass 1** (two-axis review): verdict "fit for user verification", no blockers. User-approved subset addressed: T5-ST-1 (safe dutch_piles indexing), T5-SP-1 (blitzer tracking on Blitz-empty round end). Checks re-run: fmt/clippy clean, 44 tests passed. Remaining findings backlogged in `.scratch/dutch-blitz-server/review-findings.md`.
