# 07: Monitor index of active games

**What to build:** A `/monitor/` landing page that lists the games currently on the server so a user can pick one to watch, backed by a read-only JSON listing endpoint.

**Blocked by:** 05: Serve the monitor and replay pages.

**Status:** ready-for-demo

- [x] `GameRegistry::list()` returns snapshots of all stored games without changing the behavior of `create`, `get`, or `get_slot`.
- [x] `GET /v1/games` returns a JSON array of active-game summaries, each with the game id, joined player count, required player count, and a status string; the route coexists with the existing `POST /v1/games`.
- [x] Finished games are excluded; `Waiting` and `Ready` map to `waiting`, and `InProgress` and `RoundOver` map to `playing`. The listing uses only public view data and performs no file I/O.
- [x] `crates/server/src/web/` holds new `monitor_index.html` and `monitor_index.js`, embedded with `include_str!` and exposed through the `/static/{asset}` allowlist with the existing content types.
- [x] Both `/monitor` and `/monitor/` serve the index page with the exact shared CSP and `X-Content-Type-Options: nosniff`.
- [x] The page fetches `/v1/games` on load and every 15 seconds unconditionally; each row links its id to `/monitor/{game_id}` and shows `joined / required` plus status; an empty list shows "No active games".
- [x] All rendered text uses `textContent`; no inline `<script>`, `style` attribute, or front-end dependency is introduced.
- [x] Tests assert the index routes and assets return the correct status/headers/bodies, the endpoint's phase mapping and count fields, exclusion of finished games, the empty case, and that the embedded page contains no game-specific data.
- [x] Formatting, lint, and workspace tests pass.

## Review findings

Aggregated from parallel reviews (Rusty code quality + spec, codebase-design architecture, requirement fitness). Functionality is complete but one acceptance test is missing and the JSON contract is wider than requested. Dispositions are recorded per finding.

- **R1 — High, open for fix round 1 (blocking).** No test asserts that the embedded index page contains no game-specific data: `tests/monitor_index.rs:170-184` checks only inline script/style. Disposition: assert the HTML body has no UUID pattern, player/card id, token, hidden field, or phase/count data; assert the JS body contains `"No active games"`, `15000`, and uses only `textContent` (no `innerHTML`).
- **R2 — Medium, open for fix round 1.** Endpoint-level phase mapping is only asserted for `Waiting`; `Ready`, `InProgress` and `RoundOver` are covered only by the pure-function unit test. Disposition: drive slots through the public HTTP API (join/start as in `tests/join_start.rs`) or other existing test helpers so the endpoint response asserts `waiting` for `Ready` and `playing` for `InProgress`/`RoundOver` where practical; keep the pure unit test too.
- **R3 — High, open for fix round 1.** `GameSummary` exposes 12 fields for a 4-value contract (`handlers.rs:406-419`): eight aliases duplicate `game_id`/`joined`/`required`, and the JS mirror chains (`monitor_index.js:7-19,33-34`) hide the real contract. Disposition: serialize exactly `game_id`, `joined`, `required`, `status`; update construction and the JS to read those names directly, removing `joinedOf`/`requiredOf` and the redundant null guards.
- **R4 — Low, open for fix round 1.** `/static/monitor.js` is an undocumented alias of `monitor_index.js` (`web/mod.rs:69`), and `lib.rs:30` re-exports `GameSummary`/`active_game_summary` with no external consumer. Disposition: remove the alias and the crate-root re-export; keep the symbols in the public `handlers` module.
- **R5 — Low, open for fix round 1.** Dead `let _ = GamePhase::Waiting;` with its unused import (`tests/monitor_index.rs:125,167`) and the stale duplicate `// finished game` comment (`:131`). Disposition: remove both.
- **R6 — Info, deferred.** Moving `GameSummary`/`active_game_summary` into `registry.rs`, extracting shared test scaffolding from `tests/web_pages.rs` and `tests/monitor_index.rs`, and the hand-built `PublicGameView` fixture are non-blocking cleanups. `spec.md`/`README.md` route tables do not list `/monitor` or `GET /v1/games` — that is ticket 06's documentation scope, not a ticket 07 gap.
- **R7 — Info, resolved.** Independent gate run after implementation: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test` all pass (403 passed, 0 failed, 5 intentional ignores; `tests/monitor_index.rs` 6 tests). The 405 envelope test moved from `/v1/games` to the still-POST-only `/v1/join` in `tests/api.rs`, which is correct now that `GET /v1/games` is valid.

### Fix round 1 verification

- All R1–R5 resolved. Requirement fitness reports 8 criteria MET by inspection with the gate run as the only pending item; architecture reports no new findings; Rusty reports no spec findings and confirms the no-game-data test is non-vacuous. Independent post-fix gates: `cargo fmt --check`, clippy `-D warnings`, and `cargo test` all pass — 405 passed, 0 failed, 5 intentional ignores; `tests/monitor_index.rs` 8 tests.
- **R8 — Low, fixed in fix round 2.** The endpoint phase test now asserts `StatusCode::OK` for both start-barrier participants, matching `tests/join_start.rs:247`; the discarded result is gone.
- **R9 — Info, deferred.** `RoundOver → playing` is covered by the pure unit test rather than the endpoint (reaching it needs a full played round; R2 allowed "where practical"); no explicit `Object.keys` absence assertion for extra JSON keys (guaranteed by the four-field struct); R6 cleanups remain out of scope.

### Final verification

- All three verification reviews report no blocking gap; Rusty's spec section explicitly states all 9 criteria are met, architecture found no new findings, and requirement fitness confirms 8 by inspection with the gate run pending. R8 was resolved in the final fix round; no further round is available or needed.
- **Gates:** `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and plain `cargo test` all pass — 405 passed, 0 failed, 5 intentional ignores; `tests/monitor_index.rs` 8 tests.

## Delivery

- Commit: `e8ca8a2fc1fa0fd4afbd26a0c3e1816db398bbc5` — `Implement ticket 07: monitor index of active games`. The commit body carries the accepted demo text (goal, work done, review dispositions, manual test steps). Exactly 9 ticket-07 files were staged; the post-commit Delivery edits to tickets 01–05, ticket 06, and `docs/agents/triage-labels.md` remain uncommitted.
- Demo summary (accepted): `/monitor` and `/monitor/` serve an embedded index page that fetches `GET /v1/games` on load and every 15 seconds, listing non-finished games with id links to `/monitor/{game_id}`, joined/required counts and waiting/playing status, and an empty state. The endpoint emits exactly four public fields, coexists with POST, and excludes finished games. All 9 criteria met; gates green (405 passed, 0 failed, 5 intentional ignores; 8 monitor-index tests). Review dispositions: R1–R5 fixed in round 1, R8 fixed in round 2; R6/R9 deferred as non-blocking; no blocking gaps.

