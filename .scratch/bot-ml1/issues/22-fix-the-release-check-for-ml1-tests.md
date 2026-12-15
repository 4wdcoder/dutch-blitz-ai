# 22: Fix the release check for the ml1 tests

**What to build:** Make `cargo check --release --all-targets` (step 10 of `scripts/check.sh`)
pass at HEAD.

**Blocked by:** None. Pre-existing at HEAD; verified untouched by ticket 17.

**Status:** ready-for-demo

## Why

`crates/bot/tests/ml1.rs:325` calls `GameSlot::finish_for_testing`, which is gated
`#[cfg(debug_assertions)]` at `crates/server/src/game.rs:550`, so the release profile cannot
resolve it and `scripts/check.sh` stays red on every run. Root cause traces to dutch-blitz-server
review fix T18-ST-1 (`.scratch/dutch-blitz-server/review-findings.md:235`). Found during ticket 17's
checks; ticket 17 changed no production Rust, so the fix was deferred here.

## What to do

- [x] Decide the seam: either un-gate `finish_for_testing` (it is a test-only helper — consider
      `cfg(any(test, feature = ...))` or moving it behind a `test-util` feature), or make the
      release check use a release-compatible test path in `crates/bot/tests/ml1.rs`.
- [x] Do not weaken what the test asserts; only the availability of the helper changes.

## Acceptance criteria

- [x] `cargo check --release --all-targets` passes.
- [x] `cargo test -p dutch-blitz-bot` and `cargo test --workspace` still pass (debug).
- [x] `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings` pass.

## Notes

- Small, independent, no data effects.

## Comments

### Seam implemented (branch `work/bot-ml1`, uncommitted)

- Added a `test-util` feature (empty, no deps) to `dutch-blitz-server`
  (`crates/server/Cargo.toml`), enabled **only via dev-dependencies**:
  - `crates/bot/Cargo.toml`: existing dev-dependency on `dutch-blitz-server` now
    `features = ["test-util"]` (for `crates/bot/tests/ml1.rs`).
  - `crates/server/Cargo.toml`: self dev-dependency
    `dutch-blitz-server = { path = ".", features = ["test-util"] }` (for the
    server crate's own integration tests, which link the lib built without
    `cfg(test)`). This adds one self-edge line to `Cargo.lock`.
- `finish_for_testing` (`crates/server/src/game.rs`): cfg changed from
  `#[cfg(debug_assertions)]` to `#[cfg(any(test, feature = "test-util"))]`.
  Function body untouched — ticket-11 behavior preserved exactly (bumps
  `progress_epoch`, aborts pending stall task via `abort_stall_task`, bumps
  `state_version`, rebuilds view). Default production builds (release or
  debug, no feature) no longer contain it.
- `hidden_blitz_card_ids` (same file): cfg changed from
  `#[cfg(debug_assertions)]` to
  `#[cfg(any(test, feature = "test-util", debug_assertions))]`. Body untouched.
  This second helper was not named in the ticket but is required for the
  acceptance command (see red capture below). `debug_assertions` is retained
  here, unlike `finish_for_testing`, because `crates/bot/src/bin/collect.rs`
  is a *production* (non-test) caller: its `hidden_ids_for_leak_check` shim is
  `#[cfg(debug_assertions)]` in the `collect` binary (with a `not(debug_assertions)`
  empty twin for release), and its debug-only leak-check test drives it.
  Dropping `debug_assertions` would break plain debug builds of the `collect`
  bin (or require touching the collector). With the feature added, it is still
  absent from default release production builds, so hidden IDs stay private there.
  No test assertion was weakened anywhere; only helper availability changed.
  No caller code changed.

### Callers audited (grep for both helpers across the workspace)

- `finish_for_testing`: `crates/bot/tests/ml1.rs:325`;
  `crates/server/tests/monitor_index.rs:141`;
  `crates/server/tests/join_start.rs:687,917`. No production, ml-crate
  (selfplay/bench), or test-client callers.
- `hidden_blitz_card_ids`: `crates/server/tests/actions.rs` (3 sites),
  `join_start.rs:476`, `live_sse.rs:484`, `no_hidden_leaks.rs:399`;
  plus the `collect` bin shim/test above. No ml/test-client callers.

### Red capture (before fix, at HEAD)

- `cargo check --release -p dutch-blitz-bot --all-targets` → exit 101:
  `error[E0599]: no method named 'finish_for_testing' found for struct
  'Arc<GameSlot>' --> crates/bot/tests/ml1.rs:325:22`.
- `cargo check --release --all-targets` → exit 101 with the same E0599 for
  `finish_for_testing` (server `monitor_index.rs:141`, `join_start.rs:687,917`)
  **and** for `hidden_blitz_card_ids` (server `actions.rs:353,362,372`,
  `join_start.rs:476`, `no_hidden_leaks.rs:399`; cargo stopped there, before
  `live_sse.rs`). This is why the seam covers both helpers.

### Green verification (after fix) — exact commands and results

- `cargo check --release -p dutch-blitz-bot --all-targets` → exit 0.
- `cargo check --release --all-targets` → exit 0.
- `cargo check --release -p dutch-blitz-server -p dutch-blitz-bot` (default
  features, production targets, no tests) → exit 0; helpers absent there and
  uncalled. `cargo check -p dutch-blitz-bot -p dutch-blitz-server` (plain debug,
  non-all-targets) → exit 0 (validates dropping `debug_assertions` from
  `finish_for_testing` and retaining it for `hidden_blitz_card_ids`).
- `cargo fmt --all --check` → exit 0. Also `cargo fmt --check` (check.sh's
  form) → exit 0.
- `cargo clippy --workspace --all-targets -- -D warnings` → exit 0 (repo norm
  per `scripts/check.sh`). Also the ticket's exact
  `cargo clippy --all-targets -- -D warnings` → exit 0.
- `cargo test -p dutch-blitz-bot` → exit 0 (67 passed + 3 ignored in lib;
  collect bin 8 passed incl. `collector_records_do_not_contain_hidden_ids`;
  `tests/ml1.rs` 1 passed; integration/collect tests passed).
- `cargo test --workspace` → exit 101, **sole failure pre-existing and
  unrelated**: `raw_corpus_matches_tracked_sha256sums` panics because
  `data/raw/smoke-001/SHA256SUMS` is missing. That file was already deleted
  (` D` in `git status`) before this ticket's changes began and was left
  untouched per the no-clean instruction. Re-running as
  `cargo test --workspace -- --skip raw_corpus_matches_tracked_sha256sums` →
  exit 0 (all other suites pass, incl. server unit 129 + integration suites
  that call both helpers). The combined test acceptance box is therefore left
  unticked until that pre-existing pin deletion is resolved by its owner.
- `scripts/check.sh` was not run as a whole; its steps were run as the exact
  component commands above (fmt, workspace clippy, bot/workspace tests, and
  its release subset `cargo check --release -p dutch-blitz-bot --all-targets`).
  As written it would stop at its `cargo test --workspace` step on the same
  pre-existing missing-pin failure, before reaching the release step.
- `graphify update .` run after the code changes (exit 0).

### Files changed (uncommitted)

- `crates/server/Cargo.toml` (`test-util` feature + self dev-dependency)
- `crates/bot/Cargo.toml` (dev-dependency enables `test-util`)
- `crates/server/src/game.rs` (two cfg/doc changes only; bodies untouched)
- `Cargo.lock` (one self dev-dependency edge for `dutch-blitz-server`)
- This ticket file (this comment). The pre-existing deleted
  `data/raw/smoke-001/SHA256SUMS` was not touched.

### Review round 1 fixes

- **Pin restored (adjudication 1 / finding 3):** ran
  `git checkout -- data/raw/smoke-001/SHA256SUMS` (tracked file only; no
  corpus `.jsonl` data restored — `data/raw/smoke-001/` contains only
  `SHA256SUMS`). Evidence: `git status --short` no longer shows the deletion,
  `git diff HEAD -- data/raw/smoke-001/SHA256SUMS` is empty, and the file's
  SHA-256 (`db5c8fb07cc8c59bf46e8ddba85bf9246ac128538fe7bb16c3b558a55d0628a3`)
  matches the HEAD blob. The restored file is identical to HEAD, so it carries
  no diff for the committer.
- **Wording softened (finding 4, comment/doc only):** in
  `crates/server/Cargo.toml` (`test-util` feature comment) and the
  `finish_for_testing` doc in `crates/server/src/game.rs`, the text now says
  the feature is enabled via dev-dependencies and notes that Cargo unifies
  features within an invocation that includes test targets, so deploy
  artifacts should be built from prod-only targets (no test targets).
  No code, cfg, or behavior changed in round 1.
- **Exact re-runs (all exit 0):**
  - `cargo test --workspace` → exit 0. Honest pin note:
    `raw_corpus_matches_tracked_sha256sums` is reported `ok` (rebuild_smoke
    suite 5 passed) but did **not** verify any hashes in this checkout: with
    the corpus `.jsonl` data absent (and `CI` / `DUTCH_BLITZ_REQUIRE_DATA`
    unset), `corpus_present_or_loud` early-returns as a designed skip; a
    supplementary `-- --nocapture` run of that single test printed
    `[rebuild_smoke] SKIP: corpus absent ...`. It skipped, it did not verify.
  - `cargo clippy --workspace --all-targets -- -D warnings` → exit 0.
  - `cargo fmt --all --check` → exit 0.
  - `cargo check --release --all-targets` → exit 0.
  - `bash scripts/check.sh` (whole script, end-to-end) → exit 0; it ran
    fmt, workspace clippy, workspace tests, and finished at its release
    step (`cargo check --release -p dutch-blitz-bot --all-targets`).
  - `graphify update .` → exit 0 (output is gitignored).
- The combined bot+workspace test acceptance box is now ticked, based on the
  exact `cargo test --workspace` exit 0 above (with the pin-test skip honesty
  noted here). Round-0 comment above recording the then-failing workspace run
  is left as the historical record.

## Review findings

Three parallel reviews (Rusty-reviewer: no code-quality findings, all ACs MET except workspace-test
AC literally unmet due to the missing pin; architecture: approve as-is; researcher: FIT conditional
on pin restore). Aggregated with dispositions.

### Adjudicated by lead

1. **Missing pin is pre-existing and unrelated — restore it in round 1.** The tracked
   `data/raw/smoke-001/SHA256SUMS` deletion predates this ticket (local corpus dir removed by owner).
   Round-1: `git checkout -- data/raw/smoke-001/SHA256SUMS` (tracked file only; corpus data stays
   absent, pin test then skips by design), re-run exact `cargo test --workspace` and whole
   `scripts/check.sh`, then tick the combined test box. The deletion must never be committed.
2. **`collect` shim unification deferred.** `hidden_blitz_card_ids` retaining `debug_assertions`
   (collect debug shim) vs `finish_for_testing` without it is a pre-existing asymmetry; making the
   shim `cfg(test)`-only (~4 lines, lets the leak test run in release too) is a valid follow-up but
   touches collector callers this ticket scoped out. Carried, non-blocking.

### Sent back to coder (round 1)

3. Restore the pin per adjudication 1; re-run exact `cargo test --workspace` (expect green via
   corpus-absent skip) and whole `scripts/check.sh`; tick the test box only on green; record whether
   the pin test verified or skipped.
4. Soften the `test-util` comment/doc wording: enabled via dev-dependencies; Cargo unifies features
   within an invocation that includes test targets, so build deploy artifacts from prod-only targets
   (`crates/server/Cargo.toml` comment + `game.rs` doc).

### Carried / deferred

- Collect-shim `cfg(test)` unification + dropping `debug_assertions` from `hidden_blitz_card_ids`
  (adjudication 2). Pre-existing; release leak test currently runs 0 collect tests.
- Note: `data/raw/` now holds other local corpora (e.g. `batch-002/`); ticket-17 pin guards only
  `smoke-001`.

## Delivery

Commit `d7a1380debd9397552b476cc28d34cf95c506186` on `work/bot-ml1` — "Fix the release check for the ml1 tests (ticket 22)".

Demo summary (accepted 2026-12-14): empty `test-util` feature on dutch-blitz-server enabled only via dev-dependencies; `finish_for_testing` cfg(any(test, feature="test-util")), `hidden_blitz_card_ids` cfg(any(test, feature="test-util", debug_assertions)) for the collect debug shim; no caller/assertion changes; tracked SHA256SUMS pin restored from HEAD (corpus absent, pin test skips by design). Whole `scripts/check.sh` exit 0 end-to-end; release check, bot + workspace tests, fmt/clippy green. Review findings dispositioned above; collect-shim cfg(test) unification carried.

Status: ready-for-demo
