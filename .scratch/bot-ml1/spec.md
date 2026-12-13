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

> **Stale baseline (2026-12-10):** these gates were measured against the pre-38 `simple`/`mid`
> bots, which illegally read buried Post Pile cards (oracle removed in dutch-blitz-server ticket 38).
> Measured strength change of the fix was within noise at n=300/70, but the gates carry no pinned
> commit or seeds and must be re-run against the fixed bots before their numbers are trusted.
> Re-baseline tracked in `.scratch/bot-ml1/issues/20-re-baseline-win-gates-against-fixed-bots.md`.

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
