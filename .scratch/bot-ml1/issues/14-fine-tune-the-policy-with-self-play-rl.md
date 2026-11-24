# 14: Fine-tune the policy with self-play RL

**What to build:** An experimental self-play fine-tuning pass that starts from the supervised
policy, samples actions instead of always taking the argmax, and updates the candidate-scoring
model from game outcomes. Replace the shipped artifact only when the benchmark improves.

**Blocked by:** 11: Train the candidate-scoring policy; 13: Benchmark bot-ml1 against the
baselines.

**Status:** done

- [x] The chosen algorithm is documented in the ticket and code: listwise policy gradient with
      a baseline, or candidate-Q learning. It must support a variable number of candidates.
- [x] Self-play runs four policy copies with seeded sampling and records state, candidates,
      chosen action, per-player reward, and terminal result.
- [x] Reward uses the game outcome first (win/loss), with optional small shaping from round
      score or Dutch-pile progress; shaping is configurable and documented.
- [x] Training starts from the supervised checkpoint, uses the same feature schema and
      candidate encoder, and writes a new artifact without overwriting the baseline.
- [x] A short run has a smoke test for one update, finite loss, and no NaN values.
- [x] The ticket 13 benchmark is re-run against the baselines; the report compares supervised
      and RL checkpoints.
- [x] The RL artifact is promoted only if it does not regress Gate 1 and improves Gate 2; a
      negative result is recorded with the observed metrics.

## Comments

### Algorithm choice (requirement 1)

**Chosen: listwise policy gradient (REINFORCE) with a mean-return baseline.** The update is

```text
L = -mean_t A_t * log softmax(logits_t)[chosen_t]
A_t = episode_reward_t - baseline       (baseline = mean episode reward over the update batch)
```

- It reuses the supervised artifact unchanged: the same schema-v1 state encoder, the same
  `CANDIDATE_DIM = 40` candidate encoder, and the same `CandidateScoringPolicy::forward`. A
  variable number of candidates is native — the model emits one logit per candidate and the
  softmax is taken over exactly that list, with no padding.
- **Trade-offs:** on-policy and higher variance than a critic, so it needs many rollouts;
  the baseline is a single scalar over the batch rather than a learned value function. In
  exchange it needs no new head, no bootstrap target, and no inference change: `argmax` over
  softmax logits is identical before and after. Gradients are filtered to the head by default
  (`--train-encoder` opts in), keeping the encoder stable.
- **Candidate-Q was rejected:** it would reinterpret logits as action values, need per-candidate
  Bellman targets and a bootstrapping value, and make concurrent Dutch Blitz decisions depend
  on an off-policy estimate. That is a much larger experiment with real risk to the shipped
  inference behavior, for an explicitly optional pass.
- Documented in code at the top of `crates/ml/src/train/selfplay.rs` (constant `RL_ALGORITHM =
  "listwise-policy-gradient-with-mean-baseline"`, recorded in every RL manifest).

### Self-play driver (requirement 2)

- New `crates/ml/src/train/selfplay.rs` + binary `train-selfplay`. Four copies of the *same*
  supervised artifact play through the public `GameSlot` API exactly like the collector and
  benchmark: `GameConfig::new(4, target, Some(seed+i))`, `new_with_stall_grace`, `set_self_ref`,
  four joins, a `JoinSet` start barrier per round, public views only, and `apply_action` until
  `GamePhase::Finished`. No HTTP and no hidden information.
- Actions are sampled from temperature-scaled softmax logits. Each seat owns a `StdRng` seeded
  with `game_seed ^ (seat * golden_ratio)`, so a seed reproduces the whole pass. `legal_actions`
  mirrors `dutch_blitz_bot::policy::candidates` ordering (Dutch plays, deal, recycle, post
  moves) so the encoder sees the same layout as at inference; bot code was not modified.
- `trajectories.jsonl` stores one `SelfPlayTrajectory` per game: per sampled decision the
  dense state, candidate actions + encoded candidate features, chosen index, acting-player
  reward, **per-player rewards in seat order**, and the terminal result (finished flag,
  winner seats, cumulative and round scores). Only accepted actions become transitions.
- Caps mirror ticket 13 (100,000 steps / 1,000 rounds / 2,000 idle polls of 5 ms) and are
  CLI-overridable. Exceeding one returns typed `SelfPlayError::Stalled` naming game index,
  seed, steps, rounds, and polls. Systematic action rejections also abort with a clear error.

### Reward math (requirement 3)

- Pure functions with unit tests: `outcome_reward(winners, player_id, config)` (sole win `+1`,
  shared win `+0.25`, loss/unfinished `-1`), `shaping_delta(before, after, player_id, mode)`,
  and `episode_reward(outcome, shaping, config) = outcome + weight * shaping`.
- `--shaping off|round_score|dutch_progress` (default **`off`**), `--shaping-weight` (default
  `0.01`). `round_score` = final-round delta normalized by `target_score`; `dutch_progress` =
  completed central Dutch-pile delta normalized by 16. The shaping term is clamped to
  `[-1, 1]`, so the outcome always dominates. Reward values (`--reward-win/tie/loss`) are
  configurable and validated as finite.
- Rewards are computed from the final public view and attached to every decision in that game;
  the baseline is the mean over all decisions in the pass.

### Artifact safety and smoke test (requirements 4–5)

- `train_selfplay` only reads the source artifact. `--out` must be a fresh directory. Typed
  errors: `SelfPlayError::SourceArtifactCollision` (same path or canonical/symlink alias) and
  `SelfPlayError::OutputNotEmpty`. There is deliberately **no `--promote-to`**: promotion is
  manual and documented here.
- `manifest.json` remains a valid `PolicyManifest` so `PolicyArtifact::load` and the existing
  `bench` binary accept RL checkpoints. An additive, backward-compatible
  `rl: Option<RlManifest>` field carries `algorithm`, canonical `source_artifact`,
  `source_checkpoint`, full `SelfPlayConfig`, and `SelfPlayMetrics`; dedicated `rl-manifest.json`
  and `rl-config.json` files carry the same provenance. Existing supervised manifests omit the
  field and load unchanged. Output also contains `best.bpk`, `last.bpk`, `model.bpk`,
  `model.mpk`, `metrics.jsonl`, and `trajectories.jsonl`.
- Smoke run against the checked-in `artifacts/policy-smoke-001`:
  `--games 1 --updates 1 --target-score 5 --seed 7` produced 166 decisions, 6 optimizer steps,
  baseline `-0.493976`, **final loss `-0.027775` (finite)**. A second run with
  `--games 2 --updates 2 --learning-rate 0.01` produced 344 decisions, 22 steps, baseline
  `-0.272529`, final loss `-0.219595`. `train_selfplay` rejects a non-finite loss and scans
  every Burn parameter for non-finite values before writing anything. Integration tests in
  `crates/ml/tests/selfplay.rs` build a tiny supervised artifact, run one update, assert finite
  metrics/weights, check every artifact file, verify the source bytes are unchanged, and assert
  both collision errors.

### Benchmark comparison (requirement 6)

- `bench-compare` (new binary in `dutch-blitz-bot`) and additive pure helpers in
  `crates/bot/src/bench.rs`: `compare_gates`, `promotion_verdict`,
  `render_comparison_markdown`, `write_comparison_report`, plus
  `CheckpointEntry`/`GatePair`/`GateDelta`/`PromotionVerdict`/`ComparisonReport` and
  `run_checkpoint_comparison`. It calls the **unchanged** `run_benchmark` twice per gate with
  identical settings, so gate logic and `bench` runner output are untouched.
- `comparison.json` / `comparison.md` hold both checkpoints' gate evaluations, win-rate/score
  deltas, and an advisory verdict. The verdict requires Gate 1 to still pass without a lower
  win rate or score, and Gate 2 to **pass** (including its 200-game minimum) *and* strictly
  improve both rate and score; it never writes an artifact.
- Observed numbers (small smoke runs, target 5, seed 7, **not** spec-count gate attempts):

  | Gate | Checkpoint | Sole wins | Win rate | Avg score |
  | --- | --- | ---: | ---: | ---: |
  | gate1 (3 games, lr 1e-4) | supervised / RL | 0 / 0 | 0.000 / 0.000 | -0.667 / -0.667 |
  | gate2 (3 games, lr 1e-4) | supervised / RL | 0 / 0 | 0.000 / 0.000 | -5.667 / -5.667 |
  | gate1 (10 games, lr 0.01) | supervised / RL | 2 / 2 | 0.200 / 0.200 | 3.800 / 6.600 |
  | gate2 (10 games, lr 0.01) | supervised / RL | 2 / 4 | 0.200 / 0.400 | -0.800 / 3.800 |

  The 10-game run shows no Gate 1 win-rate change (+2.800 score) and a Gate 2 gain
  (+0.200 win rate, +4.600 score), but **both gates fail the 100/200-game minimum**, so the
  advisory verdict is `NO`. The 3-game run with a small learning rate showed no measurable
  change at all (a negative result, recorded rather than hidden).

### Spec-count run (100 / 200 games, real RL artifact)

Executed (release build, wall time ~14 s), with the RL artifact regenerated from
`artifacts/policy-smoke-001` via
`train-selfplay --games 2 --updates 2 --learning-rate 0.01 --target-score 5 --seed 7`:

```bash
cargo run -q --release -p dutch-blitz-bot --bin bench-compare -- \
  --supervised artifacts/policy-smoke-001 --rl /tmp/rl-spec-source \
  --games-simple 100 --games-mid 200 --target-score 10 --seed 7 \
  --out docs/bot-ml1/bench-compare-spec
```

Reports are tracked at `docs/bot-ml1/bench-compare-spec/comparison.json` and
`comparison.md` (`data/` is gitignored). Observed result (target 10, seed 7):

| Gate | Checkpoint | Sole wins | Win rate | Avg score |
| --- | --- | ---: | ---: | ---: |
| gate1 (100 games vs simple) | supervised | 32/100 | 0.320 | 8.200 |
| gate1 (100 games vs simple) | RL | 30/100 | 0.300 | 7.440 |
| gate2 (200 games vs mid) | supervised | 36/200 | 0.180 | 5.110 |
| gate2 (200 games vs mid) | RL | 40/200 | 0.200 | 4.580 |

Deltas: gate 1 **−0.020 win rate / −0.760 score** (regression); gate 2 **+0.020 win rate /
−0.530 score** (rate up, score down). **Neither gate passes** (gate 1 needs ≥50% wins; gate 2
needs >25% wins plus a score advantage), and the advisory verdict is `NO`. This is a recorded
**negative result**: the fine-tuned checkpoint is not eligible for promotion.

### Promotion decision (requirement 7)

- **The RL artifact was NOT promoted.** `artifacts/policy-smoke-001` and the shipped baseline
  are byte-identical to before this ticket; RL output was written only to temporary
  directories (`/tmp/rl-smoke-test`, `/tmp/rl-smoke-test2`, `/tmp/rl-spec-source`). The
  comparison verdict was `NO` in every run, including the real 100/200-game spec-count run
  above, which regressed Gate 1 and did not improve Gate 2's score.
- Promotion remains a deliberate manual copy/rename by a human after reviewing
  `docs/bot-ml1/bench-compare-spec/comparison.md`; this ticket adds no automatic promotion path.

### CLI

- `cargo run -p dutch-blitz-ml --bin train-selfplay -- --source-artifact artifacts/policy-smoke-001 --out artifacts/policy-rl-<run> --games 2 --updates 2 --learning-rate 0.01 --target-score 5 --seed 7`
  (add `--shaping round_score --shaping-weight 0.01` to enable shaping; `--train-encoder`
  unfreezes the encoder; `--max-steps/--max-rounds/--max-idle-polls` tune stall caps).
- `cargo run -p dutch-blitz-bot --bin bench-compare -- --supervised artifacts/policy-smoke-001 --rl artifacts/policy-rl-<run> --games-simple 3 --games-mid 3 --target-score 5 --seed 7 --out data/bench/compare-smoke`
- Manual spec-count comparison (default games already 100 / 200; exact command used above):
  `cargo run -q --release -p dutch-blitz-bot --bin bench-compare -- --supervised artifacts/policy-smoke-001 --rl artifacts/policy-rl-<run> --games-simple 100 --games-mid 200 --target-score 10 --seed 7 --out docs/bot-ml1/bench-compare-spec`
- Ignored tests (documented manual commands):
  - `cargo test -p dutch-blitz-bot bench::tests::comparison_runs_100_and_200_games -- --ignored --nocapture`
  - `cargo test -p dutch-blitz-bot bench::tests::harness_runs_100_games -- --ignored --nocapture`
  - `cargo test -p dutch-blitz-bot bench::tests::harness_runs_200_games -- --ignored --nocapture`
  By default the suite runs `small_checkpoint_comparison_writes_reports` (2 games per gate,
  fallback-only on both sides), `comparison_with_real_supervised_and_rl_artifacts` (tiny
  generated supervised + RL artifacts, 2 games per gate), `shaping_is_computed_for_each_deciding_player`,
  and `comparison_deltas_and_promotion_verdict_are_pure`.

### Layering, guardrails, and new public API

- Burn stays inside `crates/ml`. To drive games from a binary in that crate, `dutch-blitz-ml`
  gained dependencies on `dutch-blitz-server`, `dutch-blitz-core`, `tokio`, and `uuid`; none of
  those see a Burn type and there is no cycle (`bot` still depends on `ml`, never the reverse).
  This is the one deviation from the earlier spec sentence that `ml` does not depend on
  `server`; it is required to keep both the self-play driver and Burn in the ML crate.
- Unchanged: simulator rules, feature schema v1, candidate encoder layout, dataset format,
  bench gate semantics/runner output, and `bot-ml1` inference behavior.
- New public API (`dutch_blitz_ml::train::selfplay`, also re-exported at crate root):
  `train_selfplay`, `SelfPlayConfig`, `SelfPlayError`, `SelfPlayMetrics`, `SelfPlayReport`,
  `SelfPlayTransition`, `SelfPlayTrajectory`, `SelfPlayTerminal`, `RewardConfig`, `ShapingMode`,
  `RlManifest`, `legal_actions`, `outcome_reward`, `shaping_delta`, `episode_reward`,
  `RL_ALGORITHM`, `RL_MANIFEST_FILE`, `RL_CONFIG_FILE`, `RL_TRAJECTORIES_FILE`.
- New public API (`dutch_blitz_bot::bench`): `CheckpointEntry`, `GatePair`, `GateDelta`,
  `PromotionVerdict`, `ComparisonReport`, `compare_gates`, `promotion_verdict`,
  `render_comparison_markdown`, `write_comparison_report`, `run_checkpoint_comparison`.

### Verification

- `cargo fmt --all --check` — pass.
- `cargo clippy --workspace --all-targets -- -D warnings` — pass.
- `cargo test --workspace` — pass (266 passed, 0 failed, 5 ignored; the ignored tests are the
  manual ticket-13/14 spec-count benchmark runs and pre-existing long-running tests).

### Rusty-reviewer follow-up

- **Must-fix (shaping):** `play_game` computed one shaping value from `seats[0]` and applied it
  to every seat's transitions. It now builds `shaping_by_seat` with one value per seat from that
  seat's public view and passes it to a new testable helper `apply_rewards`, which indexes the
  shaping by `pending.seat` when completing each transition. Deterministic unit test
  `reward_assignment_uses_each_transitions_own_player` enables `round_score` shaping with four
  *different* per-seat values and asserts every transition keeps its own `player_id` and gets
  `outcome + its_seat_shaping` — directly catching the old seat-0 bug. The non-ignored
  integration test `shaping_is_computed_for_each_deciding_player` runs a real pass with shaping
  enabled, reads `trajectories.jsonl`, and checks each seat's contribution is finite and
  consistent (cross-seat distinctness is not asserted there because tiny target scores clamp
  round-score shaping).
- **Must-fix (promotion):** `promotion_verdict` previously returned `promote = true` for any
  improving delta, even when Gate 2 itself failed. It now additionally requires
  `gate2.rl_passed`, so the 200-game minimum and strict score advantage are enforced. The pure
  test adds an improving-but-still-failing Gate 2 case (30/100 wins, higher score) and asserts
  `gate2_improved == false`, `promote == false`, and an explanatory reason.
- **Other (rejection detail):** the `apply_action` error is no longer discarded. The last
  rejection is retained in `last_rejection` and `SelfPlayError::Stalled` gained a
  `detail: String` field; both rejection-cap and progress-cap stalls now report
  `(last rejection: <ActionError>)` when a rejection occurred (empty otherwise, so clean
  progress-cap messages are unchanged).
- **Other (real-artifact comparison):** added non-ignored
  `comparison_with_real_supervised_and_rl_artifacts`, which generates a tiny supervised
  artifact and one RL update in a tempdir (mirroring `crates/ml/tests/selfplay.rs`) and calls
  `run_checkpoint_comparison` with both real directories. Only the 100/200-game case remains
  ignored.
- **Spec-count run:** executed the exact release command above (100 + 200 seeded games, target
  10, seed 7) — see the tracked reports in `docs/bot-ml1/bench-compare-spec/`. Result: Gate 1
  32/100 → 30/100 with score 8.200 → 7.440 (regression); Gate 2 36/200 → 40/200 with score
  5.110 → 4.580 (rate up, score down); verdict `NO`. No artifact was promoted.
