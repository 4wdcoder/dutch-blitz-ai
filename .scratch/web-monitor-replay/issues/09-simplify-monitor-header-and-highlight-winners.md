# 09: Simplify the monitor viewer header and highlight winners

**What to build:** On the live monitor viewer page (`/monitor/{game_id}`, `crates/server/src/web/viewer.html` + `viewer.js`): replace the header line with just "Dutch Blitz Game Monitor", and highlight scorecard winners in green — the blitzer's cell in each completed round row, and the overall winner's cell in the totals row once the game is complete.

**Blocked by:** 05: Serve the monitor and replay pages; 08: Graphical game viewer (both implemented).

**Status:** ready-for-demo

## Why

The viewer header currently renders game ID + round + phase + every player's total score — information duplicated by the scorecard table and player panels, and the scores in the header go stale/confuse at a glance. Separately, nothing in the scorecard visually identifies who won each round or the game overall, so tracking winners requires scanning numbers.

## What to change

1. **Header:** the `<header id="header">` element and the page `<title>` read exactly **"Dutch Blitz Game Monitor"**. Remove the header's game ID / round / phase / scores rendering (that information remains available in the scorecard, player panels, and status line as today). Applies to the shared viewer page (live monitor and replay modes).
2. **Round winners (blitzer only):** in the scorecard table, highlight (green) the blitzer's cell in each *completed* round row. Ties/current-round provisional leaders are NOT highlighted. Stall-ended rounds (no blitzer) get no highlight. If the blitzer identity for completed rounds is not already available to the viewer from the public view/stream, surface it from public data only (it is publicly announced at round end) — no hidden card data may be exposed.
3. **Totals row:** once the game is `Finished`, highlight the overall winner's cell(s) in the Total row green (all winners on a tie). Before completion, no totals highlighting.
4. **Styling constraints (existing page rules):** use a CSS class in `style.css` (no inline `style` attribute, no inline script — existing CSP/no-inline rules from tickets 05/07 still hold); all rendered text via `textContent` as today.

## Acceptance criteria

- [x] Viewer `<header>` and `<title>` read exactly "Dutch Blitz Game Monitor"; header no longer renders game ID, round, phase, or scores.
- [x] Scorecard: each completed round's blitzer cell is green-highlighted; stall-ended rounds have no highlighted cell; the in-progress round has no highlight.
- [x] Scorecard Total row: overall winner cell(s) highlighted green only after the game is Finished; no highlight before completion.
- [x] Behavior identical in live monitor and replay modes (shared viewer page).
- [x] No inline `<script>`/`style` attributes introduced; text still rendered via `textContent`; no hidden card data exposed by any new field used.
- [x] Tests (embedded-asset assertions in the existing web test style) cover: header text/title, absence of the old header info in the header render path, winner-highlight class/logic present for round and totals rows.
- [x] `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` pass.

## Notes

- Owner decisions (2026-12-14): header replaced *entirely* (not title-only); round winner = blitzer only (not highest round score, not provisional leaders).
- Green means a background highlight via a dedicated CSS class (e.g. `.scorecard-winner`); keep text readable in the existing theme.


## Comments

Implemented 2026-12-14 (uncommitted, on `work/web-monitor-replay`; Status left `ready-for-agent`).

**Blitzer data finding:** no protocol change needed. `PublicGameView` already carries
`blitzer: Option<String>` (player_id) and `winners: Vec<String>` (`crates/protocol/src/lib.rs`),
populated by `build_view` (`crates/server/src/game.rs`) from state set at round end — blitz
sets it, stall clears it; `winners` set only on finish. Replay frames likewise carry both
(recorded `observation_after` views; `game_end` record applies winners/blitzer in
`crates/server/src/replay.rs`). The viewer now captures `view.blitzer` into a new
`roundBlitzer` map alongside `roundHistory` when a round completes. Capture was extended
from `round_ended` only to also cover `round_stalled` (live stall rows were previously never
recorded) and `game_ended` (the final round previously had no scorecard row in either mode);
the blitzer resolves from the frame's public view, falling back to `event.details.blitzer`
only when the view has no `blitzer` field at all — deliberately NOT preferring replay
`details`, because replay synthesizes that from the terminal record / acting-player fallback
(`replay.rs` round_ended mapping), which would falsely highlight stall-ended replay rounds.
No hidden data: only the publicly announced blitzer player_id is used.

**Changes:**
- `crates/server/src/web/viewer.html`: `<title>` and `<header id="header">` are exactly
  "Dutch Blitz Game Monitor".
- `crates/server/src/web/viewer.js`: deleted `updateHeader` and its snapshot/activity calls
  (no game_id/round/phase/scores header rendering); added `roundBlitzerId`/`roundBlitzer`
  capture on `round_ended`/`round_stalled`/`game_ended`; `renderScorecard` adds
  `scorecard-winner` to the blitzer's cell in completed rows only (current round is never
  in `roundHistory`, stall rows store null) and to Total cells whose player_id is in
  `view.winners` only when `view.phase === "finished"` (all tied winners). Restart clears
  `roundBlitzer`. All text via `textContent`; no inline script/style.
- `crates/server/src/web/app.css` (served as `/static/style.css`): `.scorecard-winner`
  green background `#bbf7d0` with dark-green `#14532d` bold text, shared by round/total cells.
- `crates/server/tests/web_pages.rs`: new `viewer_header_and_scorecard_winner_highlights`
  test (existing embedded-asset string-assert style; no JS harness invented).
- `DESIGN.md`: §7.4 header description and one frame-view sentence updated (statements made
  false). Spec §SSE/Pages header lines are superseded by this ticket and left untouched.

**Test-first evidence:** new test failed before the change
(`viewer.html title must be exactly Dutch Blitz Game Monitor`), passes after.

**Verification (exact commands):**
- `cargo test -p dutch-blitz-server --test web_pages viewer_header_and_scorecard_winner_highlights` — pass.
- `node --check crates/server/src/web/viewer.js` — OK.
- `cargo fmt --all --check` — exit 0.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- `cargo test --workspace` — all suites pass (0 failures; only pre-existing ignored
  fixture-generation tests). `rebuild_smoke` explicitly: 5 passed — the `data/raw` corpus
  IS present locally, so it ran rather than skipped (`missing_corpus_is_skipped_unless_required`
  passing covers the absent-corpus path).
- `graphify update .` run after changes.

**Honest limitations:** scorecard rows still only appear for rounds whose completion event the
viewer observes (a late live joiner attaching via snapshot mid/post-round gets no backfilled
rows — pre-existing behavior, unchanged). Replay per-round `details.blitzer` can diverge from
the recorded view's `blitzer` (terminal-record preference in replay mapping); the viewer
prefers the view, so highlights follow the recorded public view.


### Review round 1 fixes

Implemented 2026-12-14 (still uncommitted; Status stays `ready-for-agent`; Review findings
section untouched). Per-finding dispositions:

4. **Server authority (done).** `crates/server/src/replay.rs`: removed the terminal-blitzer
   pre-scan and actor fallback entirely (not scoped — dropped, justified in the new code
   comment). Synthesized `round_ended` frame `details.blitzer` now equals the frame view's
   blitzer exactly: blitz -> `after.blitzer`, stall -> null. Under-recorded final rounds
   still surface their blitzer on the `game_ended` frame's view. The "terminal record is
   authoritative" comment is replaced. Other consumers checked: activity summaries are
   literal ("Round ended") and never read `details.blitzer`; live `game.rs` already emits
   matching details (blitz id / stall null); the only reader was the viewer (see 5). The
   committed integration fixture's round-over view already records `blitzer: "p2"`, so
   `tests/replays.rs` expectations hold unchanged (plus a view assert added).
5. **Client cleanup (done).** `viewer.js`: deleted the `details.blitzer` fallback branch and
   its stale comment (`details.blitzer` no longer appears anywhere). `completedBlitzer`
   single-sources `view.blitzer` (`round_stalled` -> null stays). Blitzer folded into the
   completed-round entry: `roundHistory[r] = {scores: [...], blitzer}`; parallel
   `roundBlitzer` map and its restart clearing removed (single `roundHistory = {}` reset).
   Snapshot backfill added: snapshot handler records the current round when phase is
   `round_over`/`finished`, under the view's round (same same-round guard), so late
   joiners/reconnects get that round's row+highlight; earlier rounds remain unavailable
   (fail-safe missing-not-wrong, noted in code). Seek-truncation note added at `recordRound`.
6. **Tests (done).** Server frame-contract tests in `replay.rs`: blitz frame asserts
   `view.blitzer == Some("p2")` + details match; stall/null cases assert view `None` +
   details null both with a terminal record present (`..._ignores_terminal_blitzer_when_view_has_none`)
   and without any blitzer recorded (`..._has_null_blitzer_without_view_or_terminal_record`,
   no actor fallback); conflict case now expects the view value (`p1`); final frame asserts
   phase `Finished` + `view.winners == ["p2"]` + view blitzer. `web_pages.rs` asset asserts
   strengthened to full expressions (`view.phase === "finished"`,
   `view.winners.indexOf(s.player_id) !== -1`, `blitzer === s.player_id`,
   `kind === "round_ended"|"round_stalled"|"game_ended"`,
   `data.view.phase === "round_over" || data.view.phase === "finished"`,
   `scores: view.scores.map`, `blitzer: blitzer`), absent-token asserts for `roundBlitzer` /
   `details.blitzer` added, header exact-text/absent asserts kept, and the sync test is now
   `#[test]` (was async). Test-first: updated tests failed before the fixes (3 replay tests +
   web_pages highlight test), pass after.
7. **Spec annotation (done, docs-only).** One line appended to the stale header bullet in
   `.scratch/web-monitor-replay/spec.md` Pages section marking it — and the SSE "updates the
   header" line — superseded by ticket 09.

**Verification (exact commands, round 1):**
- `cargo test -p dutch-blitz-server --lib replay::` — 50 passed (was 47 passed + 3 failed pre-fix).
- `cargo test -p dutch-blitz-server --test replays` — 12 passed.
- `cargo test -p dutch-blitz-server --test web_pages viewer_header_and_scorecard_winner_highlights` — pass.
- `node --check crates/server/src/web/viewer.js` — OK.
- `cargo fmt --all --check` — exit 0.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- `cargo test --workspace` — exit 0; 48 suites `test result: ok`, 0 failures anywhere
  (only pre-existing ignored fixture-generation tests).
- `graphify update .` run after changes.


### Additional changes (2026-12-14)

Pre-acceptance additions implemented 2026-12-14 (still uncommitted; Status stays
`ready-for-agent`; the "Additional changes requested" and Review findings sections are
untouched — its checkboxes are left unticked per instruction, verified here instead).
Per-item dispositions:

1. **Scorecard bottom summary removed (done).** Deleted the `.current-round` summary div
   creation at the end of `renderScorecard` in `viewer.js` and the `.current-round` rule in
   `app.css`. Table/panels unchanged otherwise.
2. **Connected indicator in header (done).** Header restructured to
   `<span id="header-title">Dutch Blitz Game Monitor</span>` + Back anchor. `setStatus`:
   `text === "connected"` -> title span `Dutch Blitz Game Monitor (Connected)` and status
   line cleared; any other status -> plain title and status line shows the text as before.
   Only the span is ever written, so the Back link survives. All call sites checked:
   `connecting` (openStream), `connected` (onopen, suppressed once complete),
   `disconnected` (onerror, play/pause close), `replay complete` (end + onerror-complete) —
   each transitions title+status consistently in both modes.
3. **Back link (done).** `<a href="/monitor/" class="back-link">Back</a>` inside the shared
   header (both live and replay), upper right via `#header { display: flex;
   justify-content: space-between; align-items: baseline; }`; small `.back-link` rule. No
   inline styles.
4. **Horizontal rules (done).** `pileRule()` helper (`<hr class="pile-rule">`) inserted
   immediately before each section label (Post, Blitz, Wood + Hand) in the panel builder;
   CSS `.player-panel hr.pile-rule` (1px `#ddd` top border, modest margins).
5. **Waiting placeholders (done).** Phase-string finding: `GamePhase` serde is snake_case —
   `waiting`, `ready`, `in_progress`, `round_over`, `finished` — matching the viewer's
   existing `"round_over"`/`"finished"` comparisons. Waiting gate is
   `view.phase === "waiting" || view.phase === "ready"`. Panel construction was extracted
   into `buildPlayerPanel(view, p)`; placeholders reuse it with a synthetic
   joined-but-not-dealt player (`name: "Waiting…"`, null player_id so `findScore` yields an
   empty total, zero counts, no cards). Post-pile count is derived from the first joined
   player's `post_piles.length` (joined-not-dealt players render
   `vec![empty; post_pile_count]` server-side), defaulting to 3 when nobody has joined.
   Padding is to 4 total during waiting only (`i < 4` loop from joined count); required
   count is NOT in `PublicGameView` — no protocol field added, per lead decision. In
   `ready` the roster is already full so zero placeholders append; from `in_progress` on,
   joined players only, as today. Replay frames (in-progress+) naturally show none.
6. **Tests (done, test-first).** `web_pages.rs`: header asserts updated to the title-span +
   Back-link structure (exact span text kept), `header-title` added to the DOM-hooks test,
   connected ternary asserted as a full expression, `current-round` absence asserted in
   both JS and CSS, exactly 3 `appendChild(pileRule())` sites + `createElement("hr")` +
   CSS class asserted, waiting gate expression + `i < 4` + `Waiting…` asserted, header
   flex CSS asserted. Red first: 2 tests failed pre-change (highlight test + DOM hooks),
   pass after.

**Verification (exact commands, this round):**
- `cargo test -p dutch-blitz-server --test web_pages` — 14 passed.
- `node --check crates/server/src/web/viewer.js` — OK.
- `cargo fmt --all --check` — exit 0.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- `cargo test --workspace` — exit 0; 48 suites `test result: ok`, 0 failures anywhere
  (only pre-existing ignored fixture-generation tests).
- `graphify update .` run after changes.

Files changed this round: `crates/server/src/web/viewer.html`, `viewer.js`, `app.css`,
`crates/server/tests/web_pages.rs`, plus this comment. No Rust/server logic changed.


### Additional-changes round 1 fixes

Implemented 2026-12-14 (still uncommitted; Status stays `ready-for-agent`; no findings
section modified). Per-item dispositions:

4. **Placeholder gate narrowed to `waiting` only (done).** Gate is now
   `view.phase === "waiting"`; the `ready` alternative is removed. Code comment rewritten:
   `ready`'s roster is full at the *configured* count so no padding is needed there, and
   during waiting the pad-to-4 phantom seats for <4-player games are an accepted trade-off
   (required count not in `PublicGameView`). **Errata:** the earlier "Additional changes"
   comment above claimed ready appends zero placeholders — that is true only for 4-player
   games; for 2/3-player games the old gate padded phantom seats in `ready` that vanished
   at `in_progress`, recreating the layout shift. Corrected here and in the code comment.
5. **buildPlayerPanel hardening (done).** Explicit guard
   `p && p.player_id != null ? findScore(view, p.player_id) : null`; subset-read invariant
   commented (builder reads a PlayerView subset; `player_id` may be null for placeholders).
   Post-pile count now scans joined players for the first with a non-empty `post_piles`
   array, else defaults to 3 (empty-lobby edge self-corrects on first join).
6. **setStatus cleanup (done).** Single `var isConnected = text === "connected";` and one
   `TITLE` const used for both title forms (`isConnected ? TITLE + " (Connected)" : TITLE`);
   status clearing uses the same predicate. `#header` CSS gains `gap: 0.75rem; flex-wrap: wrap;`.
7. **Tests strengthened (done, test-first).** `web_pages.rs` now asserts: full
   status-clearing expression (`statusEl.textContent = isConnected ? "" : text`), TITLE /
   isConnected forms, full loop bound `for (var i = view.players.length; i < 4; i++)`,
   pile-count derivation (`Array.isArray(joined.post_piles) && joined.post_piles.length > 0`,
   `pileCount = joined.post_piles.length`), explicit score-guard expression,
   `buildPlayerPanel(view, {` placeholder-reuse token, absence of `=== "ready"`, and one
   contiguous `#header { ... }` rule assert covering flex/space-between/baseline/gap/wrap
   together. Red first: highlight test failed pre-change ("missing var TITLE..."), passes after.

**Verification (exact commands, this round):**
- `cargo test -p dutch-blitz-server --test web_pages viewer_header_and_scorecard_winner_highlights` — pass.
- `node --check crates/server/src/web/viewer.js` — OK.
- `cargo fmt --all --check` — exit 0.
- `cargo clippy --workspace --all-targets -- -D warnings` — clean.
- `cargo test --workspace` — exit 0; 48 suites `test result: ok`, 0 failures anywhere
  (only pre-existing ignored fixture-generation tests).
- `graphify update .` run after changes.

Files changed this round: `crates/server/src/web/viewer.js`, `app.css`,
`crates/server/tests/web_pages.rs`, plus this comment. No Rust/server logic changed.

## Review findings

Three parallel reviews (Rusty: AC1/AC3–AC7 MET, AC2 PARTIAL via capture path; architecture: no
blocking bug, authority/testability mediums; researcher: FIT WITH MINOR GAPS). Aggregated with
dispositions.

### Adjudicated by lead

1. **Blitzer authority moves server-side (round 1).** The client's view-over-details preference is
   correct today but hides a server contract defect: replay synthesizes `details.blitzer` from the
   terminal record for *every* round (final game's blitzer, else actor fallback), which is wrong
   for non-final rounds and stall rounds. Fix in frame builder: synthesized `round_ended`
   `details.blitzer` equals the frame view's blitzer (terminal heuristic, if retained for
   under-recorded collectors, scoped to the final round only); update the enshrined conflict-test
   expectations. Then DELETE the client fallback branch entirely — single source: `view.blitzer`.
2. **Snapshot backfill in scope (round 1, small).** Snapshot handler records the current round when
   phase is `round_over`/`finished` (with its blitzer), so late joiners/reconnects get that round's
   row+highlight. Earlier rounds remain unavailable (pre-existing, fail-safe missing-not-wrong).
3. **Token tests alone insufficient for gating logic.** Round 1 adds server frame-contract tests
   (blitz -> view.blitzer Some + details match; stall RoundOver -> view.blitzer null + details
   null; final frame -> Finished + winner ids) and strengthens asset asserts to full expressions.
   No JS harness (disproportionate; noted honestly).

### Sent back to coder (round 1)

4. Server fix per adjudication 1 (`crates/server/src/replay.rs` frame builder + tests at :2149+):
   `details.blitzer` := frame view blitzer for synthesized round_ended frames (stall -> null, no
   actor fallback); final-round terminal heuristic only if still needed for under-recorded data —
   justify in code comment or drop. Update "terminal record is authoritative" comment/tests.
5. Client cleanup (`viewer.js`): delete `details.blitzer` fallback branch + stale comment; fold
   blitzer into the completed-round entry (`roundHistory[r] = {scores, blitzer}`) instead of the
   parallel `roundBlitzer` map (atomic lifecycle, restart/snapshot trivially consistent); snapshot
   backfill per adjudication 2 (record when phase round_over/finished, same same-round guard).
6. Tests: full-expression asserts (`view.phase === "finished"`, round-match comparison,
   `kind === "round_ended"`), frame-contract cases per adjudication 3, `#[test]` not async for the
   sync asset test. Keep header exact-text/absent-token asserts.
7. Spec annotation: one line in `.scratch/web-monitor-replay/spec.md` marking the header lines
   superseded by ticket 09 (docs-only), so future readers are not misled.

### Carried / deferred

- Seek/scrub stale-state: no seek exists today (play/pause/speed/restart only); if seek lands,
  truncate folded round entries by round. Noted in code comment if trivial.
- Server-carried round history in snapshot/view (would fix late-joiner backfill fully) — beyond
  this ticket; snapshot backfill above covers the just-ended round only.

## Additional changes requested 2026-12-14 (pre-acceptance)

Owner-requested additions to this ticket after the first demo. Ticket reopened
(`ready-for-agent`); implement and re-demo together with the original scope.

1. **Remove scorecard bottom summary.** Delete the current-round summary div rendered under the
   scorecard table (`Round N name: score ...` duplicates table/panel data), including its CSS.
2. **Connected indicator in header.** Status values today are `connecting` / `connected` /
   `disconnected` / `replay complete` — connected is NOT the only option, so per owner rule it
   moves: when status is connected, the header title reads
   `Dutch Blitz Game Monitor (Connected)` and the status line is cleared; other statuses
   (`connecting`, `disconnected`, `replay complete`) keep rendering in the status line as today
   with the plain header title. Header must keep working with the Back link (item 3) — structure
   header as title span + Back anchor (JS updates only the title span text).
3. **Back link.** Upper-right of the header: a `Back` link to `/monitor/` (active games view).
   Flex layout via CSS class; no inline styles. Present in both live and replay modes.
4. **Horizontal rules in player cards.** Insert an `<hr>` (styled via CSS class) immediately
   before each pile-section label in every player panel (Post, Blitz, Wood + Hand), including
   placeholder panels (item 5) for a consistent structure.
5. **Waiting placeholders.** While the game is waiting to start (pre-game phases, before
   `InProgress`), pad player panels to four total: joined players render normally; missing seats
   render placeholder panels mirroring the real structure (player-head plus Post/Blitz/Wood+Hand
   sections with the new rules, zero/empty counts, no cards) so layout does not shift as players
   join/start. Placeholders disappear once the game is in progress (joined players only, as
   today). Required-player count is not exposed in `PublicGameView`; pad to 4 seats (standard
   Dutch Blitz) during waiting phases only.

### Additional acceptance criteria

- [ ] No current-round summary div under the scorecard (element and `.current-round` CSS gone).
- [ ] Connected state shows `Dutch Blitz Game Monitor (Connected)` in the header title and an
      empty status line; `connecting`/`disconnected`/`replay complete` still show in the status
      line with the plain title.
- [ ] Header contains a `Back` link (upper right) to `/monitor/` in live and replay modes.
- [ ] Each player panel (joined and placeholder) shows an `<hr>` before each of the Post, Blitz,
      and Wood + Hand labels.
- [ ] In waiting/pre-game phases exactly four player panels render (joined + placeholders);
      placeholders vanish once in progress; layout structure matches real panels.
- [ ] Existing ticket-09 criteria and gates still pass (fmt/clippy/workspace tests, node check).

## Review findings (additional changes round)

Three parallel reviews (Rusty: additional ACs MET except waiting PARTIAL; architecture: no
blocking findings; researcher: FIT accept-ready). Aggregated with dispositions.

### Adjudicated by lead

1. **Placeholder gate: `waiting` only (drop `ready`).** In `ready` the roster is full at the
   *configured* count, so padding to 4 shows phantom seats for 2/3-player games that then vanish
   at `in_progress` — recreating the shift placeholders prevent. Gate on `waiting` only: during
   waiting, pad-to-4 phantom seats for <4-player games remain an accepted trade-off (required
   count not exposed in `PublicGameView`; exposing it is disproportionate here), recorded honestly.
   Correct the earlier comment claim that `ready` appends zero placeholders (true only for 4p).
2. **Post-pile count derivation**: scan for first joined player with non-empty `post_piles`, else
   default 3 (empty-lobby 2p edge self-corrects on first join; accepted).
3. **Token tests strengthened, still no JS harness** (proportionate; noted honestly).

### Sent back to coder (round 1 of additions)

4. Gate placeholders on `phase === "waiting"` only (remove `ready`); update code comment + ticket
   errata note correcting the ready claim; update tests asserting the old gate expression.
5. `buildPlayerPanel`: explicit null guard for score lookup (`p.player_id != null ? findScore : null`);
   comment the subset-read invariant incl. null placeholder id. Pile-count scan per adjudication 2.
6. `setStatus`: single `isConnected` + `TITLE` const (one predicate/literal); `#header` CSS gains
   `gap: 0.75rem; flex-wrap: wrap;`.
7. Tests: full-expression asserts for status-clearing branch, loop bound
   `for (var i = view.players.length; i < 4; i++)`, pile-count derivation, `buildPlayerPanel` reuse
   for placeholders; contiguous `#header { ... }` rule assert (tokens exist elsewhere in sheet).

### Carried / deferred

- Expose required player/post-pile counts in `PublicGameView` (kills phantom-seat trade-off) —
  disproportionate protocol change for this ticket; future option.
- Seek/scrub truncation of folded round entries (unchanged from round-1 carried list).

## Delivery

Commit `dbbbdb29a9f46d600c2f7b0398bfe07e4b5809e9` on `work/web-monitor-replay` — "Simplify monitor header and highlight winners (ticket 09)".

Demo summary (accepted 2026-12-14): header/title exactly "Dutch Blitz Game Monitor" with Back link upper-right and "(Connected)" in-header state (other statuses in status line); blitzer-only green round highlights + Finished-only totals winner highlights (server details.blitzer aligned to frame view, client fallback deleted); scorecard bottom summary removed; hr.pile-rule before Post/Blitz/Wood+Hand labels; waiting-only placeholders pad to four panels. Workspace fmt/clippy/test green, node --check OK. Review findings (two rounds) dispositioned above.

Status: ready-for-demo
