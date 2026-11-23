# 30: Document multiple Dutch piles per color

**What to build:** `RULES.MD`, `DESIGN.md`, and `README.md` describe that multiple Dutch piles of the same color may coexist, a 1 always starts a new pile, and `play_to_dutch` uses `target_color` with server-side pile selection. Update the public-view JSON examples, action legality, test matrix, invariants, and activity summary.

**Blocked by:** 29: Allow multiple Dutch piles per color.

**Status:** ready-for-agent

- [ ] `RULES.MD` Dutch Piles / Starting Dutch Piles sections say a 1 starts a new pile even if that color already has one; examples include a second red pile.
- [ ] `DESIGN.md` section 5.6 legality/effect, section 6.6 view JSON, section 9.5 test matrix, section 9.6 invariants, and the activity example are updated.
- [ ] `README.md` explains `target_color` and same-color piles; status line advances to 01-30.
- [ ] No stale "a second 1 cannot start a new pile" or "one per color" wording remains.
- [ ] Formatting, lint, and workspace tests still pass.
