# 13: Benchmark bot-ml1 against the baselines

**What to build:** A seeded, in-process benchmark harness in `crates/bot` that seats one
`bot-ml1` policy against three baseline policies for complete games and reports win rate and
scores. Evaluate the two gates from the spec.

**Blocked by:** 12: Implement the bot-ml1 inference policy.

**Status:** done

- [x] A `bench` binary accepts opponent kind (`simple` or `mid`), game count, target score,
      seed, model directory, and output path.
- [x] The harness drives games in-process like the collector, seating the ML policy in seat 0
      and the baseline in the other three seats, and plays until the game finishes.
- [x] Results report sole wins, ties, win rate, average cumulative score, average round score,
      and per-opponent score averages, plus a baseline calibration run with four mid policies.
- [x] Gate 1 passes when `bot-ml1` wins at least 50% of 100 seeded games against simple bots
      and its average score exceeds the simple average.
- [x] Gate 2 passes when `bot-ml1` wins more than 25% of 200 seeded games against mid bots and
      its average score exceeds the mid average.
- [x] The report is written as JSON and a short Markdown summary; the command exits non-zero
      when a requested gate fails, with an override flag for experimentation.
- [x] Re-running with the same seed, model, and opponent set produces the same results.
- [x] Formatting, lint, and workspace tests pass.

## Comments

### Implementation

- Added `crates/bot/src/bench.rs` (library) and `crates/bot/src/bin/bench.rs` (`bench` binary,
  registered in `crates/bot/Cargo.toml`; `pub mod bench;` in `crates/bot/src/lib.rs`). The
  binary only parses flags and renders status; all game driving and gate logic lives in the
  library so it can be unit-tested. The collector, runner, protocol, simulator, and ML crates
  are untouched; no ML crate dependency or code was added.
- Game loop mirrors `src/bin/collect.rs`: `GameConfig::new(4, target, Some(seed_i))`,
  `GameSlot::new_with_stall_grace`, `set_self_ref`, four `join`s (ML/focus in seat 0, baseline
  in seats 1–3), a `JoinSet` start barrier per round, `policy::candidates`, `Policy::choose`
  with the same simple last resort, and `apply_action` until `GamePhase::Finished`. Game `i`
  uses `seed.wrapping_add(i as u64)`.
- Stall handling: unlike the collector's 1 s grace, the benchmark uses a one-hour stall grace
  so background rotations cannot make results timing-dependent. Instead, each game aborts
  with a `BenchError::Stalled` naming the game index, seed, steps, rounds, and idle polls when
  it exceeds the action cap (100,000), round cap (1,000), or idle-poll cap (2,000 × 5 ms).
  All three caps are CLI-overridable. This is what makes an untrained/cycling model fail
  loudly rather than hang.
- Definitions used in the report: a **sole win** means the focus player is the only id in
  `winners`; a **tie** means the focus is one of several winners; **win rate** counts sole wins
  only. `avg_cumulative_score` is the mean of the focus's final `PlayerScoreView::score`;
  `avg_round_score` is the mean of its final-round `round_score`; opponent averages are over
  all three opponent seats and all games, with per-seat averages also provided. `bench.json`
  intentionally contains no game ids, player ids, timestamps, or card ids, so identical
  seeds/models/opponents produce byte-identical reports.
- Calibration is always run with the same `BenchSettings` as the primary series, with seat 0
  set to `MidPolicy` and seats 1–3 to `MidPolicy` (four mid policies). It is labelled
  `focus: "mid", opponents: "mid"` in the report.
- Gates are pure data transforms: `evaluate_gate(&SeriesSummary, GateSpec) -> GateEvaluation`.
  `GateSpec` stores a **rate** (`min_win_rate`, `win_rate_inclusive`) plus `required_games`, so
  `GATE_SIMPLE` = `gate1`, `simple`, >=100 games and `win_rate >= 0.50`, while `GATE_MID` =
  `gate2`, `mid`, >=200 games and `win_rate > 0.25`. Both also require
  `avg_cumulative_score > avg_opponent_cumulative_score` (strict). The requested gate is
  selected by `gate_for(opponent)`; the CLI exits 1 when it fails. `--allow-fail` (alias
  `--no-gate`) still writes both reports and marks `gate_overridden: true` in JSON/Markdown.

### CLI

- Trained model:
  `cargo run -p dutch-blitz-bot --bin bench -- --opponent simple --games 100 --target-score 75 --seed 42 --model-dir artifacts/<run> --out data/bench/gate1`
- Gate 2: same command with `--opponent mid --games 200 --out data/bench/gate2`.
- No artifact (explicit fallback required, mirroring `bot-ml1`):
  `cargo run -p dutch-blitz-bot --bin bench -- --opponent simple --games 2 --target-score 5 --seed 7 --fallback mid --allow-fail --out data/bench/smoke`
- `--out` is a directory; it receives `bench.json` and `bench.md`. `--fallback` is optional
  when `--model-dir` loads successfully (default `mid` for inference failures) and authorizes
  fallback-only startup when passed explicitly. `--max-steps`, `--max-rounds`, and
  `--max-idle-polls` tune the stall caps.

### Report layout

- `bench.json`: `schema_version`, top-level `opponent`, `games`, `target_score`, `seed`, the
  three caps, `model_loaded`, `primary` and `calibration` `SeriesSummary` objects, the
  requested `gate` `GateEvaluation`, `gate_passed`, `gate_overridden`.
- Each `SeriesSummary` contains `focus`, `opponents`, `games`, `sole_wins`, `ties`,
  `win_rate`, `avg_cumulative_score`, `avg_round_score`,
  `avg_opponent_cumulative_score`, `per_opponent_cumulative_score`,
  `per_opponent_round_score`, and per-game `outcomes` (indices, seeds, rounds, steps,
  `rejected_actions`, focus/opponent scores, `sole_win`, `tie`).
- `bench.md`: one-line run configuration, a four-column summary table for the primary and
  calibration series, and a one-line gate PASS/FAIL with counts and score comparison.

### Tests and verification

- Gate boundaries: `gate_one_boundaries` (50/100 passes, 49 fails, equal scores fail, 99
  games fails) and `gate_two_boundaries` (51/200 passes, exactly 50 fails, 199 games fails).
  `gate_rate_rejects_extra_games_with_insufficient_rate` covers the absolute-count bug
  (50/200 simple and 51/400 mid fail on rate), `gate_rate_accepts_extra_games_above_threshold`
  covers 101/200 and 101/400, `evaluate_gate_rejects_a_mismatched_series` checks the opponent
  guard, and `repeated_action_rejections_fail_the_game` covers the rejection threshold.
- `same_seed_produces_identical_report` runs two 2-game/seed-123 benchmarks with a
  fallback-only `Ml1Policy` and compares serialized reports; identical seeds produce identical
  JSON. `report_artifacts_have_expected_shape` checks calibration labels/count/per-opponent
  length, writes to a tempdir, and parses the JSON plus Markdown summary.
- Long spec-count runs are ignored to keep `cargo test --workspace` fast:
  - 100 games: `cargo test -p dutch-blitz-bot bench::tests::harness_runs_100_games -- --ignored --nocapture`
  - 200 games: `cargo test -p dutch-blitz-bot bench::tests::harness_runs_200_games -- --ignored --nocapture`
  These use a fallback-only (untrained) ML policy and assert gate/report consistency, not that
  a trained model passes. Use the CLI commands above with `--model-dir` for a real gate attempt.
- Gate results: the two 100/200-game spec gates were **not** executed here; no trained policy
  artifact is checked in. The smoke run above (`--games 2 --target-score 5 --seed 7`)
  produced `gate1: FAIL` with 0/2 sole wins, ML avg `-0.5` vs simple avg `7.333`, and exit
  code 1 without `--allow-fail` / 0 with it; calibration (four mid) had 0/2 sole wins and
  avg `-9.0` vs `4.167`. A second 2-game mid run was byte-identical across two output dirs.
- `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings`, and
  `cargo test --workspace` all pass (2 bench tests intentionally ignored).

### New public API (`dutch_blitz_bot::bench`)

- Types: `OpponentKind`, `PolicyLabel`, `BenchSettings`, `BenchError`, `GameOutcome`,
  `SeriesSummary`, `GateSpec`, `GateEvaluation`, `BenchmarkReport`.
- Constants: `GATE_SIMPLE`, `GATE_MID`.
- Functions: `gate_for`, `evaluate_gate`, `SeriesSummary::from_outcomes`, `run_benchmark`,
  `run_series`, `render_markdown`, `write_report`, `BenchSettings::new`,
  `BenchSettings::with_limits`.

### Rusty-reviewer follow-up

- **Must-fix:** `GateSpec` no longer stores an absolute win count. It now has `min_win_rate`
  and `win_rate_inclusive`; `GATE_SIMPLE` is `0.50 / true` over >=100 games and `GATE_MID` is
  `0.25 / false` over >=200 games. `evaluate_gate` compares `series.win_rate` against that
  threshold, so 50/200 simple (25%) and 51/400 mid (~12.75%) correctly fail even though their
  absolute wins exceed the old constants. `GateEvaluation` reports `required_win_rate` and
  `win_rate_inclusive` instead of `required_sole_wins`; Markdown and JSON show the rate rule.
- Action submissions rejected by the simulator are counted per game in
  `GameOutcome::rejected_actions`. After `MAX_REJECTED_ACTIONS_PER_GAME` (32) rejections the
  game aborts with a `BenchError::Invariant` naming the game, seed, step, and last error, so
  systematic invalid actions cannot produce a bogus finished result. The helper
  `record_rejection` is unit-tested directly because invalid simulator actions are normally
  silent no-ops returning `Ok`.
- `evaluate_gate` now has `debug_assert_eq!(series.opponents, spec.opponent, ...)`, and
  `evaluate_gate_rejects_a_mismatched_series` verifies a mid series cannot be scored with
  `GATE_SIMPLE`.
- The ignored long tests were renamed to `harness_runs_100_games` / `harness_runs_200_games`
  and assert only internal consistency (`games`, threshold, rate arithmetic, `gate_passed`
  agreement). They no longer imply a real gate pass from a fallback-only policy.
- Re-verified after the changes: `cargo fmt --all --check`, `cargo clippy --all-targets -- -D
  warnings`, and `cargo test --workspace` all pass.
