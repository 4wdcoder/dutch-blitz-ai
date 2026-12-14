# 23: Record bench stalls per-game instead of voiding the whole report

**What to build:** A stall (step/round/idle cap) in the bench harness must not discard a completed
primary series or suppress the report. Record stalled games as per-game outcomes and name the
series in errors.

**Blocked by:** None. Found during ticket 20 (win-gate re-baseline); ticket 20 is complete without it.

**Status:** ready-for-agent

## Why

`crates/bot/src/bench.rs`: `run_series` propagates the first `BenchError::Stalled` with `?`, and
`run_benchmark` runs primary then calibration the same way — one stall anywhere (including the
diagnostic-only calibration series, whose results `evaluate_gate` never uses) voids the entire
report and writes nothing. `BenchError::Stalled` also carries no series/focus field, so a stall
error cannot say whether the primary or calibration series died (ticket 20 hit this at seed 94 for
both opponents, and could not attribute it).

The 3600s stall grace itself is deliberate and must stay: bench's interface promises deterministic
aggregates (`same_seed_produces_identical_report`), which a wall-clock rotation grace would break.
Post moves are round-advancing at any grace, so grace shortening would not fix cycling either.

## What to do

- [ ] Tag `BenchError::Stalled` with the series (primary/calibration) — or convert stalls into
      per-game outcomes inside `run_series` so no error reaches `run_benchmark` for a single game.
- [ ] Record a stalled game as a `GameOutcome` (`sole_win=false`, steps/rounds preserved) so the
      report always writes and `n` stays canonical. A stall counted as a non-win is honest; a
      stall excluded from the denominator is selection bias.
- [ ] Calibration failure must not void the primary series/report.
- [ ] Add report self-description fields while here: artifact path + hash, fallback mode, stall
      grace/caps, and commit if available (ticket-20 provenance had to live in prose).
- [ ] Consider the duplicated 3600s grace constant in `crates/ml/src/train/selfplay.rs` — one
      documented policy or an explicit per-harness rationale comment.

## Acceptance criteria

- [ ] A benchmark with a stalled game still writes `bench.json`/`bench.md`; the stalled game
      appears as a non-win outcome with its steps/rounds; gate math uses the canonical game count.
- [ ] Stall errors (where still raised) name the series and game seed/index.
- [ ] Calibration stalls do not suppress the primary report.
- [ ] `same_seed_produces_identical_report` still passes; new tests cover stalled-game recording
      and calibration isolation.
- [ ] `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
      `cargo test --workspace` pass.

## Notes

- Preserves bench determinism: do NOT copy the collector's 1s grace into bench.
- With per-game stall recording, completion-based seed shifting (ticket 20) becomes unnecessary:
  canonical windows complete by construction and stall seeds become data, not exclusions.
