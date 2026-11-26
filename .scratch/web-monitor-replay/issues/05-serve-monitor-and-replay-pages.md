# 05: Serve the monitor and replay pages

**What to build:** One embedded viewer page that works for live games and replayed games, plus run/game browse pages, all served by the existing Axum server with a strict CSP.

**Blocked by:** 02: Add the replay catalog, resolver, and frame builder; 03: Stream live game activity over SSE; 04: Stream paced replay activity over SSE.

**Status:** ready-for-demo

- [x] `crates/server/src/web/` holds `viewer.html`, `browse.html`, `app.css`, `viewer.js`, and `browse.js`, embedded with `include_str!`.
- [x] `/monitor/{game_id}` and `/replay/{run}/{index}` serve the same `viewer.html`; the page derives its mode from `location.pathname` and opens `/v1/games/{id}/events` or `/v1/replays/{run}/{index}/events`.
- [x] The viewer renders a header (identifier, round, phase, per-player scores), a scrolling activity list, and a connection/status indicator.
- [x] Live mode updates the header when an activity event carries `view`, appends events in `seq` order, and ignores duplicates caused by snapshot/history overlap.
- [x] Replay mode shows play/pause, speed 0.5×/1×/2×, and restart. Play/pause and speed changes close the stream and reopen it with `?after=<last id>&speed=<value>`. Restart reopens with no `after`.
- [x] On `end` the page closes the stream, shows "replay complete", and does not loop. A `204` on reconnect leaves the page in the complete state.
- [x] Event summaries are written with `textContent`; no event data is inserted as HTML.
- [x] `/replay` lists runs and `/replay/{run}` lists games from the JSON endpoints, linking each game to `/replay/{run}/{index}` and showing available size, step count, and winner.
- [x] `/static/style.css` and `/static/*.js` are served with the correct content types; unknown assets return the normal 404 envelope.
- [x] HTML and static responses set `Content-Security-Policy: default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; frame-ancestors 'none'`, plus `X-Content-Type-Options: nosniff`.
- [x] No inline `<script>` or `style` attributes are required by the pages.
- [x] Tests assert page routes return HTML with the CSP header, static assets return 200, unknown assets return 404, and the pages contain no game-specific data.
- [x] Formatting, lint, and workspace tests pass.

## Review findings

Aggregated from parallel reviews (Rusty code quality + spec conformance, codebase-design architecture, requirement fitness). The pages and assets exist and all three reviews agree the HTTP-route seams are right, but several spec-level and test-strength gaps remain. Dispositions are recorded per finding.

- **W1 — High, open for fix round 1.** A `204` received on reconnect without a prior `end` leaves the viewer "disconnected" instead of "replay complete": `viewer.js` only sets `totalSteps` from `end`, so the completion guard at `onerror` cannot fire (Rusty spec, requirement fitness criterion 6). Disposition: track whether the current `EventSource` ever fired `onopen`; in replay mode, a reconnect that errors before opening and has `after > 0` is treated as complete.
- **W2 — Medium, open for fix round 1.** Spec line 126 requires replay controls hidden in live mode, but `app.css:6` `#controls { display: flex }` overrides the UA `[hidden]` rule while `viewer.js:139` only sets `hidden = true`. Disposition: add `#controls[hidden] { display: none; }`.
- **W3 — Medium, open for fix round 1.** Library code uses six `.expect(...)` header parses (`web/mod.rs:70-97`) on the request path. Disposition: build headers with infallible `HeaderValue::from_static` / `HeaderName::from_static`, and collapse the duplicated security-header triple in `html` and `asset_response` into one helper.
- **W4 — Medium, open for fix round 1.** `replay_page` and `browse_games_page` serve 200 for paths the JSON API rejects (`/replay/demo/not-a-number`, traversal), and tests do not check it. Disposition: expose the existing run-name validator crate-internally, parse the index as `u32`, return `invalid_replay_ref` for malformed refs, and pin with a test. No file I/O on page routes.
- **W5 — Medium, open for fix round 1.** Tests under-assert: parity test compares bodies without status/headers; CSP/nosniff checked only on monitor page and CSS; no `<style>` block or `on*=` inline handler check; no assertions for the DOM ids the JS consumes; leak tokens do not match the fixture. Disposition: parameterize one security-header helper over all four page routes and three assets, assert status/CSP/nosniff before body equality, assert required ids, check lowercased markup for `<style`/`on*=` attributes, and compare bodies with the embedded assets exactly.
- **W6 — Medium, open for fix round 1.** `browse.js:34` builds game links without `encodeURIComponent(run)`, unlike the run links, so reserved characters break navigation. Disposition: encode the run (and index) in the href.
- **W7 — Low, open for fix round 1.** Restart clears `seen`/`lastId` but leaves the old activity list entries in place. Disposition: clear the list on restart.
- **W8 — Low, deferred.** Asset constants are `pub` with no external consumer, page handlers return `Result` when infallible, and `let _ = parse_game_id(...)` obscures validation-only intent. Non-blocking; keep the constants public for the exact-equality test and revisit in a later cleanup.
- **W9 — Low, deferred.** Route shape is duplicated between Rust `app.rs` and `viewer.js` regexes; the ticket explicitly requires pathname inference, so this is an accepted tradeoff. The sticky `Last-Event-ID` browser caveat after restart is browser-dependent and needs a manual check (ticket 06).
- **W10 — Info, resolved.** Independent gate run after implementation: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test` all pass (391 passed, 0 failed, 5 intentional ignores; `web_pages` 9 tests). README/DESIGN still describe the monitor as unimplemented — that is ticket 06's scope, not a ticket 05 gap.

### Fix round 1 verification

- **W1a — Medium, fixed in fix round 2.** The `opened`/`streamAfter` guard handled manual reopens but not `EventSource`'s automatic reconnect (same object, `Last-Event-ID`, `streamAfter == 0`). Fix: an `awaitingReconnect` flag is set when an opened stream errors and cleared by `onopen`; `onerror` computes completion before mutating flags, so a second error before any successful open in replay mode reaches "replay complete" on a 204 without looping. The caveat that two consecutive network failures can be classified complete is documented in `viewer.js`.
- **W5a — Low, fixed in fix round 2.** Static asset bodies are now captured and asserted equal to the embedded `APP_CSS`/`VIEWER_JS`/`BROWSE_JS` constants in addition to status/header checks.
- **W11 — Info, carried into demo.** Zero-frame replay whose first request returns 204 without `after` shows "disconnected" rather than "replay complete"; duplicated index parsing between `web` and `replay_stream`, validation split across modules, the lack of a JS test harness for the 204 state machine, and a slightly imprecise false-completion caveat comment are accepted low-level notes. The browser scenario should be checked manually in ticket 06. Architecture and requirement-fitness verification found no other code-level gaps.

### Final verification (after round 2; no further fix round per process limit)

- All 13 criteria are met. Final W1a verification confirmed the automatic-reconnect 204 path reaches "replay complete" without a loop, `onopen` clears the awaiting state, and the `end`/manual-reopen/restart paths still work. W5a confirmed static bodies equal the embedded constants. No blocking acceptance gap remains.
- **Gates:** `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and plain `cargo test` all pass — 394 passed, 0 failed, 5 intentional ignores; server `tests/web_pages.rs` 12 passed.

## Delivery

- Commit: `6ae90f077be63e0192ab2dd0f49dd802accf9c4e` — `Implement ticket 05: serve monitor and replay viewer pages`. The commit body carries the accepted demo text verbatim (goal, work done, review dispositions, manual test steps). Exactly 11 ticket-05 files were staged; the post-commit Delivery edits to tickets 01–04, `docs/agents/triage-labels.md`, and ticket 06 remain uncommitted.
- Demo summary (accepted): one embedded viewer page serves live and replay modes from the pathname, with header/status/activity rendering via `textContent`, seq dedupe, replay play/pause/speed/restart using `?after`/`speed`, `end` and automatic-reconnect 204 completion, browse pages backed by the JSON endpoints, exact CSP/nosniff on HTML and assets, and a 404 envelope for unknown assets. All 13 criteria met; gates green (394 passed, 0 failed, 5 intentional ignores; 12 web-page tests). Review dispositions: W1–W7 and W1a/W5a fixed in two rounds; W8/W9/W10/W11 deferred or carried as non-blocking notes (JS 204 state machine has no automated harness, caveat comment precision, zero-frame replay status, browser sticky-Last-Event-ID check queued for ticket 06). No blocking acceptance gaps.
