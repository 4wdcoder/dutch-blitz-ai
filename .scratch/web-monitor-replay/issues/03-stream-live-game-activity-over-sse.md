# 03: Stream live game activity over SSE

**What to build:** `GET /v1/games/{game_id}/events` streams a snapshot and then live activity events, with reconnect support, so a browser can watch a game without polling.

**Blocked by:** 01: Extract shared activity descriptions and SSE payload types.

**Status:** ready-for-demo

- [x] The route returns `text/event-stream` and is public and read-only.
- [x] On connect the handler subscribes to the game's broadcast channel **before** reading the current view and activity ring.
- [x] It sends a `snapshot` event containing the current `PublicGameView` and no `id`.
- [x] It then sends ring events with `seq` greater than the client's last id (from `Last-Event-ID` or `?after=`), followed by live events, deduplicating by `seq`.
- [x] Activity events use the shared `ActivityPayload { event, view }` envelope; the view is the latest public view at send time.
- [x] A lagged broadcast receiver triggers a fresh `snapshot` and continues rather than ending the stream.
- [x] A 15-second keep-alive comment is configured.
- [x] An unknown game returns the normal `game_not_found` 404 envelope before any stream starts.
- [x] Tests read the SSE body and assert the snapshot arrives first, a submitted action then appears as activity, `Last-Event-ID`/`after` replays a missed ring event, and no hidden card ids are present.
- [x] Formatting, lint, and workspace tests pass.

## Review findings

Aggregated from parallel reviews (Rusty code quality + spec conformance, codebase-design architecture, requirement fitness). Disposition is recorded per finding; this section is updated as reviews return.

- **C1 — Low, open for fix round 1.** SSE serialization helpers use `.expect(...)` in library code (`live.rs:158`, `:167`), so a future fallible serializer would panic the request task. Disposition: propagate `serde_json::Error` through the stream item type while moving framing into `sse.rs`.
- **C2 — Low, open for fix round 1.** `activity_event` clones an owned `ActivityEvent` on every frame (`live.rs:164`). Disposition: take the event/payload by value and preserve `seq` before the move.
- **C3 — Low, resolved by architecture review.** `LiveActivitySource` is private and makes subscribe-before-read deterministically testable (`live.rs:84`). Disposition: keep it; the competing test-only-trait concern is superseded by this justification.
- **C4 — Nit, open for fix round 1.** `async-stream`, `futures-util`, and `http-body-util` are pinned inline rather than in `[workspace.dependencies]` (`server/Cargo.toml:11`). Disposition: hoist versions to the workspace table.
- **D1 — Medium, open for fix round 1.** Shared SSE framing lives in `live.rs` (`KEEP_ALIVE_INTERVAL`, `with_keep_alive`, `snapshot_event`, `activity_event`, `last_event_id`), so ticket 04 would import from `live` or duplicate ~25 lines. Disposition: move framing/keep-alive/id/resume parsing into `sse.rs`, parameterize event ids, and leave source state machines in `live.rs` and later `replay.rs`.
- **D2 — Low, open for fix round 1.** Seq-dedupe logic is duplicated in the ring and live loops (`live.rs:131`, `:141`). Disposition: use one `should_emit(seq)` closure single-sourcing the invariant.
- **D3 — Low, deferred to ticket 04.** SSE test parsing helpers are locked in `live_sse.rs`. Disposition: extract to `tests/common/mod.rs` when replay SSE tests need them.
- **D4 — Low/Info, deferred to issue 06.** `RecvError::Closed` is unreachable while the stream owns `Arc<GameSlot>` (`live.rs:150`). Disposition: comment the branch during the framing move; revisit only if game shutdown/stream termination is added.
- **D5 — Low, superseded by F1.** Malformed `?after=` returns axum's plain-text 400 instead of the JSON envelope. Requirement-fitness review found this is an app-wide invariant, so it is in fix round 1 rather than deferred.
- **D6 — Info, resolved by architecture review.** See C3; keep the private source seam.
- **F1 — Low, open for fix round 1.** Malformed `?after=` bypasses the JSON error envelope (`live.rs:26` via `Query`). Disposition: accept `after: Option<String>` and parse in-handler through `ApiError::bad_request`, with a regression test.
- **F2 — Low, open for fix round 1.** `Last-Event-ID` silently wins over `?after=` (`live.rs:54`). Disposition: document the precedence in code and pin it with a test; both reconnect mechanisms remain supported.
- **F3 — Low, open for fix round 1.** "Read-only" has no direct test. Disposition: assert `POST /v1/games/{id}/events` returns the `method_not_allowed` envelope.
- **F4 — Low, open for fix round 1.** "View is latest at send time" is implemented but only weakly tested (`live_sse.rs:466`). Disposition: assert the submitted action's activity view `state_version` is strictly greater than the snapshot's.
- **F5 — Info, deferred.** A reconnect older than the 1024-event ring loses activity history silently after a fresh snapshot. Disposition: spec-accepted state recovery; note only, no marker in ticket 03.
- **F6 — Info, deferred.** `after` greater than the newest seq yields no ring replay. Disposition: document as "no replay" behavior; no error needed.

### Fix round 2 candidates (from second-pass reviews)

- **G1 — Low, fixed in final fix round 2.** `resume_after` now takes `(headers, after: Option<&str>)` (`sse.rs:66`); live passes its query string directly and ticket 04 can pass its own without a throwaway `EventQuery`.
- **G2 — Nit, fixed in final fix round 2.** `with_keep_alive(stream)` now uses `KEEP_ALIVE_INTERVAL`, with a `#[cfg(test)]` interval variant for the short test (`sse.rs:33`, `:42`).
- **G3 — Nit, fixed in final fix round 2.** `EventStream<S>` is aliased in `sse.rs:30` and used by the live handler (`live.rs:31`).
- **G4 — Nit, partially fixed, carried into demo.** The `after` doc is now mode-neutral, but `end_event`/`error_event` docs still say "replay stream" (`sse.rs:113`, `:115`, `:123`). Disposition: no further fix round; reword to durable semantics in a later cleanup.
- **H1 — Low, deferred to issue 06.** `?after=1&after=2` returns axum's plain-text 400 because duplicate keys are rejected at extraction time (`QueryRejection`) before in-handler parsing. Disposition: not reachable by `EventSource`, not an acceptance criterion; issue 06 should parse raw query pairs so every malformed cursor uses the JSON envelope.

### Final verification

Final fix round 2 was written by the implementation agent before its provider errored; a Rusty verification agent confirmed G1–G3 and the partial G4 state. `cargo clippy --workspace --all-targets -- -D warnings` passed cleanly; `cargo fmt --check` and `cargo test` passed at workspace root (the narrower `--all`/`--workspace` spellings were intermittently denied by shell permissions); server lib 97 tests and `live_sse` 9 tests passed. No `graphify-out/` directory exists in this checkout, so no graph rebuild was possible. All ten acceptance criteria remain met; G4 and H1 are non-blocking and carried into the demo.

## Delivery

- Commit: `250ac5c9e0e3047be486eda453ed5ba5093a25e1` — `Implement ticket 03: stream live game activity over SSE`.
- Demo summary (accepted): public read-only live SSE route delivered with subscribe-before-read ordering, idless snapshot, ring resume via `Last-Event-ID`/`after`, seq dedupe, lag recovery, latest public view per activity, 15-second keep-alive, and JSON error envelopes. Shared SSE framing moved to `sse.rs` for ticket 04 reuse; leak, read-only, precedence, malformed-cursor, and latest-view regressions pass. Review findings C1/C2/C4/D1/D2/F1–F4 and G1–G3 were resolved; G4 (docs) and H1 (duplicate `after`) are non-blocking carried notes. Manual check: run the server, open the events route for a live game, submit an action, and verify snapshot-first activity plus reconnect and 405 behavior. All gates pass; graph rebuild not applicable in this checkout.

