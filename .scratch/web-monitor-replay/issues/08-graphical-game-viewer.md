# 08: Graphical game viewer

**What to build:** Turn the shared live/replay viewer into a state-oriented board display: a thin left scorecard and a wider right column with shared pile, per-player, and activity panels, using minimalist colored card glyphs built only from public data.

**Blocked by:** 07: Monitor index of active games.

**Status:** ready-for-demo

- [x] `viewer.html` keeps the header, status indicator, and replay controls, and adds a two-column layout: a thinner left `#scorecard` and a wider right `#game-board` containing `#dutch-piles` at the top, horizontal `#player-panels` below it, and `#activity-panel` holding the existing `#activity-list` at the bottom.
- [x] `viewer.js` renders the shared Dutch/Blitz piles from `view.dutch_piles`, grouped by color, each pile showing its public top number and completion state.
- [x] One player panel is rendered per `view.players`, with the player's name and total score from `view.scores`; each panel shows count plus top card for Post piles and Blitz, and a combined `Wood + Hand` count of `wood_count of (wood_count + hand_count)` followed by the Wood top card. The hand top is never rendered.
- [x] Cards are minimalist representations: color classes for blue/red/yellow/green, a ♂ glyph for blue/red and ♀ for yellow/green, and the card number. No card id, token, or hidden field is written to the DOM; all text is written with `textContent`.
- [x] The scorecard is rotated: rounds are rows and players are columns, with player names rendered vertically to save width; `round_ended` events supply the per-round `round_score` cells, and the authoritative total appears in a final `Total` row. The current/final round is shown separately. This works in both live and replay mode.
- [x] Existing behavior is preserved unchanged: header from `view`, `seq` dedupe and ordered append, replay play/pause/speed/restart with `?after` and `speed` URLs, `end` and 204-on-reconnect completion, status text, and the text activity list.
- [x] `app.css` implements the two-column layout, panels, scrolling areas, card glyph styling, vertical scorecard player names, a little extra space between each count and its card, and light-grey panel backgrounds with a slight shadow. No inline `<script>` or `style` attribute, no CDN/framework/new dependency; CSP and `nosniff` responses are unchanged.
- [x] Tests assert the new DOM hooks, color/glyph mapping, no hidden ids or game-specific data in static assets, the rotated scorecard/vertical-name and combined Wood+Hand hooks, exact static-body/CSP assertions, and that all existing SSE and web-page tests still pass.
- [x] Formatting, lint, and workspace tests pass.

## Review findings

Aggregated from parallel reviews (Rusty code quality + spec, codebase-design architecture, requirement fitness). The board itself is implemented and the SSE behavior is preserved, but the test criterion is unmet and the scorecard total is not authoritative. Dispositions are recorded per finding.

- **G1 — High, open for fix round 1 (blocking).** `tests/web_pages.rs` is unchanged at 12 ticket-05 tests: no assertions for the new DOM hooks (`scorecard`, `game-board`/`layout`, `dutch-piles`, `player-panels`, `activity-panel`), no glyph/color mapping assertions, and no no-hidden-data assertions over the static assets. Disposition: extend the DOM-hook test for both viewer routes and add a static-asset test asserting the four `.card.*` color rules, both ♂/♀ glyph branches, `textContent` usage, no `innerHTML`, and no card id/owner/token patterns such as `p1:blue:5`.
- **G2 — High, resolved in fix round 1 (and restated by the post-demo change request as a Total row).** The scorecard Total originally summed only observed `roundHistory` entries, so it diverged from authoritative `score.score` for a viewer opened mid-game or resumed with `?after=N`. The fix writes `s.score` from `view.scores` into the total cell, with the observed sum as fallback; the post-demo rotation moved that total into a final `Total` row.
- **G3 — Medium, open for fix round 1.** Live ring events carry the latest view (`live.rs:120`), so `recordRound(data.view, data.event.round)` can file a historical event's `round_score` under the wrong round key. Disposition: only record a round when the event's `round` matches `view.round`.
- **G4 — Low, open for fix round 1.** During `RoundOver`, the "Current round" line duplicates the just-completed round's `round_score`. Disposition: label it "Final round" when `view.phase === "round_over"`.
- **G5 — Info, deferred.** Single-IIFE breadth (SSE lifecycle + rendering), whole-panel rebuild per event, implicit render seam, and JS/CSS color-name coupling are acceptable under the no-framework constraint for this game size. No new dependencies or module split in this ticket.
- **G6 — Info, resolved.** Independent gate run before fixes: `cargo fmt --check`, clippy `-D warnings`, and `cargo test` all pass (405 passed, 0 failed, 5 intentional ignores). This confirms no regression but not the new test coverage; gates must be re-run after G1-G4.

### Fix round 1 verification

- G1-G4 resolved. All three reviews report no blocking gap; criteria 1-8 are MET by inspection with the gate run pending. Independent post-fix gates: fmt, clippy `-D warnings`, and `cargo test` all pass — 406 passed, 0 failed, 5 intentional ignores; `tests/web_pages.rs` 13 tests.
- **H1 — Low, fixed in fix round 2.** The test now also asserts the `color === "blue" || color === "red"` branch string alongside both glyph tokens. Residual hardening note carried into the demo: the assertion checks presence of the branch and glyphs separately, so a swap of the two return values would still pass; the production mapping itself is correct.
- **H2 — Low, fixed in fix round 2.** The literal-only card-id check was replaced by `contains_card_id_pattern` (seat:color:number) plus `.id`/`.owner` checks; verified non-vacuous and free of false positives against `#controls[hidden]` and `round_score`.
- **H3 — Low, fixed in fix round 2.** `layout` is now asserted on both viewer routes.
- **H4 — Low, deferred.** `renderDutchPiles` hand-builds glyph/number markup instead of reusing `renderCard`; consolidation is a non-blocking cleanup.
- **H5 — Info, deferred.** The live-ring guard means a viewer opened mid-game has no historical per-round columns (only an authoritative Total); this is the accepted partial-history tradeoff from the plan.

### Final verification

- All three initial verification reviews reported no blocking gap; G1-G4 were fixed in round 1, H1-H3 in round 2 (the two-round limit is now reached). Architecture and requirement fitness confirm criteria 1-8 met by inspection, and Rusty's final pass found no blocking issue. H1's residual glyph-mapping hardening note, H4 (duplicated card markup), and H5 (partial mid-game history) are carried into the demo as non-blocking notes.
- **Gates:** `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and plain `cargo test` all pass — 406 passed, 0 failed, 5 intentional ignores; `tests/web_pages.rs` 13 tests, `live_sse` 9, `replay_sse` 10, `monitor_index` 8.

## Post-demo change request (user-authorized)

Re-opened after the first demo. The user requested four refinements; these override the corresponding earlier criteria above, which are unchecked pending re-verification. No protocol change, no new dependency, and no commit until a new demo is accepted.

1. Rotate the scorecard table: rounds become rows and players become columns; player-name column headers render vertically to save width; the authoritative total becomes a final `Total` row instead of a column.
2. Combine the player `Wood` and `Hand` sections into one `Wood + Hand` section showing `wood_count of (wood_count + hand_count)` followed by the `wood_top` card. The user clarified that the denominator is the full rotating pile (wood + hand), not `hand_count` alone; the hand top stays hidden.
3. Add a little extra space between each count and its following card.
4. Give the panels a very light grey background and a slight shadow.

Deferred non-blocking notes carried forward: H1 glyph-mapping hardening, H4 duplicated card markup, H5 partial mid-game per-round history.

## Post-demo review findings

Aggregated from parallel reviews (Rusty code quality/spec, codebase-design architecture, requirement fitness) plus an independent gate run. No blocking acceptance gap: criteria 1-8 are met, with criterion 8 confirmed by the post-change gate run (406 passed, 0 failed, 5 intentional ignores; `web_pages` 13 tests).

- **P1 — Low, fixed in fix round 1.** The duplicate `.count + .card` rule was removed; a single `.count { margin-right: 0.35rem; }` remains, so the count-to-card gap is one small extra step.
- **P2 — Low, fixed in fix round 1.** The brittle exact-string assertion was replaced with stable `.count` and `margin-right: 0.35rem` tokens.
- **P3 — Low, fixed in fix round 1.** The test now pins the full blue/red return branch and the fallback `return "♀";`, so swapping glyphs would fail.
- **P4 — Info, lead-owned and resolved.** The post-demo section now says it overrides earlier criteria pending re-verification, and G2 was restated as a final `Total` row.
- **P6 — Low, fixed in fix round 1.** The test now asserts `p.wood_top` is present and `hand_top` is absent.
- **P7 — Low, fixed in fix round 1.** The test now asserts the full panel selector list and `.scorecard-name` directly in `APP_CSS`.
- **P5 — Info, deferred.** Remaining test-hardening notes (no negative assertion for a separate Hand section/Total column) and H4/H5 are non-blocking and carried into the demo.

### Post-demo final verification

- All four user-requested refinements are implemented. The four initially unchecked criteria above are checked again; status is `ready-for-demo`.
- One fix round was used: P1/P2/P3/P6/P7 resolved; P4 was lead-owned issue wording. No blocking gap remains.
- **Gates on the stabilized tree:** `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and plain `cargo test` all pass — 406 passed, 0 failed, 5 intentional ignores; `tests/web_pages.rs` 13 tests. `live_sse` 9, `replay_sse` 10, `monitor_index` 8 unchanged.
- Carried into the demo as non-blocking notes: H4 duplicated card markup, H5 partial per-round history for mid-game opens, and P5's negative-assertion hardening.

## Delivery

- Commit: `896be890f79649cd238d32532123041cd752b400` — `Implement ticket 08: graphical game viewer with post-demo refinements`. The commit body carries the accepted demo text (goal, work done, review dispositions, manual test steps). Exactly 5 ticket-08 files were staged; post-commit edits to tickets 01-07, ticket 06, and `docs/agents/triage-labels.md` remain uncommitted.
- Demo summary (accepted): the graphical viewer now has a narrow rotated scorecard (round rows, vertical player names, final authoritative `Total` row) and a wider board with shared piles, horizontal player panels, and the activity list. Player panels combine `Wood + Hand` as `wood of (wood+hand)` followed by the Wood top card; counts have a single small extra margin; panel containers are light grey with a slight shadow. SSE behavior, glyphs, `textContent`-only rendering, hidden live-mode replay controls, CSP/nosniff, and static asset bodies are preserved. All 9 original criteria plus the four post-demo refinements are met; gates green (406 passed, 0 failed, 5 intentional ignores; 13 `web_pages` tests). Post-demo findings P1/P2/P3/P6/P7 fixed in one round; P4 was lead-owned wording; H4/H5/P5 carried forward as non-blocking notes.

