# 06: Document and harden monitor and replay

**What to build:** Finish the feature with user-facing documentation, a no-hidden-information check across every new surface, and a manual acceptance pass.

**Blocked by:** 05: Serve the monitor and replay pages.

**Status:** ready-for-demo

- [x] `README.md` removes SSE and the HTML monitor page from its deferred list and documents `--replay-root` / `DBZ_REPLAY_ROOT`.
- [x] The README API table lists the live events stream, replay listings, replay events stream, and page routes; the Monitoring and Replay sections describe the SSE envelope, pacing, resume behavior, and the `data/raw/<run>/<seed>-<index>.jsonl` source.
- [x] The README error-code table includes `replay_not_found`, `invalid_replay_ref`, and `replay_invalid`.
- [x] `DESIGN.md` §7 reflects the implemented SSE contract and monitor page and adds the replay routes, mapping, pacing, and public-only visibility. Existing future work (server JSONL logging, self-play trajectory replay) stays marked as not implemented.
- [x] A cross-surface test asserts that replay JSON, replay SSE, live SSE, and viewer HTML never contain hidden card ids or hidden-state fields.
- [x] Acceptance checks pass: live monitor shows actions as they are submitted; `/replay/smoke-001/0` plays at 300 ms and resumes after a forced disconnect; a replay at `after` past the end returns 204; traversal attempts return 400.
- [x] `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` pass.
- [x] The manual steps and their results are recorded under `## Comments` on this ticket.

## Comments

Manual acceptance pass performed on branch `work/web-monitor-replay` with the default replay root (`data/raw`, which contains the gitignored `smoke-001` run):

1. **Listings / smoke fixture present.** `curl -s http://127.0.0.1:8080/v1/replays` returned `[{"name":"smoke-001","seed":42,"games":20}]`; `curl -s http://127.0.0.1:8080/v1/replays/smoke-001` listed 20 games, first `{"index":0,"file":"42-0.jsonl","size":18494734,"steps":1143,"winner":"BOT1"}`.
2. **Paced replay at ~300 ms.** `curl -sN --max-time 3 http://127.0.0.1:8080/v1/replays/smoke-001/0/events` emitted `snapshot` then activities `id: 1..6` at `22:22:56.322`, `.625`, `.928`, `57.231`, `57.535`, `57.838` — intervals ≈303 ms; the stream continues to `end {"steps":1143}`.
3. **Resume after forced disconnect.** First stream (`--max-time 1.5`) ended at `id: 2`; reconnecting with `curl -H "Last-Event-ID: 2" ...` resumed at `id: 3`, not from frame 0.
4. **Past-end.** `curl -si 'http://127.0.0.1:8080/v1/replays/smoke-001/0/events?after=99999'` returned `HTTP/1.1 204 No Content`.
5. **Traversal.** `/v1/replays/..%2F..%2Fetc` and `/replay/..%2F..%2Fetc` both returned `400`.
6. **Live monitor.** Against the committed demo fixture root, a created/joined/started 2-player game produced `activity` type `action`, summary "Alice played Blue 1 to a Blue Dutch Pile", visible on `GET /v1/games/{game_id}/events` immediately after submission (supporting automated test: `live_sse::submitted_action_appears_as_public_activity`).
7. **Fixture note.** `data/raw/smoke-001` is gitignored; the committed fixture is `crates/server/tests/fixtures/replays/demo`. The smoke-001 manual checks above used the local `data/raw` root; a clean checkout should regenerate `smoke-001` or use `demo` with `--replay-root crates/server/tests/fixtures/replays`.

## Review findings

Aggregated from parallel reviews (Rusty code quality/spec, codebase-design architecture, requirement fitness) plus an independent gate run. No blocking acceptance gap remains in substance: criteria 1-7 are met; criterion 8 is satisfied by the `## Comments` section and the `smoke-001` manual pass above. Open items below are test-strength and stale-doc cleanups from Rusty.

- **R1 — Medium, fixed in fix round 1.** The test now reads `4242-0.jsonl` and asserts it contains `HIDDEN_CARD_ID` before replay assertions, so the leak checks are non-vacuous.
- **R2 — Medium, fixed in fix round 1.** The live setup reads `blitz_top.color` and uses it as `target_color`, so a changed deterministic deal no longer silently no-ops.
- **R3 — Low, fixed in fix round 1.** `tests/common/mod.rs` now explains why the `#[allow(dead_code)]` attributes are needed per integration-test binary; the allows are retained.
- **R4 — Low, fixed in fix round 1.** Replay JSON surface is now labelled "replay catalog JSON".
- **R5 — Medium, fixed in fix round 1.** Stale DESIGN lines were updated: no graphical-board exclusion, graphical viewer described, JSONL logging/self-play replay marked future/deferred per §8.
- **R6 — Low, fixed in fix round 1.** README now states `activity.id` is the activity seq in live mode or the 1-based frame number in replay.
- **R7 — Info, resolved.** Rusty's spec-section blockers (missing `## Comments`, missing `smoke-001` playback/resume) were resolved by the manual pass recorded above.
- **A1 — Low, fixed in fix round 1.** Stray blank placeholder removed from DESIGN §3.
- **A2 — Low, fixed in fix round 1.** README API table now includes `/static/{asset}`; DESIGN §10 now lists `DBZ_REPLAY_ROOT` / `--replay-root`.
- **A3 — Info, deferred.** Extracting duplicated leak helpers into `tests/common` and removing the `#[allow(dead_code)]` attributes are non-blocking maintainability items; R3's justification comment is the chosen resolution.

### Final verification

- One fix round used; R1-R6 and A1-A2 resolved. Rusty's final verification confirmed all eight dispositions and `## Comments`; no blocking acceptance gap remains.
- Carried into the demo as non-blocking notes: DESIGN.md:25 "AI player agent" wording, DESIGN.md:1228 present-tense JSONL line, and A3's helper duplication/dead-code allows.
- **Gates on the stabilized tree:** `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and plain `cargo test` all pass — 407 passed, 0 failed, 5 intentional ignores; `no_hidden_leaks` 1 test.

## Delivery

- Commit: `ac9756819ff87b162dc11b3557e8ffcfb508c3f9` — `Implement ticket 06: document and harden monitor and replay`. The commit body carries the accepted demo text (goal, work done, review dispositions, manual test steps). Exactly 5 ticket-06 files were staged; post-commit Delivery edits to tickets 01-05, 07, 08 and `docs/agents/triage-labels.md` remain uncommitted.
- Demo summary (accepted): README and DESIGN now describe the implemented live/replay SSE contract, monitor index, graphical viewer, replay source, pacing/resume, error codes, and deferred work; a cross-surface leak test covers replay catalog JSON, replay SSE, live SSE, and viewer HTML with real hidden ids. Manual acceptance passed: `smoke-001` listed and paced at ~303 ms, resume after forced disconnect at the next frame, `after=99999` returned 204, traversal returned 400, and live actions appeared immediately. All 8 criteria met; gates green (407 passed, 0 failed, 5 intentional ignores; `no_hidden_leaks` 1 test). One fix round resolved R1-R6 and A1-A2; two minor DESIGN wording nits and test-helper duplication carried forward as non-blocking notes.

