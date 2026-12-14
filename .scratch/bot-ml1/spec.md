# bot-ml1 — Burn-trained Dutch Blitz bot

**Status:** ready-for-agent
**Source plan:** `docs/TRAINING_PLAN.md` (followed loosely)

## Goal

Add a new bot, `bot-ml1`, that plays Dutch Blitz using a model trained with the Burn
framework. The work is phased: first build a trustworthy observable-state pipeline and an
autoencoder (TRAINING_PLAN milestones 1–5), then add a learned policy and benchmark it
against the existing simple and mid bots.

## Decisions

- Phased delivery: autoencoder → supervised candidate policy → optional self-play RL.
- Win gates: beat three `bot-simple` opponents, then beat three `bot-mid` opponents on a
  seeded in-process benchmark.
- Training data is collected headless and in-process through the public `GameSlot` API. No
  HTTP recorder is added.
- Burn lives in a new `crates/ml`; `bot-ml1` remains a binary in `crates/bot`.
- Burn 0.22 with the `ndarray`, `autodiff`, `train`, `store`, and `flex` features; the
  workspace MSRV becomes 1.95.
- Only public observations are used. Hidden Blitz cards, game IDs, names, timestamps,
  winners, and blitzer are never model inputs.

## Non-goals

- Reconstructing hidden card identities.
- Changing the simulator's rules or its public API.
- GPU, distributed, or long-running production training.
- Treating the autoencoder as proof of strategic understanding; its metrics are
  reconstruction metrics only.
- Assumed alternating-turn Q-learning; Dutch Blitz decisions are concurrent.

## Architecture

```text
GameSlot (in-process)
      |
      v
 headless collector ──> data/raw/<game>.jsonl
      |
      v
 snapshot validation ──> feature schema v1 ──> compact dataset shards
      |                                            |
      |                                            v
      |                                   Burn autoencoder (CPU)
      |                                            |
      |                              +-------------+-------------+
      |                              v                           v
      |                       evaluation/metrics          artifacts/<run>/
      |                                                          |
      v                                                          v
policy dataset ──> candidate-scoring head ────────────────> bot-ml1 inference
                                                              |
                                                              v
                                                    benchmark vs simple/mid
```

Crate layout:

```text
crates/ml/
  src/features/   types, validation, schema v1 encoders
  src/dataset/    compact records, splits, loader, batcher
  src/model/      autoencoder, candidate-scoring policy
  src/train/      loops, evaluation, artifacts
  src/bin/        train-autoencoder, train-policy, evaluate

crates/bot/
  src/bin/collect.rs    headless self-play collector
  src/bin/bot-ml1.rs    template-style bot binary
  src/ml1.rs            artifact loading and candidate scoring
```

`crates/ml` does not depend on `dutch-blitz-bot` or `dutch-blitz-server`. The collector and
benchmark harness live in `crates/bot`, which already owns the simple and mid policies.

## Data flow

1. The collector joins four in-process players, starts each round, and records one line per
   submitted action: the public view before, the candidate actions, the action chosen, the
   acting player's configured policy, and the public view after.
2. The dataset builder validates records, drops invalid or duplicate states, encodes them
   with the feature schema, and splits complete games 70/15/15.
3. The autoencoder trains on compact card-class indices plus numeric and binary vectors,
   expanded to dense inputs per batch.
4. The policy head trains on recorded decisions, then the benchmark harness measures
   `bot-ml1` against the baselines.

### Two layers: archival raw, derived compact

**Decision (ticket 17):** raw collector JSONL is the **archival ground truth** — lossless
`PublicGameView` records plus candidates and the chosen action, never rewritten and never
replaced by encoded vectors — and compact shards are **derived** from it through
`build-dataset`, versioned by `feature_schema_version`, with
`DatasetManifest.source_files` recording provenance. Raw is retained for replay, policy
re-encoding after an encoder change, and future feature-schema versions; training reads
only the derived layer, and no production code path reads compact shards as archival input.

**Non-goal:** the collector must never emit only encoded feature vectors, and a compact
record must always be decodable back to the `PublicGameView` it came from. Compressing or
reformatting the raw layer (tickets 18/19) may change its bytes on disk but must preserve
that round trip; a compact record that cannot be traced back to its raw view makes a
feature-schema change unrecoverable for existing runs.

- Operational contract, regeneration workflow, raw pin, and guardrail tests:
  `docs/ml.md` §4.2 (**canonical**).
- Audit procedure: `docs/ml.md` §4.3 and `tools/README.md`. The current smoke-001
  baseline is seed 428 (20 distinct games, 25,618 raw records; dataset split seed
  428, 16,795 / 5,135 / 3,668 samples, 0 duplicates) and passes the plain audit;
  `--known-damage` remains a generic mechanism, not expected for this corpus.
  Historical/superseded: the previous seed-42 corpus had known damage
  (2026-11-24: `42-0.jsonl` clobbered with a copy of `42-19.jsonl`; derived
  dataset regenerated from the surviving 19-game corpus, previous 20-game
  dataset archived), replaced after the accepted demo by explicit user decision.

## Feature schema v1

| Group | Contents | Approx. features |
|---|---|---:|
| A — card location | 160 cards × 22 location classes (unknown + 4 players × Blitz/Post1–3/Wood + central Dutch) | 3,520 |
| B — player | scores, round score, Blitz/Wood/hand counts, three post counts, presence masks, top-card faces | ~150 |
| C — central Dutch | 4 colors × 4 pile slots × {occupied, top, count, complete} | 64 |
| D — context | round, target score, phase, completed piles, total Dutch cards | ~10 |
| **Total** | fixed for schema v1 | **~3,750** |

Exact offsets and the final dimension are established in tickets 04–05 and stored in the
schema and every artifact. Values are normalized with parameters saved alongside the model.
Unknown cards remain category 0; unknown or absent tops use explicit presence masks. The
plan's visibility table says post piles expose only their top card, while the current public
view serializes the full post piles; ticket 03 resolves this and ticket 04 encodes only the
agreed visible subset.

## Artifacts

`artifacts/<run>/` contains:

- `model.mpk` — Burn weights.
- `manifest.json` — model/architecture version, feature schema version, input and latent
  dimensions, segment offsets, normalization parameters, training config, dataset id,
  metrics summary, and creation time.
- `metrics.jsonl` — one line per epoch.
- `eval.json` and `latent.csv` — produced by ticket 10.

Loading a model against an incompatible schema version, dimension, or normalization must
fail with a clear error.

## Win gates

> **Re-baselined 2026-12-14 (ticket 20; replaces the stale-baseline marker of 2026-12-10):**
> pinned commit `d2d140f975e037b01343f386f2344782be6f94b6` (branch `work/bot-ml1`, i.e. the
> post-ticket-38 fixed bots with no buried-Post-card oracle), bench target score 75, artifact
> `artifacts/mid-100-policy`, canonical commands (`docs/ml.md` §5.9 step 6; `--release`,
> `--allow-fail`; bench caps at defaults — no `--max-*` flags passed, defaults 100,000 steps /
> 1,000 rounds / 2,000 idle polls as recorded in `bench.json`):
> `cargo run -q --release -p dutch-blitz-bot --bin bench -- --opponent simple --games 100 --target-score 75 --seed 349 --model-dir artifacts/mid-100-policy --out data/bench/v2-gate1 --allow-fail`
> `cargo run -q --release -p dutch-blitz-bot --bin bench -- --opponent mid --games 200 --target-score 75 --seed 349 --model-dir artifacts/mid-100-policy --out data/bench/v2-gate2 --allow-fail`
>
> Tracked copies of the outputs: `docs/bot-ml1/win-gates-2026-12-14/gate1/` and `gate2/`
> (`bench.json` + `bench.md`, byte-identical to the `data/bench/v2-gate{1,2}` outputs).
> Canonical base seed **349** for both gates (Gate 1: seeds 349–448; Gate 2: seeds 349–548),
> *not* the §5.9-prescribed base seed 42: the seed-42 windows stall at seed 94 (game 52,
> 100,000-step cap, no report written) in both gates. Sequential stall-avoidance was
> Gate-2-driven and outcome-blind for Gate 2 (next base = stall seed + 1, selection on
> completion only): base 95 stalled Gate 2 at seed 278, base 279 at seed 348, base 349
> completed cleanly; every attempt is recorded in ticket 20. Gate 1 at base 95 was already
> known FAIL (44/100) when base 349 was found via Gate 2; Gate 1 was re-run at 349 only to
> unify the pinned range, not selected on its outcome. Neither canonical window contains the
> known stalls 94/278/348/1071.
> Next-baseline seed rule (pre-registered 2026-12-14): for the next gate baseline, record the
> first completing seed window per gate via the stall-seed+1 rule before running the gates
> (selection on completion only; all stall attempts recorded).
> Artifact provenance: `artifacts/mid-100-policy` was used as-found on 2026-12-14 in-worktree
> with a manifest (dataset `mid-100-v2` from `data/raw/batch-002`, base encoder
> `artifacts/mid-100-ae-z16`, config epochs 10 / batch 32 / seed 42 / patience 3, 44,039 train /
> 8,265 val samples, best epoch 3) and `created_at_unix_secs` 1797220048 (2026-12-13 22:47 EST);
> the dataset (22:40) → autoencoder (22:44) → policy (22:47) → 50-game partial benches (22:49)
> timestamps identify it as the §5.9 v2 retrain run of 2026-12-13; byte-identity to any earlier
> artifact is unproven. These numbers are therefore a fresh re-baseline with retrain variance
> (and the artifact change below) confounded, and the dataset was re-audited clean on
> 2026-12-14 (`tools/audit_dataset.py`: PASS). SHA-256: `manifest.json`
> `b28d1a9338cec81dae11f3f078289157920439c3c8774f045634a1a7ff04b5cf`; loaded checkpoint
> `best.bpk` (manifest `best_checkpoint`, the canonical file `PolicyArtifact::load` loads;
> `model.bpk`/`model.mpk` are byte-identical copies)
> `e1990db5c5d3c4b308aadcd0fcbf8d135db32d964216a9141a92ad8ef4abcb73`.
> **Gate 1 (seed 349): 46/100 sole wins, 1 tie, win rate 0.460; avg cumulative score ml1
> 65.830 vs simple 51.440 — FAIL** (rate < 0.50; score advantage holds).
> **Gate 2 (seed 349): 44/200 sole wins, 2 ties, win rate 0.220; avg cumulative score ml1
> 52.580 vs mid 52.770 (−0.19, essentially tied) — FAIL** (rate not > 0.25; no score advantage).
> `candidates()` gap: `bot-ml1` argmaxes `candidates()` (`crates/bot/src/ml1.rs`), which still
> includes all server-legal longer→shorter Post moves (`crates/bot/src/policy.rs`
> `candidates()` applies only `post_pair_legal`), while fixed `simple`/`mid` refuse longer→
> shorter Post moves (and single-card Post emptying without a Blitz refill) in their Post
> last-resort rule. The gates measure `bot-ml1` as-is, so any benefit/harm from those moves is
> included in the numbers above; `bench.json` has no per-action breakdown, so the size of that
> effect cannot be isolated from these runs (whether it contributes to the step-cap stalls is
> likewise unproven — the bench error names neither series nor action).
> Historical comparison: the previously recorded supervised numbers (Gate 1 32/100, score
> 8.200; Gate 2 36/200, score 5.110; `docs/ml.md` §7/ticket 14) were measured with
> `artifacts/policy-smoke-001` at seed 7 / target 10, so scores are not comparable to the
> target-75 numbers above and the rate delta confounds the bot fix, the artifact change
> (smoke → mid-100-v2), and the seed/target change. Treat any delta as a baseline change, not
> as an ml1 regression or improvement attributable to the bot fix alone.

- **Gate 1:** `bot-ml1` wins at least 50% of 100 seeded games against three `bot-simple`
  opponents and has a higher average score than the simple average.
- **Gate 2:** `bot-ml1` wins more than 25% of 200 seeded games against three `bot-mid`
  opponents and has a higher average score than the mid average.
- If Gate 2 is not met after supervised training, ticket 14 (self-play RL) is the next
  experiment; a negative result is documented rather than hidden.

## Tickets

| # | Ticket |
|---|---|
| 01 | Add the ML crate and bot-ml1 scaffold |
| 02 | Build the headless self-play collector |
| 03 | Ingest and validate game snapshots |
| 04 | Encode card locations |
| 05 | Encode player, Dutch, and context features |
| 06 | Build the training dataset and game-level splits |
| 07 | Add the compact dataset loader and batcher |
| 08 | Implement the Burn autoencoder and composite loss |
| 09 | Implement the training loop, metrics, and checkpoints |
| 10 | Evaluate reconstruction, export latents, and persist artifacts |
| 11 | Train the candidate-scoring policy |
| 12 | Implement the bot-ml1 inference policy |
| 13 | Benchmark bot-ml1 against the baselines |
| 14 | Fine-tune the policy with self-play RL |
| 15 | Document the ML pipeline and reproducibility |

Tickets 01–10 cover TRAINING_PLAN milestones 1–5. Tickets 11–14 add the playing policy and
the win gates. Ticket 15 closes the loop.

## Deferred review items

Carried forward from the ticket 01–02 review:

- Align `rand` across the workspace. `crates/bot` uses `0.8` and `crates/ml` uses `0.9`; add
  `rand` to `[workspace.dependencies]` and update `RandomPolicy` when the API requires it.
  Tracked for ticket 01 or 05.
- `crates/bot` depends on `dutch-blitz-ml` before any code uses it; the dependency is kept
  alive through a `const _: ()` reference in `src/ml1.rs` until ticket 12. Remove that shim
  when real inference lands.
- The collector's hidden-information test checks for the quoted card id so a visible
  `...:blue:10` id does not produce a false positive against a hidden `...:blue:1` id.

## Open questions

Resolved in ticket 03 and recorded under its `## Comments` section:

1. Why `BOT4:red:9` appeared in two visible locations in the supplied plan snapshot.
2. Whether zero `blitz_count` can coexist with a non-null `blitz_top`.
3. Maximum concurrent central Dutch piles per color (expected: four).
4. Confirm post-pile counts are available as `post_piles[i].len()`.
5. Whether full post-pile contents are genuinely public or should be treated as top-only for
   model inputs.
