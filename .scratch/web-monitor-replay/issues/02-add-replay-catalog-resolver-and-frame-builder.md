# 02: Add the replay catalog, resolver, and frame builder

**What to build:** A read-only replay subsystem that discovers collector runs, resolves `/replay/{run}/{index}` to a JSONL file safely, parses it, and exposes run and game listings over JSON.

**Blocked by:** 01: Extract shared activity descriptions and SSE payload types.

**Status:** ready-for-demo

- [x] Runtime config gains `--replay-root` / `DBZ_REPLAY_ROOT`, defaulting to `data/raw`, without changing `ServerConfig::from_parts`; add a `with_replay_root` builder.
- [x] A new `crates/server/src/replay.rs` lists runs that contain a readable `manifest.json` and lists games for a run as `0..manifest.games` resolved to `<seed>-<index>.jsonl`.
- [x] Game listings include index, file name, size, and best-effort final step count and winner from a tail read of at most 64 KiB; missing tail data is omitted.
- [x] Path resolution rejects empty names, `.`/`..`, separators, absolute paths, and any canonicalized path outside the canonical replay root. Failures use `invalid_replay_ref` (400) or `replay_not_found` (404).
- [x] JSONL parsing runs in `spawn_blocking`, enforces a 128 MiB cap, skips unknown record kinds, and returns `replay_invalid` (422) for malformed input.
- [x] The frame builder materializes `ReplayData { snapshot, frames, game_end }`: accepted transitions become `action`, rejected transitions become `action_rejected` with `details.candidates`, a transition whose after-view phase is `round_over` becomes `round_ended` with `blitzer`, and the `game_end` record becomes `game_ended` with winner names.
- [x] Each frame records its public view and state version for header updates and resume.
- [x] Add `GET /v1/replays` and `GET /v1/replays/{run}` JSON endpoints; no SSE yet.
- [x] Add a small committed fixture run under `crates/server/tests/fixtures/replays/demo/` containing accepted, rejected, round-end, and game-end records.
- [x] Integration tests cover listings, traversal attempts, a missing run/index/manifest, malformed JSONL, and each frame mapping.
- [x] Formatting, lint, and workspace tests pass.

## Review findings

Aggregated from three parallel reviews (Rusty code quality + spec conformance, codebase-design architecture, requirement fitness). Open findings are going back to the implementation agent in one fix round; deferred findings have recorded dispositions.

- **A1 — Low, deferred to ticket 04.** `ReplayFrame.state_version` duplicates `event.state_version`; the frame view is always `observation_after`, while rejected frames intentionally use `observation_before.state_version` per spec lines 97–100. Disposition: keep the explicit field because the distinction is specified; ticket 04 must use `frame.state_version` for header/resume identity and `frame.view` for snapshots, not derive one from the other.
- **A2 / Q4 / F2 — Medium, open for fix round 1.** The terminal `game_ended` event is stored twice, and the real `game_end` path reuses `last_view` without applying `finished`, `scores`, or `blitzer`, so the fixture's final frame stays in `RoundOver`. Disposition: make `frames` the authoritative SSE sequence, apply terminal fields to the final frame's view, and keep `game_end` aligned with that frame while preserving the ticket's `ReplayData { snapshot, frames, game_end }` shape. Add an integration assertion that the final frame's phase is `Finished`.
- **A3 — Low, open for fix round 1.** Frame timestamps are stamped with `rfc3339_now()` during `spawn_blocking` parsing, while spec line 99 calls for synthetic emission time. Disposition: do not amend the spec; add a crate-visible replay emission seam that returns the frame's event with a fresh `ts` at send time, document that ticket 04 must use it, and cover it with a unit test that proves the stored parse-time `ts` is not reused.
- **A4 — Nit, deferred.** The `<seed>-<index>.jsonl` convention is duplicated in listing and resolution. Disposition: extract one private `game_file_name` helper in a later cleanup; no behavior issue.
- **A5 — Info, deferred.** The two crate-visible id-based description wrappers repeat `name_for_id`; typed identifiers were already deferred in ticket 01 F2. No action now.
- **A6 — Info, deferred.** `ActivityEvent` ownership still lives in `game.rs`, inherited from ticket 01 R4. No action in this ticket; avoid widening the import surface in tickets 03–05.
- **Q1 — Medium, open for fix round 1.** `list_runs`, `list_games`, and `resolve_game` perform canonicalize/read-dir/manifest/tail I/O directly in async handlers (`replay.rs:504`, `:231`). Disposition: move the catalog operations into `spawn_blocking` (or use `tokio::fs`) so unauthenticated listing requests cannot starve Tokio workers.
- **Q2 — Medium, open for fix round 1.** `for index in 0..manifest.games` trusts a file-controlled `u32` (`replay.rs:186`). Disposition: cap/validate `manifest.games` with `replay_invalid`, bound total bytes scanned per listing, and add a hostile-manifest test.
- **Q3 — Low, open for fix round 1.** Client-facing errors embed absolute paths and symlink targets (`replay.rs:256`, `:260`, `:333`, `:342`). Disposition: return only run/index identifiers or generic text; log full paths with `tracing` if needed for operations.
- **Q5 — Low, open for fix round 1.** `to_string_lossy()` lists non-UTF-8 run names that `validate_run_name` then rejects (`replay.rs:173`). Disposition: skip entries whose `file_name().to_str()` is `None`.
- **S1 / F3 — Medium, open for fix round 1.** Spec line 148 requires a replay leak test; `details.candidates` echoes recorded candidate actions without a replay-layer assertion that hidden card ids/fields are absent. Disposition: add an integration leak test over serialized listing JSON and `ReplayData` frames/events, include a hidden-card-id candidate in the fixture or unit data, and sanitize candidates in the replay adapter with a public-field allowlist if the test fails. Do not change the live formatter.
- **S2 / F1 — Low, open for fix round 1.** `validate_run_name` relies on `Path::components()`, which normalizes `demo/`, `demo//`, and `demo/.` to a valid name (`replay.rs:268`). Disposition: explicitly reject any `/` or `\\` and any `.` segment before the component check; add encoded-slash and trailing-separator regression cases.
- **F4 — Low, open for fix round 1.** `#[serde(other)]` skips present-but-unknown `kind` values, but a JSON line without `kind` returns 422 (`replay.rs:359`). Disposition: skip lines whose `kind` is absent or not `transition`/`game_end` before strict deserialization, and add a kind-less-line test.
- **F6 — Low, open for fix round 1.** `round_ended` falls back to the acting player when `observation_after.blitzer` is absent (`replay.rs:423`), which can attribute the wrong blitzer. Disposition: prefer `game_end.blitzer` when available, keep a documented fallback only when no terminal blitzer exists, and add a null-after-blitzer test.
- **F5 — Low, deferred.** Missing game files are listed with `size: 0` because metadata/tail errors are swallowed (`replay.rs:189`). Disposition: preserve the ticket's `0..manifest.games` listing contract; document `size: 0` as "file absent/unreadable" and revisit only if browse-page UX requires omission.
- **F7 — Info, deferred.** Unused collector fields are mandatory in `TransitionRecord` (`replay.rs:45`), so older partial records fail with 422. Disposition: add `#[serde(default)]` only if backward compatibility becomes a requirement; current collector output satisfies the schema.

### Fix round 2 candidates (from second-pass review)

- **V1 — Low, open for final fix round 2.** The non-UTF-8 run-name fix has a helper unit test but no behavior test through `list_runs` (`replay.rs:810`); a regression could drop the helper call without failing. Disposition: add a `#[cfg(unix)]` test with one non-UTF-8 directory and one valid sibling, asserting only the sibling is listed.
- **V2 — Nit, open for final fix round 2.** `emitted_event()` uses `#[allow(dead_code)]` (`replay.rs:145`). Disposition: switch to `#[expect(dead_code)]` so stale suppression is flagged when ticket 04 starts using the seam.
- **V3 — Low, open for final fix round 2.** `round_ended` checks `observation_after.blitzer` before `game_end.blitzer` (`replay.rs:513`), so terminal blitzer does not take precedence when both exist; the added test only nulls the after-view value. Disposition: reverse the precedence to terminal-first, then after-view, then acting-player fallback, and add a conflicting-value test.
- **V4 — Low, open for final fix round 2.** `spawn_blocking` lives in the two JSON handlers while `load_game` offloads internally (`replay.rs:674`, `:686`, `:279`). Disposition: make `list_runs`/`list_games` async wrappers that offload behind the module seam, retaining private sync helpers for unit tests, so ticket 05 does not rediscover the blocking invariant.
- **V5 — Low, open for final fix round 2.** Manifest validation runs only in `read_run`, so `/v1/replays` can echo an uncapped `games` count, and manifest reads have no byte bound (`replay.rs:202`, `:299`). Disposition: enforce count and read-size limits inside `read_manifest` so every path inherits them; skip invalid manifests in run listing and add a hostile-manifest listing assertion.

Requirement-fitness second pass found no remaining acceptance gaps and confirmed all deferred findings unchanged; V1–V5 are hardening/consistency items from the Rusty and architecture second passes. This is the final allowed fix round.

### Final verification

V1–V5 were implemented and verified by the implementation agent. Final reviews are in progress; findings below are carried into the demo because no further fix rounds are allowed.

- **W1 — Low, carried into demo.** `resolve_game` is still a public sync method (`replay.rs:309`) while the other catalog entry points offload internally, leaving an implicit "do not call from async" invariant. Disposition: accept for ticket 02; ticket 04/05 should use `load_game` (or add an async `resolve_game` wrapper) rather than the sync method.
- **W2 — Low, carried into demo.** `read_manifest` checks the byte cap after `fs::read` (`replay.rs:419`), so an oversized manifest is materialized before rejection. Disposition: accept for ticket 02; a metadata pre-check or `File::take(MAX_MANIFEST_BYTES + 1)` is a later hardening cleanup. Error classification and listing behavior are already tested.
- **W3 — Low, carried into demo.** The non-UTF-8 test's APFS fallback calls `list_runs_from_entries` directly (`replay.rs:878`, `:911`), so it does not fully prove the call site in `list_runs` on this filesystem. Disposition: accept for ticket 02; the production call through `utf8_run_name` was verified by review, and the fallback still exercises the real entry-processing path. A future `list_runs_with_entries` seam can make the test exact.

Final review outcome: spec conformance clean, requirement fitness reports no acceptance gaps, all gates pass, and the remaining findings W1–W3 are low hardening items carried into the demo. Deferred findings A1/A4/A5/A6/F5/F7 and ticket 01 R2/F1 dispositions remain unchanged.

## Delivery

- Commit: `f222711bd6486dc212982fc2cbf6b3b1ad48469e` — `Implement ticket 02: add replay catalog, resolver, and frame builder`.
- Demo summary (accepted): read-only replay catalog, resolver, parser, and frame builder delivered with `data/raw` default root, safe path confinement, bounded JSONL parsing, terminal-frame correctness, id-based descriptions, replay-only sanitized candidates, and JSON listing endpoints. Two fix rounds resolved all open review findings; three low hardening items were carried into the accepted demo. Manual check: run the server against `crates/server/tests/fixtures/replays`, call both listing routes, and confirm traversal is rejected. All fmt, clippy, workspace tests, and graph rebuild pass.
