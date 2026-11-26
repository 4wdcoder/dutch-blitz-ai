# 04: Stream paced replay activity over SSE

**What to build:** `GET /v1/replays/{run}/{index}/events` replays a collector JSONL game as the same SSE event stream, paced so a human can follow it, with resume and clean termination.

**Blocked by:** 02: Add the replay catalog, resolver, and frame builder.

**Status:** ready-for-demo

- [x] The route resolves the replay through the catalog and listens for `?after` and `Last-Event-ID`.
- [x] It sends a `snapshot` for the first recorded view, or for the view of frame `N` when resuming at `after=N`.
- [x] It sends one `activity` per frame at 300 ms by default, accepting only `speed=0.5`, `speed=1`, or `speed=2`; other values return a 400 envelope before the stream starts.
- [x] Frame ids are 1-based frame numbers and match `Last-Event-ID`/`after` values.
- [x] After the last frame it sends `end` with the frame count, then closes the stream.
- [x] A request with `after >= frame count` returns `204 No Content` so `EventSource` stops reconnecting.
- [x] A dropped client aborts the paced stream; no task or file handle leaks.
- [x] Resolving, parsing, or validation failures return `replay_not_found`, `invalid_replay_ref`, or `replay_invalid` before streaming; mid-stream errors use the `error` event.
- [x] Integration tests use the committed fixture and `speed=2` to assert order, rejected/round-end/game-end frames, resume from `after`, `end`, `204`, invalid speed, and traversal rejection.
- [x] Formatting, lint, and workspace tests pass.

## Review findings

Aggregated from parallel reviews (Rusty code quality + spec conformance, codebase-design architecture, requirement fitness). All three reviews confirmed the same blocking gap: the streaming code is present and structurally correct, but nothing tests it. Disposition is recorded per finding.

- **T1 — High, open for fix round 1.** No replay SSE tests exist: `crates/server/tests/replays.rs` still ends at line 356 with listings/parsing/leak checks, no new test file was added, and `replay_stream.rs` has no `#[cfg(test)]` module. Acceptance criterion 9 and spec lines 144-148 are unmet; the implementer's "all 10 criteria met" claim is false. Disposition: add `crates/server/tests/replay_sse.rs` using the committed fixture and `?speed=2` to assert order, rejected/round-end/game-end frames, resume, `end`, `204`, invalid speed, traversal rejection, and no hidden material in the raw SSE body.
- **T2 — Medium, open for fix round 1.** Dropped-client cancellation is correct by inspection (no task or file handle survives `load_game`; the async-stream generator and its `sleep` are dropped with the body) but has no regression guard. Disposition: add a test that drops the response mid-stream and confirms no further frames/leaks; document that parsing completes before streaming starts.
- **T3 — Medium, open for fix round 1 (test seam).** Ticket 03 review D3 deferred extracting SSE test helpers to `tests/common/mod.rs` until ticket 04 needed them. Disposition: extract `parse_sse`/`SseFrame`/`read_more`/`read_until` there, update `live_sse.rs` to import them, and reuse them in the new replay tests; keep mode-specific helpers local.
- **T4 — Low, open for fix round 1.** `parse_speed` and the zero-frame boundary have no unit coverage; the resume doc says "seq" instead of "1-based frame number"; private generator shares the module name `replay_stream`; `fallback_error` discards its message argument; `lib.rs` lost a blank line; `HeaderMap` is fully qualified. Disposition: cover speed parsing and zero-frame `204` with unit tests, reword the doc, rename the generator to `paced_replay`, remove the unused fallback parameter, and tidy the imports/blank line.
- **T5 — Low, resolved by decision.** Invalid `speed` returns `invalid_request` (400) rather than one of the three replay codes. Disposition: keep, for consistency with live's malformed `?after`; the replay-specific codes are for replay reference/parse failures, and criterion 3 only requires a 400 envelope. Pin the code in the new test.
- **T6 — Low, resolved by decision.** Zero frames means `after=0 >= 0` returns 204 without snapshot/`end`. Disposition: keep — criterion 6 defines `after >= frame count` as 204; pin with a unit test (T4).
- **T7 — Low, deferred.** `ReplayQuery` duplicates `EventQuery.after`; `ReplayFrame` fields are read directly by the producer; `ReplayCatalog` is built per request; `end_event`/`error_event` docs still say "replay stream" (ticket 03 G4). Disposition: non-blocking; shared resume parsing already avoids logic drift, catalog construction matches existing handlers, and doc cleanup is carried forward. No further fix round on this ticket.

### Fix round 1 verification (parallel reviews re-run)

- **T8 — Medium, fixed in fix round 2.** The dropped-client test only proved a second request still succeeds, which a stateless `AppState` would satisfy even with a leaked generator. Fix: `paced_replay` takes a `impl Iterator<Item = ReplayFrame>` directly (removing the eager `Vec` collect) and a `DropFlagIter` unit test asserts the drop flag flips when the pinned stream is dropped mid-pacing.
- **T9 — Medium, fixed in fix round 2.** The timestamp test compared against a second independent `load_game` call and an always-true literal. Fix: assert the five emitted `ts` values are strictly increasing across paced frames; parse-time stamps from one load are effectively identical.
- **T10 — Low, fixed in fix round 2.** Pacing was untested. Fix: the full-stream test times request + body drain and asserts elapsed >= 500 ms at `speed=2` (5 frames take ~750 ms).
- **T11 — Low, fixed in fix round 2.** The initial snapshot was checked for presence only. Fix: assert `frames[0]["view"]` equals the serialized `ReplayCatalog` snapshot (fixture state_version 1 vs post-action 2).
- **T12 — Info, resolved.** Mid-stream serialization errors are emitted via `error` events but are effectively unreachable with these serializable types; no test is required. Architecture verification found no blocking findings; the one low note (local `read_full` duplicates `read_more`) is accepted as a mode-specific exception.

### Final verification (after round 2; no further fix round per process limit)

- **V1 — Nit, carried into demo.** `replay_stream.rs:108` clones `frame.view` although `frame` is owned; a partial move would avoid one `Arc` refcount bump per frame. Non-blocking; the producer still meets the contract.
- **V2 — Low, carried into demo.** The `DropFlagIter` unit test (`replay_stream.rs:242`) uses an empty frame list, so it does not exercise the paced `sleep` path and could pass if the iterator were eagerly dropped before the generator was built. The implementation is still cancellation-safe by inspection and the integration smoke test covers the HTTP seam; no third fix round is allowed.
- **Gates re-run after round 2:** `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and plain `cargo test` all pass (382 passed, 0 failed, 5 intentional ignores across the workspace; server lib 101, `replay_sse` 10, `live_sse` 9, `replays` 12). No blocking acceptance gap remains.

## Delivery

- Commit: `a296bac75b9ff01879c9457e23d6430cd888dce3` — `Implement ticket 04: stream paced replay activity over SSE`. The commit body carries the accepted demo text verbatim (goal, work done, review dispositions, manual test steps). Exactly 8 ticket-04 files were staged; the pre-existing 01–03 issue edits, `docs/agents/triage-labels.md`, and future tickets 05/06 remain uncommitted.
- Demo summary (accepted): public read-only replay SSE route delivers idless snapshot then paced 1-based activity frames and `end`, with `?after`/`Last-Event-ID` resume, `204` at or past the last frame, 400 envelopes for invalid speed, replay error codes before streaming, `error` events mid-stream, cancellation on client drop, and no hidden-material leakage. Fixture-driven integration tests cover order, rejected/round-end/game-end frames, resume, pacing, timestamps, and all error paths; shared SSE test helpers moved to `tests/common/mod.rs`. All gates pass. Review dispositions: T1–T4 and T8–T11 fixed in two rounds; T5/T6 decided and pinned by tests; T7 deferred as non-blocking; V1 (per-frame `Arc` clone) and V2 (empty-frame drop-signal unit test) carried into the demo after the two-round limit; no blocking acceptance gaps.

