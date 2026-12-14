# 22: Fix the release check for the ml1 tests

**What to build:** Make `cargo check --release --all-targets` (step 10 of `scripts/check.sh`)
pass at HEAD.

**Blocked by:** None. Pre-existing at HEAD; verified untouched by ticket 17.

**Status:** ready-for-agent

## Why

`crates/bot/tests/ml1.rs:325` calls `GameSlot::finish_for_testing`, which is gated
`#[cfg(debug_assertions)]` at `crates/server/src/game.rs:550`, so the release profile cannot
resolve it and `scripts/check.sh` stays red on every run. Root cause traces to dutch-blitz-server
review fix T18-ST-1 (`.scratch/dutch-blitz-server/review-findings.md:235`). Found during ticket 17's
checks; ticket 17 changed no production Rust, so the fix was deferred here.

## What to do

- [ ] Decide the seam: either un-gate `finish_for_testing` (it is a test-only helper — consider
      `cfg(any(test, feature = ...))` or moving it behind a `test-util` feature), or make the
      release check use a release-compatible test path in `crates/bot/tests/ml1.rs`.
- [ ] Do not weaken what the test asserts; only the availability of the helper changes.

## Acceptance criteria

- [ ] `cargo check --release --all-targets` passes.
- [ ] `cargo test -p dutch-blitz-bot` and `cargo test --workspace` still pass (debug).
- [ ] `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings` pass.

## Notes

- Small, independent, no data effects.
