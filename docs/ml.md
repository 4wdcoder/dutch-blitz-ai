# bot-ml1 — ML pipeline and reproducibility

This document is the maintainer's and end user's guide to the Dutch Blitz machine-learning
work: how it is designed, what the feature and artifact contracts are, how to reproduce every
stage from the CLI, what the recorded results actually show, and how to read the training
graphs. It covers tickets 01–16 of `.scratch/bot-ml1/spec.md`.

> **Read this first:** the autoencoder's metrics are **reconstruction** metrics. A low loss
> does not mean the model understands strategy, plays well, or has learned anything about
> hidden cards. Playing strength is measured only by the seeded benchmark (ticket 13/14).

## 1. Design

### 1.1 Phased delivery

The work is deliberately staged so each phase produces a verifiable artifact before the next
one depends on it.

| Phase | Tickets | Deliverable |
|---|---|---|
| 1 — observable-state foundation | 01–03 | `dutch-blitz-ml` crate, headless collector, typed validation of public snapshots |
| 2 — feature encoding and data | 04–07 | feature schema v1 encoders, game-level 70/15/15 dataset, compact loader/batcher |
| 3 — representation learning | 08–10 | Burn CPU autoencoder with composite reconstruction loss, training loop, evaluation, latent export, artifact loader |
| 4 — playing policy | 11–13 | supervised candidate-scoring head, `bot-ml1` inference, seeded benchmark against `bot-simple` / `bot-mid` |
| 5 — optional RL | 14 | experimental self-play policy-gradient fine-tuning and supervised-vs-RL comparison (no promotion) |
| 6 — reproducibility tooling | 15–16 | this document, dataset audit, training-curve plots and tracked run index |

The phased boundary matters: phase 3 answers "can we encode and reconstruct visible states?";
phase 4 answers "can a model choose actions that win?". The first question being answered
positively is **not** evidence for the second.

### 1.2 Public-observation constraint

Every model input comes from `PublicGameView`, i.e. exactly what a player at the table can
see. The collector drives four in-process players through the public `GameSlot` API; there is
no HTTP recorder and no privileged state in the training path.

Explicitly **excluded** from model inputs: hidden Blitz/Post/Wood card identities, buried
post-pile card identities, game IDs, player names, timestamps, state version, winners, blitzer
and any other post-game outcome. Full post-pile contents *are* serialized by the server and
are used by validation for identity checks, but the feature encoder deliberately keeps only
the three exposed tops per player; buried cards are encoded as location class `0` (unknown).

Implementation evidence: `features::validation` rejects duplicate visible card IDs and
inconsistent counts rather than repairing them; `features::card_encoder` leaves unseen cards
at class 0; `state_encoder::tests::no_terminal_outcome` asserts that changing winners/blitzer
does not change the encoded vector.

### 1.3 Crate layout

```text
crates/ml/                         (dutch-blitz-ml; Burn stays here)
  src/features/     schema.rs, validation.rs, card/player/dutch/context/state encoders,
                    candidate_encoder.rs (40-float action layout, ticket 11)
  src/dataset/      builder, split, integrity, store, loader/batcher, policy-sample filter
  src/model/        autoencoder.rs, policy.rs
  src/train/        runner.rs, eval.rs, artifact.rs, policy.rs, selfplay.rs
  src/bin/          build-dataset, evaluate, train-autoencoder, train-policy,
                    train-selfplay, latent-comparison
crates/bot/                        (dutch-blitz-bot)
  src/bin/collect.rs               headless self-play collector
  src/bin/bot-ml1.rs               model-driven bot binary
  src/bin/bench.rs, bench.rs       seeded in-process benchmark + gates
  src/bin/bench-compare.rs         supervised-vs-RL comparison
  src/ml1.rs                       artifact loading, candidate scoring, fallback policy
```

`bot-ml1` never imports Burn: `dutch_blitz_ml::PolicyArtifact` accepts and returns protocol
types and plain `Vec<f32>` scores. The one historical exception to the original layering note
is ticket 14: the self-play driver lives in `crates/ml` and therefore added dependencies on
`dutch-blitz-core`, `dutch-blitz-server`, `tokio` and `uuid`. No cycle was introduced.

### 1.4 Reconstruction quality is not playing strength

- The **autoencoder** is trained unsupervised to reproduce the input vector. `total/card/
  binary/numeric` losses, card top-1, binary accuracy and numeric MAE say how faithfully it
  rebuilds *visible* features. They say nothing about which action to take.
- The **policy** is trained supervised on actions recorded from a `mid`-policy seat. Its NLL
  and top-1 accuracy measure imitation of those recorded decisions, not wins.
- **Playing strength** is measured only by `bench` / `bench-compare`: seeded, in-process games
  where `bot-ml1` sits in seat 0 and three baseline bots fill the other seats. See §7.

The recorded results are a good illustration: the smoke autoencoder reached a test total loss
of ~1.53 and the policy reached ~0.98 top-1 accuracy, yet the benchmark gates did **not**
pass and the RL fine-tune was a negative result.

## 2. Feature schema v1

The schema version is `ml-feature-schema-v1` (`FeatureSchema::VERSION`). The dense vector has
**3745** dimensions (`FeatureSchema::V1_INPUT_DIM`), split into four fixed, contiguous groups.
Offsets and lengths are stored in every autoencoder manifest (`group_offsets`) and checked on
load.

| Group | Offset | Length | Contents |
|---|---:|---:|---|
| `card_location` | 0 | 3520 | 160 cards × 22 one-hot location classes |
| `player` | 3520 | 152 | 4 seats × 38 features |
| `central_dutch` | 3672 | 64 | 4 colours × 4 pile slots × 4 features |
| `context` | 3736 | 9 | game-level context |
| **Total** | | **3745** | |

Compact dataset records store 160 `u8` card classes, **88 numeric** values and **137 binary**
values (225 non-card values interleaved back into group order by the `noncard_is_binary()`
mask). The autoencoder expands the card classes to one-hot logits per batch.

### 2.1 Card identity and location (group A)

Card identity index:

```text
index = seat * 40 + color_index * 10 + (number - 1)
color_index: blue=0, red=1, yellow=2, green=3
```

Seat comes from the public player list, so player list order does not affect the encoding.
Location classes:

| Class | Meaning |
|---:|---|
| 0 | unknown / hidden |
| 1–5 | seat 0: Blitz, Post1, Post2, Post3, Wood |
| 6–10 | seat 1: same five slots |
| 11–15 | seat 2: same five slots |
| 16–20 | seat 3: same five slots |
| 21 | any central Dutch pile |

Only visible tops are encoded for Blitz/Post/Wood. Every card in a central Dutch pile gets
class 21. Buried post-pile cards and unseen cards stay class 0.

### 2.2 Player features (group B)

Each seat occupies 38 slots. The encoder's `base = seat * 38` is **local to group B**; the
corresponding **absolute** dense offset is `3520 + seat * 38`:

| Slots | Feature | Normalization |
|---|---|---|
| +0 | score | `score / max(target_score, 1)` (not clamped) |
| +1 | round score | `round_score / max(target_score, 1)` (not clamped) |
| +2 | Blitz count | `clamp(count / 10, 0, 1)` |
| +3 | Wood count | `clamp(count / 30, 0, 1)` |
| +4 | hand count | `clamp(count / 30, 0, 1)` |
| +5..+7 | Post pile counts (first 3 piles) | `clamp(len / 10, 0, 1)` |
| +8, +9 | Blitz / Wood presence masks | binary 0/1 |
| +10..+12 | Post-top presence masks | binary 0/1 |
| +13..+17 | Blitz top: 4-colour one-hot + `number / 10` | 1 binary one-hot group + 1 numeric |
| +18..+22 | Wood top: same layout | |
| +23..+27, +28..+32, +33..+37 | Post 1/2/3 tops: same layout | |

An absent top yields presence mask 0 and all five value slots 0 — no sentinel card identity.
Note the **score and round-score inputs are already present** in schema v1; they are the
`score/target` and `round_score/target` values referenced by the ticket 16 notes.

### 2.3 Central Dutch features (group C)

`dutch_encoder.rs` computes `local_base = (color_index * 4 + slot) * 4` for 16 slots in
protocol pile-creation order. That base is **local to group C** (0-based), so it maps to the
**absolute** dense offset `3672 + local_base` — equivalently `3520 + 152 + (color_index * 4 +
slot) * 4`, matching the `central_dutch` offset of 3672 in the §2 table. The `+0..+3` offsets
below are relative to that slot base:

| Offset | Feature |
|---|---|
| +0 | occupied (binary) |
| +1 | top number / 10 (numeric, clamped) |
| +2 | card count / 10 (numeric, clamped) |
| +3 | complete (binary) |

### 2.4 Context features (group D)

The **absolute** dense-vector base is `3736` (= `3520 + 152 + 64`), matching the `context`
group offset in the §2 table and `off_d = off_c + DUTCH_GROUP_LEN` in `state_encoder.rs`:

| Offset | Feature | Normalization |
|---|---|---|
| +0 | round | `clamp(round / 10, 0, 1)` |
| +1 | target score | `clamp(target / 100, 0, 1)` |
| +2..+6 | phase one-hot | waiting=0, ready=1, in_progress=2, round_over=3, finished=4 |
| +7 | completed pile count | `clamp(completed / 16, 0, 1)` |
| +8 | total Dutch cards | `clamp(total / 160, 0, 1)` |

### 2.5 Normalization parameters

Stored in the serializable `Normalization` value and copied from the dataset manifest into
each run manifest. Defaults:

| Parameter | Default |
|---|---:|
| `max_round` | 10 |
| `max_target_score` | 100 |
| `max_blitz_count` | 10 |
| `max_wood_count` | 30 |
| `max_hand_count` | 30 |
| `max_post_count` | 10 |
| `max_dutch_pile_count` | 10 |
| `max_completed_piles` | 16 |
| `max_total_dutch_cards` | 160 |

Counts and progress features are clamped to `[0, 1]`; score ratios are deliberately **not**
clamped. Divisions guard against zero by using `max(value, 1)`. Normalization is dataset
metadata, not a constant that loaders hard-code: `validate_manifest` does not reject custom
values, but `load_with_dataset` requires artifact and dataset normalization to agree, and
`bot-ml1` additionally requires a policy artifact's normalization to match the encoder
compiled into the binary.

### 2.6 Resolved visibility decisions (ticket 03)

The five open questions from `docs/TRAINING_PLAN.md` §15 were resolved as follows:

1. **Duplicate `BOT4:red:9` in the plan snapshot.** No duplicate visible ID occurs in 415
   collected transitions. `apply_action` removes a card from its source before adding it to a
   Dutch pile. The plan snapshot was synthetic/stale; validation now rejects duplicate visible
   IDs.
2. **Zero Blitz count with non-null top.** Never observed. Validation requires `blitz_top`
   (and `wood_top`) to be `None` exactly when the corresponding count is zero.
3. **Maximum concurrent Dutch piles per colour.** Four; validation rejects more.
4. **Post-pile counts.** Available as `post_piles[i].len()`. Four-player games have 3 post
   piles per player; two-player games have 5. **Schema v1 encodes only the first 3**, so a
   two-player game's 4th and 5th post piles are silently dropped from group A/B. Use four
   players when collecting data.
5. **Full post-pile contents.** Genuinely public in the serialized view (`build_view`
   serializes every card), and validation uses them for identity checks. Feature encoding
   intentionally keeps the plan's **top-only** rule: buried post cards remain class 0 while
   the full contents stay in the raw snapshot for later work.

## 3. Artifact contract

Each training stage writes a self-contained run directory `artifacts/<run>/`.

### 3.1 Autoencoder artifacts

Produced by `train-autoencoder`, extended by `evaluate`:

| File | Purpose |
|---|---|
| `best.bpk` | **Canonical checkpoint** — lowest validation total loss; used by `Artifact::load`, `evaluate` and `train-policy` |
| `last.bpk` | Most recent epoch's weights |
| `model.bpk`, `model.mpk` | Byte-for-byte compatibility copies of `best.bpk` |
| `best_optimizer.bpk`, `last_optimizer.bpk` | Adam state |
| `metrics.jsonl` | One JSON object per epoch (also flat compatibility aliases such as `train_total`) |
| `config.json` | Fully resolved `TrainingConfig` |
| `manifest.json` | `RunManifest` (fields below) |
| `eval.json` | Test metrics + provenance, written by `evaluate` |
| `latent.csv` | `game_id,state_version,round,phase,z0..zN-1`, encoder only |

`RunManifest` fields: `artifact_version` (`ml-train-artifact-v1`), `model_version`
(`ml-autoencoder-v1`), `normalization`, `group_offsets`, `test_metrics` (added by `evaluate`),
`dataset_id`, `feature_schema_version`, `input_dim`, `model` (`AutoencoderConfig`: input/latent
dims and hidden widths), `config`, `train_samples`, `val_samples`, `epochs_completed`,
`best_epoch`, `best_validation`, `last_validation`, `best_checkpoint`, `last_checkpoint`,
`created_at_unix_secs`. Ticket-09 manifests lacking `model_version`, `normalization`,
`group_offsets` or `test_metrics` are still accepted (serde defaults).

`EvalRecord` (`eval.json`) records `artifact_version`, `model_version`, `dataset_id`,
`feature_schema_version`, `split` (`test`), `checkpoint` (the file actually loaded), `seed`,
`batch_size`, the full metric breakdown (`overall`, `by_phase`, `by_round_bucket`) and
`created_at_unix_secs`.

> **Why `model.mpk` is not the real model file:** Burn 0.22 has no MessagePack `Recorder`;
> `.mpk` files cannot be written or read by this version. `model.mpk` and `model.bpk` are byte
> copies of the canonical Burnpack checkpoint `best.bpk`, kept only for the filename in the
> original spec. **`best.bpk` is canonical.**

### 3.2 Policy artifacts

Produced by `train-policy` (and reused by `bot-ml1`, `bench`, `bench-compare` and
`train-selfplay`). Same checkpoint naming convention: `best.bpk` canonical, `last.bpk`,
`model.bpk`/`model.mpk` copies, optimizer records, `metrics.jsonl`, `config.json`,
`manifest.json`. Self-play adds `rl-manifest.json`, `rl-config.json` and
`trajectories.jsonl`; a fresh RL run never overwrites its source artifact.

`PolicyManifest` fields: `artifact_version` (`ml-policy-artifact-v1`), `model_version`
(`ml-candidate-policy-v1`), `feature_schema_version`, `candidate_schema_version`,
`normalization`, `dataset_id`, `raw_dir`, `dataset_dir`, `base_encoder` (`BaseEncoderRef`:
artifact dir, artifact/model versions, feature schema, input/latent dims, normalization,
frozen flag), `config`, `model`, `train_samples`, `val_samples`, `filter_counts`,
`epochs_completed`, `best_epoch`, `best_validation`, `last_validation`, `best_checkpoint`,
`last_checkpoint`, `created_at_unix_secs`, and optional `rl` (only for self-play artifacts).

### 3.3 Compatibility rules

`Artifact::load` (autoencoder) rejects, with a path-bearing error, any of:

- feature schema version ≠ `ml-feature-schema-v1`;
- non-empty model version ≠ `ml-autoencoder-v1`;
- manifest or architecture `input_dim` ≠ 3745;
- zero latent dimension, or config latent dimension ≠ architecture latent dimension;
- invalid architecture or segment layout; non-empty `group_offsets` must equal the canonical
  v1 groups and the groups must cover the input vector;
- missing checkpoint, or a checkpoint with missing/unused/mismatched tensors.

`Artifact::load_with_dataset` additionally requires the dataset manifest to agree on schema,
input dimension, dataset id and normalization. Normalization is deliberately *not* compared
with schema defaults in the manifest check, so a dataset trained with custom constants stays
loadable.

`PolicyArtifact::load` rejects wrong artifact/model/feature/candidate schema versions,
invalid model config, `config.head_hidden` ≠ `model.head_hidden`, an empty base-encoder
reference, base-encoder schema/input-dim/latent/frozen/normalization mismatch with the policy
manifest, and non-finite normalization. `bot-ml1` then calls
`validate_compiled_normalization`, rejecting an artifact whose normalization differs from the
state encoder compiled into the binary (an error naming both normalizations).

### 3.4 What `bot-ml1` refuses, and fallback behavior

Startup is **strict by default**:

- no `--model-dir` → `no policy artifact configured` error;
- unreadable/missing manifest or checkpoint, or any compatibility failure above → startup
  error with a hint; the process exits with failure.

Passing `--fallback` **explicitly** (`mid`, `simple` or `none`) is what authorizes starting
without a valid artifact: a warning is printed and the bot runs on that fallback policy. It
does not silently ignore a bad model when `--fallback` is absent.

At runtime, an empty candidate list, a scoring error, or malformed (short/non-finite) scores
also trigger the configured fallback. The trigger is logged **once per run** ("reported once
per run"), not on every poll. `--fallback mid` is the default; `none` returns no action and
lets the runner's existing simple-policy last resort decide. Ties prefer the first candidate.

## 4. Reproduction

All commands below were checked against the binaries' `--help` output. They assume the repo
root as the working directory, Rust 1.95+ (workspace MSRV) and Python 3 for the tools. No pip
packages are needed. `data/` and `artifacts/` are gitignored; the tracked SVG, run index and
benchmark comparison live under `training/`.

Each step below is described in the same four terms, so you can tell exactly what is happening:

- **Reads** — the files, directories or live services the command consumes.
- **Does** — the transformation it performs.
- **Produces** — the files or side effects it leaves behind.
- **Check** — the result worth looking at before continuing.

The pipeline is strictly layered: `collect` writes raw public snapshots, `build-dataset`
compacts them, the trainers read the compact data plus raw candidates, and the benchmark is the
only stage that plays games for score. Skipping a step or pointing a later step at the wrong
directory is the most common way to get confusing results. Full per-application option
references are in §9.

### 4.1 Collect raw transitions

```sh
# DESTROYS THE ARCHIVAL LAYER — never run this on a corpus you still need.
# `data/raw/` is the lossless ground truth (see §4.2); archive it first:
#   mkdir -p data/raw/_archive && cp -R data/raw/smoke-001 \
#     data/raw/_archive/smoke-001-$(date +%Y%m%d)
# (convention: `<id>-<desc>-<date>`, a leading `_` marks a directory no
# tool should read). Derived datasets are archived the same way under
# `data/dataset/_archive/`. Then wipe only what you intend to rebuild:
rm -rf data/raw/smoke-001 data/dataset/smoke-001 data/dataset/smoke-001-rerun

cargo run --release -p dutch-blitz-bot --bin collect -- \
  --out data/raw/smoke-001 --games 20 --seed 428 --target-score 75 \
  --players 4 --policy-mix simple,mid
```

Flags: `--out`, `--games` (default 20), `--seed` (default 42; the smoke-001 collection passes
428 explicitly), `--target-score` (75), `--players` (4),
`--policy-mix` (default `simple,mid,random`), and `--format v0|v1` (default **v1** since
ticket 19; `v0` writes the legacy explicit record encoding and is kept one release as the
rollback path — compression is independent, both are zstd at write time). Use **four players**: schema v1 has only three
post slots per seat. A larger production-style collection uses more games, e.g. the recorded
65-game / 10,801-record run from ticket 06.

**Reads:** no input files. Each game is created in-process from
`GameConfig::new(players, target_score, seed + game_index)` through the server's `GameSlot`
API; nothing is fetched over HTTP.

**Does:** seats one policy per player, cycling `--policy-mix` by seat index (seat 0 gets the
first name, seat 1 the second, and so on). Each turn picks the first seat that has at least one
legal candidate, lets that seat's policy choose, and submits the action. Every attempt is
recorded, accepted or rejected, and rounds restart automatically until a player reaches the
target score. Only public views and the candidate list are written; hidden cards are never
serialized.

**Produces:** one `<out>/<seed>-<game_index>.jsonl.zst` per game since ticket 18
(zstd-compressed at write time; legacy collections such as the current seed-428
`smoke-001` corpus are plain `.jsonl`) plus `<out>/manifest.json` holding the collection
settings, total record count, `compression` (`format`/`extension`/`level`), `format_version`
(raw record format, ticket 19: `1` by default, `0` with `--format v0`), and per-game
end summaries (scores/winners/blitzer/record count, used by replay listing; summaries
keep UUID winners/scores and count decoded records, so the v1 header line is not counted).
Each decoded line is a `kind: "transition"` record (game id, seed, round, step,
acting player/seat/policy, `observation_before`, labeled `candidates`, `chosen`, `accepted`,
`observation_after`) or a final `kind: "game_end"` record (finished flag, scores, winners,
blitzer) — in v0 files exactly as written; in v1 files (the default) the stored lines are
the compact encoding defined in §4.2, which readers decode back to these records
byte-for-byte in meaning. Per-game and total counts go to stderr.

**Check:** the final line says how many records were written. A high rejected-action share is
informational; the dataset builder deduplicates the repeated snapshots. Pass the outcome to
§4.2.

**Example output size (current seed-428 corpus, ticket 17):** the current `smoke-001` collection
is 25,618 records over 20 game files — 20 distinct games — about 1,281 per game. A fresh
`--games 20` collection would be a *new* 20-game corpus (new game/player UUIDs), not a
reproduction of this one: do not expect re-running this command to reproduce the tracked
`SHA256SUMS` pin or the current dataset.

### 4.2 Build the compact dataset

**This section is canonical** for the two-layer data-flow contract and the regeneration
workflow. The ticket spec (`.scratch/bot-ml1/spec.md` §Data flow) and `DESIGN.md` §8 keep
only the decision record and a one-line pointer here.

**The contract — two layers, never interchangeable:**

| Layer | Path | Role | Rules |
|---|---|---|---|
| **Archival (ground truth)** | `data/raw/<run>/*.jsonl` / `*.jsonl.zst` | Full `PublicGameView` records + chosen action (zstd bytes since ticket 18; decoded records identical) | Never edited, never re-encoded in place, never replaced by feature vectors. Retained for replay, for policy re-encoding after an encoder change, and for future `feature_schema_version`s. Pinned by the tracked `data/raw/<run>/SHA256SUMS`. |
| **Derived (training input)** | `data/dataset/<id>/*.jsonl` | Compact schema-v1 records | Rebuildable from raw through `build-dataset` at any time; versioned by `feature_schema_version`; `manifest.json`'s `source_files` records exactly which raw files it came from. Never edited by hand. |

Non-goal: the collector must never emit only encoded feature vectors — a compact record must
always be decodable back to the `PublicGameView` it came from. Training reads only the
derived layer; nothing in production reads compact shards as archival input.

#### Raw record formats v0 and v1 (ticket 19)

Both formats store the same decoded records; v1 only removes redundancy from the stored
bytes. Readers (`build-dataset`, the policy loader, server replay, and
`tools/audit_dataset.py`) auto-detect the format **per file** from its first line and accept
mixed v0+v1 (and plain+zstd) corpora; the file extension never decides the record format.

**v0 (legacy):** every line is a full record — transitions carry `player_id` and both
`observation_before`/`observation_after` as complete `PublicGameView` objects whose cards are
`{"id": "<uuid>:<color>:<number>", "owner": "<uuid>", "color": ..., "number": ...}` objects.

**v1 (default for new collections):**

- **Header record** — the first line of each game file:
  `{"kind":"header","format_version":1,"game_id":...,"seed":...,"players":[{"seat":0,"player_id":"<uuid>"}, ...]}`
  maps each seat to its player UUID once per game. Readers consume it internally; it never
  reaches validation, the dataset builder, or replay frames.
- **Seat references** — stored records refer to players by seat: the transition drops
  `player_id` (its `seat` plus the header reconstruct it), view `players[]`/`scores[]` use
  `seat` instead of `player_id`, `blitzer`/`winners` are seat numbers, action `card_id`s are
  `"<seat>:<color>:<number>"`, and a `game_end` record's scores/winners/blitzer are seat
  forms likewise. Decoding restores the exact UUIDs, so decoded records are identical to v0.
  Stored v1 transitions therefore do not contain `player_id` at all; decoded in-memory
  records do, carrying exactly the v0 `player_id` values (the policy-training join key).
- **Compact cards** — every visible card is the tuple `[seat, color, number]`
  (color as its string name, e.g. `[0,"red",4]`). Decoding reconstructs
  `{"id": "<uuid>:<color>:<number>", "owner": "<uuid>", "color": ..., "number": ...}`
  exactly. Tuples encode only public view data — no field can carry a hidden card.
- **Omitted duplicate `observation_after`** — a transition omits `observation_after` when it
  equals the next transition's `observation_before` in the same game and round. It stays
  explicit when it differs (same-round exceptions), at round boundaries (the after-view is
  `round_over`, the next before-view starts the next round), and for the last transition of
  a game. Readers backfill a missing `observation_after` from the next **transition**
  (unknown-kind lines are skipped while searching) in the same game and round with **step
  adjacency** (`next.step == current.step + 1`; one-record lookahead in streamed readers)
  and error if no such transition exists — a deleted line can therefore never be silently
  fabricated from a later transition. The header record is only valid as the first
  non-empty line of a file, and its `game_id`/`seed` must match the body records. On the seed-428 corpus this applies to 25,411 of 25,598 transitions:
  **0 same-round exceptions**; all 167 cross-round `after != next.before` pairs are exactly
  the round transitions, and the 20 game-final transitions have no successor — 187 explicit
  `observation_after` values in total.
- **Run manifest** — the collector's `manifest.json` records `"format_version": 1` (`0` for
  `--format v0` rollback output); replay tolerates its absence on legacy runs. The header
  record remains the authoritative per-file signal.
- **Dataset provenance** — `build-dataset` detects each input file's format and records
  `raw_format_versions` in the dataset manifest: the sorted aggregate set of format
  versions seen across all inputs (`[1]` for v1 corpora, `[0, 1]` for mixed v0+v1). This is
  an aggregate-set contract describing the input corpus as a whole (per-file format mapping
  is deferred); `source_files` remains the path list. Pure-v0 builds record the empty set,
  so the field is omitted entirely and legacy all-v0 dataset manifests keep their exact
  bytes (ticket-17 guardrail). Shards are byte-identical for v0 and v1 inputs of the same
  games either way.

Validation always runs on the **decoded** records: duplicate-visible-card and card-owner
checks see the reconstructed `(owner, color, number)` identities exactly as in v0. The
feature schema and dense input are unchanged — v1 is storage only. Measured on a temp
copy of the seed-428 corpus (387,076,516 v0 bytes): omitting duplicate `observation_after`
alone (part A) gives 201,627,507 bytes (−47.9%); the full v1 encoding (parts A–C) gives
60,529,437 bytes uncompressed (6.40× smaller) from the Rust encoder, and 921,411 bytes
with zstd level 10 applied (round-1 measurement correction of the earlier Python-mirror
zstd estimate, 932,713 bytes).

```sh
cargo run --release -p dutch-blitz-ml --bin build-dataset -- \
  -i data/raw/smoke-001 -o data/dataset/smoke-001 \
  --seed 428 --dataset-id smoke-001
```

**Regeneration workflow (canonical form):** the command above is the *only* documented way
to (re)build `smoke-001` — one repeatable `-i <dir>` per raw corpus, one `-o`, fixed
`--seed 428` and `--dataset-id`. Re-run it whenever the encoder, compact record format, or
split RNG changes, then verify with §4.3. Directories are filtered to `*.jsonl` and
`*.jsonl.zst` (mixed plain/zstd runs read transparently; dotfiles such as `.DS_Store`, the
collector `manifest.json`, the `SHA256SUMS` pin, and stray notes like `<seed>-sample.json`
are ignored), so the `-i DIR` form is safe on a real corpus directory.

Flags: positional `[INPUT]...` **or** repeatable `-i/--input`, required `-o/--out`, `--seed`
(default 42; the smoke-001 regeneration passes 428 explicitly), `--dataset-id` (optional; pass
one to avoid `dataset-<seed>` collisions). Output:
`train.jsonl`, `val.jsonl`, `test.jsonl`, `manifest.json`, split 70/15/15 by whole game.

**Reads:** collector JSONL under each input. Directories are scanned recursively and only
`*.jsonl` / `*.jsonl.zst` files that are not dotfiles are read (zstd decompressed
transparently by extension; v0/v1 record formats auto-detected per file by header record,
see the v1 section above); individual files may also be passed (they go through the same
filter). This is the only source of samples; no game is replayed or regenerated.

**Does:** validates every transition, re-encodes `observation_before` into the 3745-float
schema-v1 layout, and writes one compact record per distinct `(game_id, state_version)`.
Duplicate snapshots caused by rejected actions collapse into one sample, records that cannot be
encoded are dropped and counted as excluded, and **whole games** are assigned 70/15/15 with
`--seed`, so no state from a validation or test game can leak into training. The dataset id
defaults to `dataset-<seed>` when `--dataset-id` is omitted.

**Produces:** three compact shards (`train.jsonl`, `val.jsonl`, `test.jsonl`) holding 160 card
classes, 88 numeric values and 137 binary values per record, plus `manifest.json` with the
dataset id, feature schema version, input dimension, normalization constants, group offsets,
split seed, per-split game ids and record counts. A one-line summary (games, samples, excluded,
skipped games, duplicates) goes to stderr.

**Check:** `duplicates > 0` is normal. `excluded_records` or `skipped_games` above zero means
part of the raw input was unusable and is worth inspecting before training. Do not edit the
shards by hand; rebuild from raw data instead. Verify with §4.3.

**Guardrails (ticket 17):**

- **Always-running drift test (any clone):**
  `cargo test -p dutch-blitz-ml --test rebuild_fixture` rebuilds the committed fixture
  corpus `crates/ml/tests/fixtures/raw-run/` through this same `build_dataset` path and
  byte-compares against `crates/ml/tests/fixtures/expected/`. It needs no `data/` and never
  skips, so encoder or record-format drift fails in any clone. Regenerate the fixture bytes
  only after an intentional format change with
  `cargo test -p dutch-blitz-ml --test generate_fixture -- --ignored --nocapture` and
  commit the updated `tests/fixtures/` files.
- **Full-corpus check:** `cargo test -p dutch-blitz-ml --test rebuild_smoke` rebuilds this
  dataset from `data/raw/smoke-001` with seed 428 through the same `build_dataset` code path
  and asserts byte equality of `train.jsonl`, `val.jsonl`, `test.jsonl`, and `manifest.json`
  (the failure message prints the rebuild command above). `data/` is gitignored, so on a
  fresh clone it skips **with a notice** — the notice only shows under
  `cargo test -p dutch-blitz-ml --test rebuild_smoke -- --nocapture`; setting `CI` or
  `DUTCH_BLITZ_REQUIRE_DATA` (any non-empty value) turns a missing corpus into a failure
  instead of a skip, so deleting the guarded dataset can never turn the guard green.
- **Raw pin:** `data/raw/smoke-001/SHA256SUMS` is tracked (`.gitignore` exception) and
  verified by `raw_corpus_matches_tracked_sha256sums` in the same test file — one changed,
  added, removed, or renamed raw file fails. Its header documents the current seed-428
  baseline (and the superseded seed-42 incident below) and how to regenerate it after an
  intentional corpus change.

Raw is the archival layer and is never regenerated from the compact form. **Historical,
superseded damage (previous seed-42 corpus):** `42-0.jsonl` was overwritten on 2026-11-24
with a copy of `42-19.jsonl`, so that corpus covered 19 of its original 20 games; the
previous 20-game dataset is preserved under
`data/dataset/_archive/smoke-001-20games-20261212/`. By explicit user decision after the
accepted demo, that corpus was replaced by the current seed-428 baseline (20 distinct
games, 25,618 raw records; dataset split seed 428, 16,795 train / 5,135 val / 3,668 test
samples, 0 duplicates). No `--known-damage` declaration is expected for the current corpus:
the plain audit (§4.3) should `PASS` (see `tools/README.md`); `--known-damage` remains a
generic mechanism for declaring a deliberate failure on some other corpus.

**Archive convention:** archived corpora and datasets live in `data/raw/_archive/` and
`data/dataset/_archive/` named `<id>-<desc>-<date>` (e.g.
`smoke-001-20games-20261212`); a leading `_` marks a directory that no tool reads.

### 4.3 Audit before training

```sh
cargo run --release -p dutch-blitz-ml --bin build-dataset -- \
  -i data/raw/smoke-001 -o data/dataset/smoke-001-rerun \
  --seed 428 --dataset-id smoke-001

python3 tools/audit_dataset.py \
  --raw data/raw/smoke-001 \
  --dataset data/dataset/smoke-001 \
  --rerun data/dataset/smoke-001-rerun
```

The audit independently re-derives all 160 card classes and 225 non-card values from the raw
public views and compares them with the compact records; `--rerun` checks that two builds from
the same raw input are byte-identical. `PASS` exits 0, `FAIL` exits 1 (do not train on that
dataset), bad input exits 2. Notes (e.g. duplicate records from rejected actions, score ratios
outside `[0, 1]`) are informational. `--known-damage <check-id>` (repeatable) is a generic
mechanism that declares a *deliberate* failure on some corpus and reports it as a note instead
of a failure; naming a check id that does not fail is an error (exit 2) so the flag cannot mask
a real regression. The current seed-428 smoke-001 corpus needs no such declaration — the plain
audit above should `PASS`. (The superseded seed-42 corpus was the historical case that needed
`--known-damage raw.manifest.records`.) See `tools/README.md`.

**Reads:** the raw collector directory (plain `.jsonl` and `.jsonl.zst` raw files; `.zst`
needs Python 3.14+ stdlib `compression.zstd`), the built dataset, and — only with `--rerun` —
a second dataset built from the same raw input with the same flags and seed.

**Does:** recomputes every feature in Python from the raw public views instead of trusting the
Rust encoders, then compares the result with each stored compact record. It also checks
manifest accounting against the files on disk, split disjointness and coverage, card-class
ranges, binary/numeric types, duplicate keys, and (with `--rerun`) byte equality of all shards.

**Produces:** a stdout report only; it writes no files and changes nothing on disk.

**Check:** treat `PASS` as permission to train. `FAIL` means the raw data, builder, or encoder
disagree, and each bullet names a concrete broken invariant. `--rerun` is optional but is the
only way to prove the build is deterministic.

### 4.4 Train and evaluate the autoencoder

```sh
cargo run -q -p dutch-blitz-ml --bin train-autoencoder -- \
  --dataset data/dataset/smoke-001 --out artifacts/smoke-001-z16 \
  --epochs 2 --batch-size 2048 --latent-dim 16 --seed 42

cargo run -q -p dutch-blitz-ml --bin evaluate -- \
  --run-dir artifacts/smoke-001-z16 --dataset data/dataset/smoke-001
```

`train-autoencoder` flags: `--dataset <DIR>` and `-o/--out <DIR>` (both required), `--epochs`
(50), `--batch-size` (128), `--learning-rate` (0.001), `--latent-dim` (16), `--seed` (42),
`--patience` (omit = no early stopping; `0` disables it explicitly).

`evaluate` flags: `-r/--run-dir <DIR>` (required), `-d/--dataset <DIR>` (defaults to the
manifest's dataset), `--seed` (manifest seed), `--batch-size` (256), `--checkpoint`
(`best.bpk`). It evaluates the **test** split, writes `eval.json` and `latent.csv`, and adds
`test_metrics` to the manifest. For a full training run replace `--epochs 2` with the default
50 (or use `--epochs 50 --batch-size 2048` as in ticket 09's recorded 61.92 s CPU run).

**Reads:** `train-autoencoder` reads the dataset directory (`train.jsonl`, `val.jsonl` and
`manifest.json`). `evaluate` reads the run directory plus the dataset's `test.jsonl`, defaulting
to the dataset path recorded in the run manifest.

**Does:** training initializes the autoencoder from `--seed`, shuffles the training split each
epoch, minimizes the weighted `card + binary + numeric` reconstruction loss on CPU, and saves a
checkpoint whenever validation total loss improves. `evaluate` does **not** retrain: it loads
`best.bpk`, measures reconstruction on the held-out test split, and exports one latent vector
per test state.

**Produces:** the run directory from §3.1 — `best.bpk`/`last.bpk`, optimizer state,
`metrics.jsonl` (one line per epoch), `config.json`, `manifest.json` — and then, from
`evaluate`, `eval.json`, `latent.csv`, and a `test_metrics` block added to the manifest.
`metrics.jsonl` is the input for plotting (§4.9).

**Check:** the best epoch is chosen by validation total loss, not by the last epoch. If `eval`
total is much worse than the best validation total, the model is overfitting the training
games. Remember these are reconstruction numbers, not playing strength (§1.4).

### 4.5 Train the supervised policy

```sh
cargo run -q -p dutch-blitz-ml --bin train-policy -- \
  --raw data/raw/smoke-001 \
  --dataset data/dataset/smoke-001 \
  --base-encoder artifacts/smoke-001-z16 \
  --out artifacts/policy-smoke-001 \
  --epochs 2 --batch-size 64 --head-hidden 32 --seed 42
```

Flags: `--raw`, `--dataset`, `--base-encoder`, `-o/--out` (all required), `--epochs` (10),
`--batch-size` (32), `--learning-rate` (0.001), `--seed` (42), `--head-hidden` (comma-separated
widths, default `64`), `--freeze-encoder`, `--patience`, `--teacher` (`mid|pointy|mid+pointy`,
default `mid+pointy`; issue #4). Training keeps accepted decisions from the selected teacher
policies whose chosen action is in the recorded candidate list and splits them by the autoencoder
dataset's game IDs; best checkpoint is lowest validation NLL.

**Reads:** the raw collector JSONL (for `candidates`, `chosen`, `accepted` and the acting
policy), the dataset directory (for the game-level split and the normalization constants), and
the autoencoder run directory given by `--base-encoder` (for the encoder weights and its latent
width).

**Does:** filters to accepted decisions made by the `mid` policy whose chosen action appears in
the recorded candidate list, looks up each decision's game in the dataset manifest to assign it
to train or validation, encodes the state with the base encoder, concatenates the fixed 40-float
candidate encoding, and trains a softmax over however many candidates that state has with
listwise cross-entropy. With `--freeze-encoder` the autoencoder weights stay fixed; otherwise
they are fine-tuned with the scoring head. The dataset normalization must match the base
artifact's, or training refuses to start.

**Produces:** the policy run directory from §3.2 (`best.bpk`, `last.bpk`, optimizer state,
`metrics.jsonl`, `config.json`, `manifest.json`) and a stderr summary with the decision counts,
best epoch, and validation NLL.

**Check:** compare `val.overall.accuracy` with `val.overall.random_baseline` in
`metrics.jsonl`. Accuracy alone is misleading because many decisions have only one or two legal
candidates; the baseline is high for the same reason.

### 4.6 Benchmark against the baselines

```sh
# Gate 1: >= 50% sole wins in 100 seeded games vs three bot-simple opponents
cargo run -q -p dutch-blitz-bot --bin bench -- \
  --opponent simple --games 100 --target-score 75 --seed 42 \
  --model-dir artifacts/policy-smoke-001 \
  --out data/bench/gate1 --allow-fail

# Gate 2: > 25% sole wins in 200 seeded games vs three bot-mid opponents
cargo run -q -p dutch-blitz-bot --bin bench -- \
  --opponent mid --games 200 --target-score 75 --seed 42 \
  --model-dir artifacts/policy-smoke-001 \
  --out data/bench/gate2 --allow-fail
```

`bench` flags: `--opponent {simple|mid}` (simple), `--games` (100), `--target-score` (75),
`--seed` (42), `--model-dir`, `--fallback {mid|simple|none}`, `--out` (default `data/bench`),
`--allow-fail`, `--max-steps` (100000), `--max-rounds` (1000), `--max-idle-polls` (2000).
Without `--allow-fail` the process exits 1 when the requested gate fails; `--allow-fail` still
writes `bench.json` / `bench.md` for experimentation. Gate 1 requires ≥ 0.50 sole-win rate
over ≥ 100 games; gate 2 requires > 0.25 over ≥ 200 games; both require a strictly higher
average cumulative score than the opponents. A baseline calibration series (four mid bots)
is always included.

**Reads:** the policy artifact directory given by `--model-dir`, or nothing when an explicit
`--fallback` is supplied. No server, dataset, or raw file is involved.

**Does:** runs two seeded in-process series. The **primary** series seats `bot-ml1` in seat 0
against three `simple` or `mid` opponents; the **calibration** series seats four `mid` bots and
shows how much of the outcome is just the baseline. Game `i` uses `seed + i`, and each game is
aborted with an error if it exceeds the step, round, or idle-poll cap. The harness aggregates
sole wins, ties, win rate, average cumulative and round scores, per-opponent averages, and
evaluates the requested gate.

**Produces:** `bench.json` (full structured report plus per-game outcomes) and `bench.md` (short
table and PASS/FAIL line) in `--out`, default `data/bench`. A failed gate exits 1 unless
`--allow-fail` was given.

**Check:** read `sole_wins`, `win_rate`, and both average scores, not just the gate verdict. The
calibration series is the control: if four mid bots also win rarely, the seat or game length is
doing more than the model. This stage is the only measure of playing strength (§1.4).

### 4.7 Run the bot

Start the server with a matching `--players` count, then:

```sh
cargo run -p dutch-blitz-bot --bin bot-ml1 -- \
  --server http://127.0.0.1:8080 --name Alice \
  --model-dir artifacts/policy-smoke-001 --fallback mid --rounds 1
```

`bot-ml1` accepts the shared bot flags (`--server`, `--name`, `--join-id`, `--poll-ms`,
`--verbosity`, `--apm`, `--jitter-pct`, `--seed`, `--rounds`) plus `--model-dir` and
`--fallback {mid|simple|none}`. Omit `--fallback` to make a missing/incompatible artifact a
hard startup error; pass it explicitly to opt into fallback-only startup.

**Reads:** a running Dutch Blitz server over HTTP, plus the policy artifact directory if
`--model-dir` is given.

**Does:** joins the server-configured lobby, starts each round, polls the public view, encodes
the state once, scores every legal candidate with the artifact, and submits the highest-scoring
action. If the artifact is missing, incompatible, or inference fails (empty candidate list,
scoring error, malformed scores), it uses `--fallback` and reports the reason **once per run**.
With `none` it submits no action and leaves the decision to the runner's existing last resort.
Otherwise the runner behaves exactly like the other bot binaries.

**Produces:** stdout action logs (`JOINED`, `START`, step blocks, `SCORES`; detail depends on
`--verbosity`) and the submitted actions in the live game. No local files are written. It exits
0 after `--rounds` completed rounds or a finished game, and 1 on a startup or runtime error.

**Check:** start the server with the same `--players` count. Expect one run-level warning if the
fallback was used; repeated per-poll warnings would indicate a bug. This connects to the same
server API as a human client, so it sees only public information.

### 4.8 Optional: self-play RL and comparison

```sh
cargo run -q -p dutch-blitz-ml --bin train-selfplay -- \
  --source-artifact artifacts/policy-smoke-001 \
  --out artifacts/policy-rl-001 \
  --games 2 --updates 2 --learning-rate 0.01 \
  --target-score 5 --seed 7

cargo run -q --release -p dutch-blitz-bot --bin bench-compare -- \
  --supervised artifacts/policy-smoke-001 --rl artifacts/policy-rl-001 \
  --games-simple 100 --games-mid 200 --target-score 10 --seed 7 \
  --out training/bench-compare-spec
```

`train-selfplay` flags: `--source-artifact` and `-o/--out` (required; `--out` must be fresh),
`--games` (4), `--updates` (1), `--batch-size` (32), `--learning-rate` (0.0001),
`--temperature` (1), `--seed` (42), `--target-score` (75), `--train-encoder`, `--max-steps`,
`--max-rounds`, `--max-idle-polls`, `--shaping {off|round_score|dutch_progress}` (off),
`--shaping-weight` (0.01), `--reward-win` (1), `--reward-tie` (0.25), `--reward-loss` (-1).

`bench-compare` flags: `--supervised` and `--rl` (required), `--games-simple` (100),
`--games-mid` (200), `--target-score` (75), `--seed` (42), `--fallback` (mid), `--out`
(`data/bench/compare`), plus the three stall caps. The verdict is **advisory only** — it never
promotes an artifact.

The recorded spec-count command used the exact flags above with target 10 and seed 7; its
reports are tracked at `training/bench-compare-spec/`.

**Reads:** the supervised artifact given by `--source-artifact`. Self-play games are simulated
in-process against three additional copies of the same policy; no server and no raw data are
used.

**Does:** samples actions from the policy softmax at `--temperature` instead of always taking
the argmax, records state/candidates/action/reward/terminal result, assigns outcome rewards
(`--reward-win`, `--reward-tie`, `--reward-loss`) with optional per-seat shaping
(`--shaping {off|round_score|dutch_progress}` and `--shaping-weight`), and applies `--updates`
REINFORCE passes with a mean-return baseline. The encoder is frozen unless `--train-encoder` is
given. The source artifact is opened read-only and the output directory must be new.

**Produces:** a **new** artifact directory containing the usual policy files plus
`rl-manifest.json`, `rl-config.json`, `trajectories.jsonl` and RL metrics. `bench-compare` then
runs both checkpoints through the same gate harness and writes `comparison.json` and
`comparison.md`; it never copies, replaces, or deletes either artifact, and its promotion
verdict is advisory. The recorded spec-count comparison was a negative result (§7).

**Check:** look at the per-gate rate and score deltas, not only the verdict. A higher rate with a
lower average score, or a result below the minimum game count, is not a promotion candidate.

### 4.9 Plot training curves and update the run index

```sh
python3 tools/plot_training.py \
  --run artifacts/smoke-001-z16:ae-z16 \
  --run artifacts/policy-smoke-001:policy \
  --out training/training-curves.svg \
  --csv /tmp/curves.csv \
  --index training/run-index.csv
```

Flags: repeatable `--run DIR[:LABEL]` (required), `--out PATH.svg` (required), `--csv PATH`,
`--index PATH`, `--force` (allow duplicate index rows). The flavor is detected from the metric
shape (`train.card` = autoencoder, `train.overall` = policy), so both flavors can be overlaid.
Re-running with identical inputs is byte-identical. Run `python3 tools/test_plot_training.py`
for the seven unit tests. The panel-by-panel reading guide is in §8 and is also linked from
`tools/README.md`.

**Reads:** each run directory's `metrics.jsonl` for the curves and `config.json` /
`manifest.json` for the legend label, seed, training configuration, and best/final validation
metrics used in the index row. It never modifies the run directory.

**Does:** detects each run's flavor, builds one SVG containing only the panels that flavor
supports, and optionally writes a tidy `run,flavor,epoch,series,value` CSV and appends one row
per run to a tracked index CSV. Mixed autoencoder and policy runs can be overlaid in a single
figure. Output bytes are deterministic for identical inputs, so figures can be committed.

**Produces:** the SVG named by `--out`, an optional CSV named by `--csv`, and optional rows in
`--index` (header created on first use; identical rows are skipped unless `--force`). Exit 0 on
success, 2 on bad arguments or unreadable metrics.

**Check:** open the SVG and read it with §8. If a panel is missing, that run has no such series
(for example, policy panels never appear for an autoencoder run).

### 4.10 Pipeline flowchart and feedback loops

The end-to-end path, with the application name at each stage:

```text
                         ┌─────────────────────────────────────────┐
                         │        bot-ml1 training pipeline        │
                         └─────────────────────────────────────────┘

  (A) data loop
  ┌─────────┐  raw JSONL   ┌───────────────┐  compact shards  ┌─────────────────┐
  │ collect │─────────────►│ build-dataset │─────────────────►│ audit_dataset.py│
  └────┬────┘              └───────▲───────┘                  └────────┬────────┘
       │                           │                                   │ PASS
       │ more games / new seed     │ rebuild after any data change      ▼
       └───────────────────────────┘                        dataset/<id> ready
                                                                        │
  (B) representation loop                                               │
        ┌───────────────────────────────────────────────────────────────┘
        ▼
  ┌───────────────────┐   artifact   ┌──────────┐   metrics   ┌──────────────────┐
  │ train-autoencoder │─────────────►│ evaluate │────────────►│ plot_training.py │
  └─────────▲─────────┘              └──────────┘             └────────┬─────────┘
            │                                                          │
            └──────── change latent / epochs / lr, retrain ◄───────────┘

  (C) policy loop
        dataset + raw JSONL + autoencoder artifact
                          │
                          ▼
                 ┌──────────────┐  policy artifact  ┌───────┐  gate result  ┌──────────┐
                 │ train-policy │──────────────────►│ bench │──────────────►│ bot-ml1  │
                 └──────▲───────┘                   └───┬───┘               └──────────┘
                        │                               │ FAIL
                        └───── add data or tune ◄───────┘

  (D) optional RL branch (experimental)
        policy artifact ──► train-selfplay ──► bench-compare ──► manual promotion
```

Read the diagram left to right. The straight path is one pass. The arrows that go back are the
places where repeating a stage is expected, not a sign of failure.

| Loop | Repeat when | Stages to repeat | Typical change | Stop when |
|---|---|---|---|---|
| **A — data** | The audit fails, or both training and validation curves plateau, or the benchmark is weak despite high imitation accuracy | `collect` → `build-dataset` → `audit_dataset.py` | More games, a new collection seed, a different policy mix | The audit passes and validation curves improve on the larger dataset |
| **B — representation** | Validation loss is flat from the first epoch, rises while training falls, or the policy is weak with good data | `train-autoencoder` → `evaluate` → `plot_training.py` | Latent width, epochs/patience, learning rate, batch size | Best validation loss stops improving |
| **C — policy** | A gate fails, accuracy is close to the random baseline, or one action family is clearly worse | `train-policy` → `bench` → `plot_training.py` | More data, `--freeze-encoder`, head width, learning rate, a better autoencoder | Both gates pass across repeated seeds |
| **D — RL** (experimental) | The supervised gates pass and you want to test whether self-play adds anything | `train-selfplay` → `bench-compare` | Games, updates, learning rate, shaping | No Gate 1 regression and a Gate 2 improvement; otherwise keep the supervised artifact |

Two important properties of these loops:

- They are **not resume loops**. Every `train-autoencoder` and `train-policy` invocation starts a
  new training run; there is no `--resume` flag. The policy initializes from the autoencoder
  artifact named by `--base-encoder`, not from its own previous run. Only `train-selfplay`
  continues from a policy artifact. Repeating a stage means retraining, not continuing.
- Loop A invalidates everything downstream. New games mean a new dataset, a new dataset id, and
  new autoencoder and policy runs. Loop B invalidates the policy (it consumes the autoencoder
  artifact). Loop C is the cheapest: it reuses the dataset and autoencoder.

## 5. Iterative training guide

This section answers the practical question: **should I turn up the settings, or should I feed
the system more games?** In short: treat data as the primary lever, settings as a bounded
secondary lever, and RL as a last experiment. The recorded results already show why — the smoke
policy imitated `mid` at 0.98 top-1 accuracy, but the benchmark gates still failed. Better
imitation of a weak dataset does not create playing strength.

### 5.1 What "iterating" means in this system

There is no online or incremental training. Games are files, not a live feed:

- `collect` writes a raw directory.
- `build-dataset` turns raw directories into compact shards.
- `train-autoencoder` and `train-policy` each start a new training run; the policy initializes
  from the autoencoder artifact, not from its own previous run.
- `evaluate`, `bench`, and `plot_training.py` only measure; they never improve the model.

So an iteration is: **collect a batch → build and audit a dataset → train → measure → change one
thing → repeat**. The loop is cheap enough to run often: the recorded 50-epoch autoencoder run
took about 62 s on CPU for 17.5k samples, and the gate-count comparison at target 10 took about
14 s in release mode. The expensive part is usually the benchmark, not training.

### 5.2 Data first, then capacity

The current smoke dataset is 20 games (seed 428; the previous seed-42 corpus had lost one
raw file on 2026-11-24 and was superseded, see §4.2). That is enough to prove the pipeline works,
not enough to learn a strong policy. Before tuning anything, ask whether the model has seen
enough games.

| Lever | Effect | Cost | When to use |
|---|---|---|---|
| **More games** | Broadest improvement; reduces overfitting and covers more board states | Collection time + retraining | **First choice.** A few hundred games are a more meaningful dataset than a few dozen |
| More epochs | Helps only until validation loss plateaus; afterwards it overfits | Small | After confirming the curves have not plateaued |
| Larger latent / head | More capacity | Small | Only after more data; on ~20 games it mostly memorizes |
| Lower learning rate | Stabilizes noisy or spiking loss | Small | When loss jumps or becomes non-finite |
| Freeze encoder | Less variance, faster policy training | Small | With small datasets, or when the autoencoder is already good |
| RL fine-tuning | Could exceed imitation | Large, high variance | Only after supervised gates pass; currently recorded as negative |

The ordering matters because capacity and epochs cannot recover information that is not in the
data. A 32-wide latent trained on the smoke corpus is not better than a 16-wide latent trained on 200.

### 5.3 The recommended iteration loop

1. **Freeze the comparison.** Choose a split seed and a benchmark seed and keep them for the
   whole comparison. Record the run in `training/run-index.csv`.
2. **Collect a batch.** Use four players, a realistic target score, and a policy mix that
   contains `mid` (the policy imitates `mid` seats). Give the batch its own directory.
3. **Build and audit.** Build the dataset with an explicit `--dataset-id`, then run the audit.
   Do not train on a failing audit.
4. **Train the autoencoder.** Start with latent 16, a fixed epoch budget, and
   `--patience 5` so a plateau stops the run.
5. **Evaluate and plot.** Compare `eval.json` with the best validation metrics and read the
   curves with §8. A large eval-vs-validation gap means overfitting; a flat pair of curves means
   underfitting or a data problem.
6. **Train the policy.** Reuse the autoencoder from step 4. Try the default fine-tuning first;
   if validation NLL rises early, retrain with `--freeze-encoder`.
7. **Benchmark at gate counts.** Use `--allow-fail` for exploration, then rerun without it when
   you want a pass/fail signal. Read the rate and the average score, and compare against the
   four-mid calibration series.
8. **Change exactly one thing.** More data, a different latent, frozen vs unfrozen encoder, or a
   different learning rate — not several at once.
9. **Repeat, then confirm.** A single gate pass at one seed can be luck. Re-run the final
   configuration on at least three benchmark seeds before treating it as an improvement.

### 5.4 Diagnosing what to change

Use the validation curves first and the benchmark second. The benchmark tells you *whether* the
bot is strong; the curves tell you *why* it is not.

| Symptom | Likely cause | Next action |
|---|---|---|
| Train and validation loss both fall, then flatten together | Genuine convergence at current capacity/data | Stop adding epochs; try more data or a slightly larger model |
| Train loss keeps falling, validation flattens or rises | Overfitting | More games; add `--patience`; freeze the encoder in policy training |
| Both curves flat from the start | Learning rate too low, data encoding problem, or saturated model | Raise the learning rate, re-audit the dataset, check normalization |
| Loss spikes or becomes non-finite | Learning rate too high or a data scaling issue | Lower the learning rate 10×; re-audit |
| Policy accuracy near the random baseline | Head is not learning, or candidates carry no signal | Check per-action-type accuracy; more data; a larger head; verify the base encoder |
| Policy accuracy high but benchmark weak | Imitation ceiling: the model copies `mid`, and `mid` is not strong enough | More diverse `mid`/`simple` data, or accept the ceiling; RL is the only implemented path beyond imitation |
| Gate passes at one seed but not another | Result is within noise | More games and repeated seeds; do not promote yet |
| Benchmark errors on a game | Stall cap or invalid actions | Inspect the report; raise the cap only if the game is legitimately long |

### 5.5 Data collection strategy

- **One batch per iteration, one new directory.** A fresh directory keeps the collector
  manifest consistent and makes the audit straightforward. Combining raw directories is
  supported by repeating `-i` on `build-dataset`, but the audit tool takes a single `--raw`
  directory, so audit each batch's own dataset before combining, and treat the union as
  unaudited unless you verify it separately.
- **Use four players.** Schema v1 encodes only three post piles per seat; two-player games lose
  their fourth and fifth piles.
- **Include `mid` in the mix.** The policy filter keeps only `mid` decisions, so a batch of
  only `simple` and `random` seats produces no policy training data (it still produces
  autoencoder data).
- **Keep the target score realistic.** Target 75 matches the benchmark defaults. Lower targets
  are useful for quick smoke runs but change the score dynamics and the length of games.
- **Vary collection seeds across iterations.** New seeds mean new deals, which is the point of
  collecting again. Reusing a seed and directory overwrites the same files.
- **Grow the dataset id, not the old one.** Use `--dataset-id` values like `mid-100-v2` so the
  provenance of every artifact stays readable.

### 5.6 Keeping experiments comparable

- Keep the dataset and its `--seed` fixed while tuning model settings. A different split seed
  changes which games are in validation, so improvements and regressions are no longer
  attributable to the change you made.
- Use validation metrics for selection; leave the test split for the final `evaluate` run.
  Repeatedly checking the test split turns it into a second validation set.
- Benchmark with the same seed for paired comparisons, then repeat the final choice on other
  seeds to estimate variance.
- Record each run in `training/run-index.csv` with a descriptive label. `artifacts/` is
  gitignored; the index and plots are the record that survives cleanup.
- Compare like with like: same target score, player count, opponent kind, and game count.

### 5.7 Promotion and stopping

- **Gate 1** is the minimum bar: at least 50% sole wins over at least 100 games against three
  `simple` bots, with a higher average score.
- **Gate 2** is the stronger bar: more than 25% over at least 200 games against three `mid` bots,
  with a higher average score.
- A checkpoint is a candidate for promotion only if it clears the gate at the requested counts
  **and** the result repeats across seeds. Promotion is manual; nothing in the pipeline replaces
  an artifact automatically.
- Stop iterating on a configuration when validation metrics and the benchmark both plateau, or
  when the cost of more games outweighs the observed gain. At that point a different approach
  (value learning, RL, a new schema) is a bigger lever than another 10 epochs.

### 5.8 What not to do

- Do not increase epochs and expect a better model once validation loss has plateaued.
- Do not run the benchmark only at smoke counts (2–10 games) and conclude anything about
  strength.
- Do not change the feature schema as a "tuning" step. Schema v1 is baked into every artifact;
  a v2 change invalidates old datasets and checkpoints.
- Do not edit dataset shards by hand; rebuild from raw data.
- Do not compare runs trained on different datasets or split seeds as if only the setting changed.
- Do not promote an RL artifact on a single small comparison; the recorded spec-count run was a
  negative result with a `NO` verdict.

### 5.9 A concrete first iteration

This is the smallest useful "more data" iteration. It assumes the smoke data exists and uses a
new raw directory so nothing is overwritten:

```sh
# 1. collect a larger batch (new directory, new seed)
cargo run --release -p dutch-blitz-bot --bin collect -- \
  --out data/raw/batch-002 --games 100 --seed 100 --target-score 75 \
  --players 4 --policy-mix simple,mid

# 2. build and name the dataset
cargo run --release -p dutch-blitz-ml --bin build-dataset -- \
  -i data/raw/batch-002 -o data/dataset/mid-100-v2 \
  --seed 42 --dataset-id mid-100-v2

# 3. audit it
python3 tools/audit_dataset.py \
  --raw data/raw/batch-002 --dataset data/dataset/mid-100-v2

# 4. retrain the autoencoder with early stopping
cargo run -q -p dutch-blitz-ml --bin train-autoencoder -- \
  --dataset data/dataset/mid-100-v2 --out artifacts/mid-100-ae-z16 \
  --epochs 50 --batch-size 2048 --latent-dim 16 --seed 42 --patience 5

cargo run -q -p dutch-blitz-ml --bin evaluate -- \
  --run-dir artifacts/mid-100-ae-z16 --dataset data/dataset/mid-100-v2

# 5. retrain the policy against the new data and encoder
cargo run -q -p dutch-blitz-ml --bin train-policy -- \
  --raw data/raw/batch-002 --dataset data/dataset/mid-100-v2 \
  --base-encoder artifacts/mid-100-ae-z16 --out artifacts/mid-100-policy \
  --epochs 10 --batch-size 32 --seed 42 --patience 3

# 6. benchmark the gates (record the result, even when it fails)
cargo run -q --release -p dutch-blitz-bot --bin bench -- \
  --opponent simple --games 100 --target-score 75 --seed 42 \
  --model-dir artifacts/mid-100-policy --out data/bench/v2-gate1 --allow-fail

cargo run -q --release -p dutch-blitz-bot --bin bench -- \
  --opponent mid --games 200 --target-score 75 --seed 42 \
  --model-dir artifacts/mid-100-policy --out data/bench/v2-gate2 --allow-fail
# Canonical base currently 349 (ticket 20, 2026-12-14; see spec §Win gates and the §7
# re-baseline row): seed 42 aborts at stall seed 94 in bench (100,000-step cap, no report).
# Windows are artifact-specific (stalls are policy-dependent): the issue-#4 paired
# mixed-vs-pointy window completed at base 587 (2026-12-15; see §7).

# 7. record and inspect the curves
python3 tools/plot_training.py \
  --run artifacts/mid-100-ae-z16:ae-v2 \
  --run artifacts/mid-100-policy:policy-v2 \
  --out training/training-curves-v2.svg \
  --index training/run-index.csv
```

Then follow §5.3 step 8: change one thing (for example, `--freeze-encoder`, latent 32, or a
third collection batch) and rerun the same commands with a new run label. `--allow-fail` keeps
these exploratory runs from aborting a script; drop it when you want the process exit code to be
the gate signal (for example in CI).

## 6. Model card

| Field | Value |
|---|---|
| Model | `bot-ml1`: schema-v1 autoencoder (pretraining) + supervised candidate-scoring policy |
| Model versions | `ml-autoencoder-v1` / `ml-candidate-policy-v1` |
| Training data source | Headless in-process self-play through public `GameSlot`; collector `data/raw/smoke-001`, policy mix `simple,mid`; **no HTTP recorder** |
| Dataset id | `smoke-001` (from `build-dataset --dataset-id`) |
| Dataset size | 20 collected games / 25,618 raw records (seed 428, current smoke-001 baseline; supersedes the damaged seed-42 corpus — see §4.2; 65 games / 10,801 records in the larger ticket-06 run); 16,795 train / 5,135 val / 3,668 test samples (25,598 total, duplicates 0). The metrics in this card and §7 were measured on the original seed-42 20-game dataset (17,526 / 3,824 / 3,954 samples; 8,741 train / 1,906 val policy decisions), not retrained on the seed-428 corpus |
| Splits | Whole games, seeded 70/15/15 (`--seed 428` to regenerate the current smoke-001 dataset; the recorded metric runs used seed 42 on the superseded corpus) |
| Feature schema | `ml-feature-schema-v1`, 3745 dims, normalization copied from the dataset manifest |
| Candidate schema | 40 floats per action (action/source/type/index/colour/number/target), variable candidate count, no padding |
| Autoencoder test metrics | total 1.528563; card 1.016572; binary 0.433284; numeric 0.078707; card top-1 0.7325; binary accuracy 0.8221; numeric MAE 0.204005 |
| Policy validation metrics | best val NLL 0.0724622; top-1 accuracy 0.975866; random baseline 0.717104 (2 epochs, head `[32]`, batch 64) |
| Win gates | Gate 1: ≥ 50% sole wins / 100 games vs three `bot-simple`, higher avg score. Gate 2: > 25% sole wins / 200 games vs three `bot-mid`, higher avg score. **Neither met.** |
| Hidden cards | **Excluded.** Buried post-pile cards and unseen cards are class 0; game IDs, names, timestamps, winners, blitzer are never inputs |
| Intended use | Demonstration and research baseline for observable-state representation learning and imitation; not a competitive player |
| Out of scope | Reconstructing hidden cards, GPU/distributed training, alternating-turn Q-learning, production deployment |

### Known limitations

- Training data is a small smoke dataset; every recorded transition is `in_progress`, so
  `eval.json` has only that phase key. Results are not a model-selection study.
- Schema v1 encodes only the first three post piles per seat; two-player games lose two piles.
- Score ratios are unclamped and can fall outside `[0, 1]`; only counts/progress are clamped.
- A fresh collector run produces different UUIDs even with the same seed; determinism is
  checked by rebuilding from the *same raw input*, not by re-collecting.
- Autoencoder losses are reconstruction diagnostics, not strategy or win probability.
- Policy accuracy measures imitation of `mid` decisions, not optimality.
- `candidates()` includes server-legal moves the demonstrators never choose (notably
  longer→shorter Post moves and unrefilled single-card Post moves that fixed `simple`/`mid`
  refuse in `last_resort_move`); `bot-ml1` argmaxes the raw candidate list, so those moves are
  off-distribution extrapolation. Narrowing `candidates()` would change the training
  distribution and invalidate/rebuild datasets — decision deferred (see the ticket-20
  re-baseline row in §7).
- Gates were not passed; the RL fine-tune did not improve the shipped artifact.
- `model.mpk` is a filename-compatibility copy, not a MessagePack model.

## 7. Recorded results (including negative outcomes)

| Ticket / artifact | Result | Interpretation |
|---|---|---|
| 03 — snapshot investigation | No duplicate visible IDs in 415 transitions; max 4 Dutch piles/colour; post counts available; full post contents public but top-only encoded | Resolves the plan's five open questions; strict validation adopted |
| 06 — dataset build | 10,801 records / 65 games; repeat builds with same seed identical | Data pipeline is deterministic |
| 09 — 50-epoch CPU run | 17,526 train + 3,824 val, best epoch 40, val total 1.267043, 61.92 s | Training loop completes at default scale |
| 10 — autoencoder evaluation | 3,954 test samples, total 1.528563, card 1.016572, binary 0.433284, numeric 0.078707, card top-1 0.7325, binary acc 0.8221, numeric MAE 0.204005 | Reconstruction only; **not** playing strength |
| 10 — latent width comparison (`training/latent-dim-comparison.md`) | z=8 validation total 3.8169 vs z=16 3.8199 vs z=32 3.8214 on a tiny deterministic synthetic dataset (seed 42, 3 epochs) | Reproducibility smoke check; differences are small and inconclusive, not a model-selection result |
| 11 — supervised policy | 8,741 train / 1,906 val decisions; best val NLL 0.0725, top-1 0.976 vs random 0.717 | The policy imitates recorded `mid` decisions well on the smoke data |
| 13 — benchmark | Spec-count gates **not executed** there; 2-game smoke (target 5, seed 7) gave 0/2 sole wins, ML avg −0.5 vs simple 7.333, gate1 FAIL (exit 1 without `--allow-fail`) | No evidence of gate-level strength; smoke result is negative |
| 14 — self-play RL (spec-count) | Gate 1: supervised 32/100 (0.320, score 8.200) vs RL 30/100 (0.300, score 7.440). Gate 2: supervised 36/200 (0.180, score 5.110) vs RL 40/200 (0.200, score 4.580). Both gates fail; advisory verdict `NO` | **Negative result:** RL regressed Gate 1 and did not improve Gate 2's score; artifact **not promoted** |
| 14 — smaller RL runs | 3 games / lr 1e-4: no measurable change; 10 games / lr 0.01: Gate 2 rate +0.200 and score +4.600, but both games counts below 100/200 | Inconclusive; recorded rather than hidden |
| 16 — tracked artifacts | `training/run-index.csv` holds one autoencoder and one policy smoke run; `training/training-curves.svg` regenerated deterministically | Curves and index survive `artifacts/` cleanup |
| 20 — win-gate re-baseline (2026-12-14) | Gate 1 (100 vs `simple`, seed 349, target 75, `artifacts/mid-100-policy`): 46/100 sole wins (0.460), avg 65.830 vs 51.440 — **FAIL**. Gate 2 (200 vs `mid`): 44/200 (0.220), 52.580 vs 52.770 (−0.19, essentially tied) — **FAIL**. Tracked evidence in `training/win-gates-2026-12-14/`; spec §Win gates pins commit `d2d140f975e037b01343f386f2344782be6f94b6` | **Re-baseline only:** delta vs the ticket-14 smoke numbers confounds the ticket-38 bot fix, the Dec-13 retrain instance of `mid-100-policy`, and the seed/target change (historical: `policy-smoke-001`, seed 7/target 10). The `candidates()` limitation in §6 Known limitations applies to these numbers |
| Large run (2026-12-15) | 500 games collected (`simple,mid,pointy,simple`, seeds 500–999); 499 used after excluding the churn-jam game `500-276` (37,744 steps, sole audit failure) → 596,393 samples. Autoencoder (`artifacts/large-500-ae-z16`, 50 epochs, best 49): test total 0.9961147, binary acc 0.9082. Mixed-teacher policy (`artifacts/large-500-policy`, 253,624 `mid`+`pointy` decisions): best val NLL 0.238865, accuracy 0.9417 vs random 0.6759 | Reconstruction improves with scale (test total 0.996 vs medium 1.173), but mixed-teacher imitation is worse than the mid-only medium run (0.0245 / 0.985): in pointy-endgame states (~13–14% of teacher decisions) `pointy` never sheds a Blitz card to post while `mid` does 13.1% of the time, and teacher identity is not a model input |
| Issue #4 — pointy-only teacher experiment (2026-12-15) | `--teacher` selection added (default mixed). Pointy-only variant (`artifacts/large-500-policy-pointy`, 126,235 decisions, same data/encoder/hyperparameters): best val NLL 0.331317, accuracy 0.8467, `move_to_post` accuracy 0.209. Paired full canonical gates, final window base 587 (sequential stall-seed+1 shifting 349→422→438→498→587; stalls at seeds 421/437/497/586): mixed Gate 1 42/100 (0.420), avg 66.400 vs 55.457 — **FAIL**; Gate 2 37/200 (0.185), 49.100 vs 55.740 — **FAIL**. Pointy-only Gate 1 0/100, avg −2.430 vs 63.037; Gate 2 0/200, avg −24.505 vs 60.232 — **FAIL**. Calibration identical across variants (20/100, 41/200). Tracked evidence in `training/pointy-teacher-gates-2026-12-16/` | **Decision: keep mixed as the default teacher; pointy-only rejected.** Pointy's endgame predicate (own Blitz lowest and ≤5 at experiment time vs every opponent; the default threshold was later bumped to 9) is poorly represented by the latent, so the pointy-only policy farms in states where it is not ahead and holds Blitz cards to negative round scores. Neither variant passes a gate; mixed Gate 1 passed in intermediate windows (51–52/100 at bases 422/438), so Gate 1 remains near threshold and seed-window dependent |
| Learning curve, cumulative 250-game increments (2026-12-15/16) | 1,000 games collected in 4 batches of 250 (`simple,mid,pointy,simple` at pointy threshold 9, seeds 1000–1999; 4 churn-jam games excluded per batch audit → 996 usable). Per iteration the AE (15 epochs) and mixed-teacher policy were retrained from scratch on cumulative data and benched at fixed base seed 587 (100 vs `simple` + 200 vs `mid` + calibration; no shifting needed). AE test total improves monotonically: 1.1586 (249g) → 1.0746 (498g) → 1.0105 (748g) → 0.9677 (996g). Policy val NLL is flat (0.2768 → 0.2803 → 0.2642 → 0.2776; accuracy ≈0.924–0.932) and bench strength is flat within noise: Gate 1 sole wins 41/36/36/38 per 100 (score diff +12.2/+8.5/+10.4/+8.3), Gate 2 38/38/34/34 per 200 (diff −5.7/−7.3/−6.9/−7.7); calibration constant (20/100, 41/200). Ledger `training/learning-curve-1000.csv`, graph `training/learning-curve-1000.svg` (`tools/record_learning_curve.py`, `tools/plot_learning_curve.py`); total wall 7,724 s | **Data scaling helps reconstruction, not playing strength, in this range:** 4× data improves AE test loss ~16% but imitation of the deterministic teachers is already saturated at 250 games (the mixed-teacher endgame conflict from issue #4 is irreducible label noise, not a data shortage), and bench strength tracks the `mid` ceiling. More games of the same teachers are not the lever; a stronger-than-mid teacher or a different objective is |

## 8. Graph interpretation guide

`tools/plot_training.py` emits one SVG containing only the panels that have data for the runs
passed via `--run`. Panel titles below are **exact** (`PANELS` in `tools/plot_training.py`), as
are the series names. The x axis is always the **zero-based epoch index** from
`metrics.jsonl` — **not game rounds, steps, or wall-clock time**. Solid lines are training,
dashed lines are validation, dotted/dash-dot lines are the random baseline; color identifies
the run label (sorted by label, fixed palette).

A few general rules help when reading the loss/NLL panels:

- **Widening train/val gap.** Training loss falling while validation loss flattens or rises
  means the model is memorizing the training split rather than generalizing (overfitting).
  Prefer the checkpoint with the best validation value (`best.bpk`), not the last epoch.
- **Flat or plateaued curves.** Little or no movement usually means too few epochs, a learning
  rate that is too small, saturated gradients, or a data/encoding problem. A plateau after an
  initial drop can also be a genuine convergence limit — check the artifact's `best_epoch` and
  validation metrics before concluding learning failed.

A policy-specific warning applies to the accuracy and NLL panels taken together:

- **Accuracy up while NLL up (policy).** This is a warning sign of overconfidence/
  miscalibration: more choices are correct, but the model assigns *lower* probability to the
  correct action when it is wrong. Reward predictions that are both accurate and well
  calibrated, not accuracy alone.

### Panel: `Total loss (train/val)`

- Series: `total_train` = `train.total` (solid), `total_val` = `val.total` (dashed).
- Applies to: autoencoder runs only.
- Measures: sample-weighted mean of the composite reconstruction loss,
  `card + binary + numeric` (default weights 1.0 each).
- Units/range: dimensionless per-sample loss, ≥ 0 and unbounded; an untrained model is
  roughly `ln(22) + ln(2) + small MSE ≈ 3.8`, and about 1.53 was observed on the smoke test
  split. Lower is better.
- Reading: both curves should fall; `val` is the generalization estimate and is what selects
  `best.bpk`.
- Positive: steady decline in both, converging to a similar low value.
- Negative/warning: falling train with flat/rising val (overfit); flat curves (not learning);
  non-finite values.
- In plain language: "how badly the model rebuilds a whole visible board, on data it has and
  has not seen — smaller is better on both."

### Panel: `Card loss`

- Series: `card_train` = `train.card` (solid), `card_val` = `val.card` (dashed).
- Applies to: autoencoder runs only.
- Measures: categorical cross-entropy over the 160 cards' 22 location classes.
- Units/range: nats per card, ≥ 0; uniform guessing gives `ln(22) ≈ 3.09`; lower is better.
- Reading: train vs val as above; this group dominates the total because it has the most
  elements.
- Positive: both decline toward near-zero for frequently visible classes.
- Negative/warning: a high floor (hidden cards can never be reconstructed, so some residual
  loss is expected) or a widening gap.
- In plain language: "how well the model predicts where each card is, using only the cards a
  player can actually see."

### Panel: `Binary loss`

- Series: `binary_train` = `train.binary` (solid), `binary_val` = `val.binary` (dashed).
- Applies to: autoencoder runs only.
- Measures: BCE-with-logits over the 137 binary features (presence masks, colour one-hots,
  occupied/complete flags, phase one-hot).
- Units/range: nats per binary feature, ≥ 0; chance ≈ `ln(2) ≈ 0.693`; lower is better.
- Reading: train vs val; this panel is sensitive to whether absent tops and phase flags are
  learned correctly.
- Positive: both curves fall below chance and converge.
- Negative/warning: flat at ~0.69 (no signal learned) or val rising while train falls.
- In plain language: "how well the model gets the yes/no facts right, like whether a pile has
  a visible top."

### Panel: `Numeric loss`

- Series: `numeric_train` = `train.numeric` (solid), `numeric_val` = `val.numeric` (dashed).
- Applies to: autoencoder runs only.
- Measures: mean squared error over the 88 normalized numeric features (scores, counts,
  progress).
- Units/range: squared error in normalized `[0, 1]`-ish units, ≥ 0 and typically < 1;
  score ratios are unclamped so it is not strictly bounded. Lower is better.
- Reading: train vs val; this group is small, so it can move noisily.
- Positive: both fall, e.g. the smoke test reached numeric MSE 0.078707.
- Negative/warning: a flat floor or a spike on val (a normalization mismatch between dataset
  and artifact is a separate load-time failure, but bad scaling can show up here).
- In plain language: "how close the model's predicted counts and scores are to the real ones,
  after normalization."

### Panel: `Policy NLL`

- Series: `nll_train` = `train.overall.nll` (solid), `nll_val` = `val.overall.nll` (dashed).
- Applies to: policy runs only.
- Measures: listwise softmax cross-entropy, `−log P(recorded action | candidates)`; one logit
  per legal action, no padding.
- Units/range: nats, ≥ 0; random choice gives `ln(k)` for `k` candidates; lower is better.
  The smoke policy reached 0.0724622 on validation.
- Reading: `val` selects the best policy checkpoint; train below val is normal, a growing gap
  indicates overfitting to recorded decisions.
- Positive: both decline; validation NLL stays close to training NLL.
- Negative/warning: rising validation NLL, or NLL rising while accuracy rises (see the
  calibration warning above).
- In plain language: "how confident the bot is in the action it was taught to take — lower
  means it assigns more probability to the right move."

### Panel: `Policy accuracy vs random baseline`

- Series: `acc_train` = `train.overall.accuracy` (solid), `acc_val` = `val.overall.accuracy`
  (dashed), `baseline_train` = `train.overall.random_baseline` (dotted),
  `baseline_val` = `val.overall.random_baseline` (dash-dot).
- Applies to: policy runs only.
- Measures: fraction of decisions where the argmax exactly matches the recorded action;
  baseline is `1 / candidate_count` for that decision.
- Units/range: fraction in `[0, 1]`; higher is better. Smoke run: accuracy 0.975866 vs
  baseline 0.717104.
- Reading: accuracy should sit clearly above the baseline; the baseline is high because many
  decisions have only one or two legal actions, so a large accuracy number alone is not
  impressive.
- Positive: accuracy climbs above baseline on both splits and the val/train gap stays small.
- Negative/warning: accuracy near the baseline (no learned preference), a widening gap, or
  **accuracy rising while NLL also rises** (overconfidence/miscalibration).
- In plain language: "how often the bot picks the same move as the recorded mid bot, compared
  with picking a legal move at random."

### Panel: `Learning rate`

- Series: `lr` = `learning_rate` (solid).
- Applies to: both autoencoder and policy runs (and any future flavor).
- Measures: Adam step size recorded for each epoch.
- Units/range: positive step-size multiplier; defaults are 0.001 for `train-autoencoder` and
  `train-policy`, and 0.0001 for `train-selfplay`. No LR scheduler is configured.
- Reading: there is no train/val pair here — a single line per run. A flat line at the
  configured value is the **expected, correct** result; compare runs to confirm which
  learning rate produced the loss curves above.
- Positive: stable at the configured value; a run with a deliberately different rate shows a
  different constant level.
- Negative/warning: an unexpected drop/step (implies config or code changed mid-run) or a zero
  value (no updates).
- In plain language: "the optimizer's step size, shown so you can tell which learning rate the
  other curves belong to; it should be a flat line."

## 9. Applications

This section is a reference manual for every executable in the pipeline, in man-page style. Each
entry lists what the program is for, its synopsis, what it reads and writes, every option, exit
status, and operational notes. All paths are relative to the repo root. Rust binaries are run
through Cargo, so `--` separates Cargo's own flags from the program's flags. "Exit 1" below means
a general runtime error unless a more specific code is listed.

### 9.1 `collect` — headless self-play data collector

**Synopsis**

```text
cargo run --release -p dutch-blitz-bot --bin collect -- [OPTIONS]
```

**Purpose:** generate supervised training data by playing complete four-player games in-process
and recording every public observation, candidate list, action attempt, and final result.

**Reads:** nothing. Games are created directly from `GameConfig`; no server or network is used.

**Writes:** `<out>/<seed>-<game_index>.jsonl.zst` per game (zstd, ticket 18) and
`<out>/manifest.json` (settings, record total, `compression`, per-game summaries).

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--out` | directory | `data/raw` | Output directory; created if missing |
| `--games` | integer | `20` | Number of complete games |
| `--seed` | integer | `42` | Base seed; game `i` uses `seed + i` |
| `--target-score` | integer | `75` | Cumulative score that ends a game |
| `--players` | 2–4 | `4` | Players per game; use 4 for schema v1 |
| `--policy-mix` | comma list of `simple`, `mid`, `random` | `simple,mid,random` | Seat policies, cycled by seat index |

**Exit status:** 0 on success; 2 for an empty mix or unknown policy name; non-zero on I/O
failure.

**Notes:** hidden cards are never recorded. Rejected action attempts are recorded (`accepted:
false`) because the dataset builder deduplicates repeated snapshots. Fresh runs produce new
game/player UUIDs even with the same seed; determinism is verified by rebuilding from the *same
raw input*.

### 9.2 `build-dataset` — compact schema-v1 dataset builder

**Synopsis**

```text
cargo run --release -p dutch-blitz-ml --bin build-dataset -- INPUT... -o DIR [OPTIONS]
cargo run --release -p dutch-blitz-ml --bin build-dataset -- -i DIR [-i DIR]... -o DIR [OPTIONS]
```

**Purpose:** convert collector JSONL into compact, deduplicated, whole-game-split training,
validation, and test shards.

**Reads:** collector JSONL files. Directories are scanned recursively; only `*.jsonl` and
`*.jsonl.zst` files that are not dotfiles are read, decompressed by extension (`.DS_Store`,
`manifest.json`, `SHA256SUMS`, and other stray files in a corpus directory are ignored).

**Writes:** `train.jsonl`, `val.jsonl`, `test.jsonl`, `manifest.json` under `--out`.

| Option | Value | Default | Meaning |
|---|---|---|---|
| `INPUT...` | files/directories | none | Positional inputs; at least one input is required overall |
| `-i`, `--input` | file/directory | none | Repeatable input, combined with positional inputs |
| `-o`, `--out` | directory | required | Output dataset directory |
| `--seed` | integer | `42` | Split seed for the 70/15/15 whole-game split |
| `--dataset-id` | text | `dataset-<seed>` | Stable id copied into every downstream manifest |

**Exit status:** 0 on success; 1 on a build error; 2 when no input is supplied.

**Notes:** duplicate `(game_id, state_version)` records collapse into one sample; unencodable
records are dropped and counted as `excluded`. Splits are by whole game, never by state.
The documented regeneration workflow (§4.2) always uses the `-i DIR` form; it is the
canonical one — a directory input reads only `*.jsonl`/`*.jsonl.zst`, so corpus-directory
junk (`.DS_Store`, `SHA256SUMS`, stray notes) cannot abort or pollute a rebuild.

### 9.3 `train-autoencoder` — representation pretraining

**Synopsis**

```text
cargo run -p dutch-blitz-ml --bin train-autoencoder -- --dataset DIR -o DIR [OPTIONS]
```

**Purpose:** train the schema-v1 reconstruction autoencoder that supplies the state latent for
the policy.

**Reads:** a dataset directory (`train.jsonl`, `val.jsonl`, `manifest.json`).

**Writes:** a run directory (§3.1): checkpoints, optimizer state, `metrics.jsonl`,
`config.json`, `manifest.json`.

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--dataset` | directory | required | Dataset directory |
| `-o`, `--out` | directory | required | New/existing run directory |
| `--epochs` | integer | `50` | Training epochs |
| `--batch-size` | integer | `128` | Samples per optimizer step |
| `--learning-rate` | float | `0.001` | Adam learning rate |
| `--latent-dim` | integer | `16` | Latent width |
| `--seed` | integer | `42` | Weight init and per-epoch shuffle seed |
| `--patience` | integer | omitted (off) | Stop after N non-improving epochs; `0` also disables |

**Exit status:** 0 on success; 1 on error.

**Notes:** CPU only. `best.bpk` (lowest validation total loss) is canonical; `last.bpk` is the
final epoch. Losses are reconstruction diagnostics only.

### 9.4 `evaluate` — test-set metrics and latent export

**Synopsis**

```text
cargo run -p dutch-blitz-ml --bin evaluate -- -r DIR [-d DIR] [OPTIONS]
```

**Purpose:** measure a trained autoencoder on the held-out test split and export latent vectors
for inspection.

**Reads:** an autoencoder run directory and the dataset's `test.jsonl`.

**Writes:** `eval.json`, `latent.csv`, and an updated `manifest.json` with `test_metrics`.

| Option | Value | Default | Meaning |
|---|---|---|---|
| `-r`, `--run-dir` | directory | required | Run directory containing `manifest.json` and a checkpoint |
| `-d`, `--dataset` | directory | manifest's dataset | Dataset holding `test.jsonl` |
| `--seed` | integer | manifest's seed | Batch-order seed |
| `--batch-size` | integer | `256` | Samples per evaluation batch |
| `--checkpoint` | filename | `best.bpk` | Checkpoint file inside the run directory |

**Exit status:** 0 on success; 1 on error (missing checkpoint, empty test split, mismatch).

**Notes:** does not retrain and does not modify weights. `eval.json` includes overall, per-phase,
and early/middle/late-round slices.

### 9.5 `train-policy` — supervised candidate scoring

**Synopsis**

```text
cargo run -p dutch-blitz-ml --bin train-policy -- \
  --raw DIR --dataset DIR --base-encoder DIR -o DIR [OPTIONS]
```

**Purpose:** train the candidate-scoring policy that `bot-ml1` runs, by imitating recorded `mid`
decisions.

**Reads:** raw collector JSONL; dataset manifest (splits and normalization); base autoencoder
artifact.

**Writes:** a policy run directory (§3.2).

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--raw` | directory | required | Raw collector JSONL |
| `--dataset` | directory | required | Dataset directory with game splits |
| `--base-encoder` | directory | required | Autoencoder artifact reused as the encoder |
| `-o`, `--out` | directory | required | Output run directory |
| `--epochs` | integer | `10` | Training epochs |
| `--batch-size` | integer | `32` | Decisions per optimizer step |
| `--learning-rate` | float | `0.001` | Adam learning rate |
| `--seed` | integer | `42` | Per-epoch shuffle seed |
| `--head-hidden` | comma-separated widths | `64` | Scoring-head hidden layers |
| `--freeze-encoder` | flag | off | Train only the head |
| `--patience` | integer | omitted (off) | Stop after N non-improving epochs; `0` disables |
| `--teacher` | `mid`/`pointy`/`mid+pointy` | `mid+pointy` | Seat policies whose decisions are kept (issue #4) |

**Exit status:** 0 on success; 1 on error, including a base/dataset normalization mismatch.

**Notes:** only accepted decisions from the selected teacher policies whose chosen action is in
the recorded candidate list are kept. Best checkpoint = lowest validation NLL.

### 9.6 `train-selfplay` — experimental RL fine-tuning

**Synopsis**

```text
cargo run -p dutch-blitz-ml --bin train-selfplay -- \
  --source-artifact DIR -o NEW_DIR [OPTIONS]
```

**Purpose:** fine-tune a supervised policy with listwise REINFORCE (mean-return baseline) from
seeded self-play; experimental, and never promoted automatically.

**Reads:** the source policy artifact; self-play games run in-process.

**Writes:** a new artifact directory with the usual policy files plus `rl-manifest.json`,
`rl-config.json`, `trajectories.jsonl`, and RL metrics.

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--source-artifact` | directory | required | Supervised policy to start from; read-only |
| `-o`, `--out` | directory | required | New directory; must not exist or must be empty |
| `--games` | integer | `4` | Self-play games recorded before each update pass |
| `--updates` | integer | `1` | Optimizer passes over recorded decisions |
| `--batch-size` | integer | `32` | Decisions per optimizer step |
| `--learning-rate` | float | `0.0001` | Adam learning rate |
| `--temperature` | float | `1.0` | Softmax sampling temperature (higher = more random) |
| `--seed` | integer | `42` | Deals, sampling, and shuffle seed |
| `--target-score` | integer | `75` | Winning cumulative score per game |
| `--train-encoder` | flag | off | Also update the encoder (default frozen) |
| `--max-steps` | integer | `100000` | Abort a game after this many actions |
| `--max-rounds` | integer | `1000` | Abort a game after this many start barriers |
| `--max-idle-polls` | integer | `2000` | Abort a game after this many idle polls |
| `--shaping` | `off`, `round_score`, `dutch_progress` | `off` | Optional per-seat reward shaping |
| `--shaping-weight` | float | `0.01` | Shaping multiplier (term clamped to [-1, 1]) |
| `--reward-win` | float | `1.0` | Reward for a sole win |
| `--reward-tie` | float | `0.25` | Reward for a shared win |
| `--reward-loss` | float | `-1.0` | Reward for a loss or unfinished game |

**Exit status:** 0 on success; 1 on error, including a source/output collision or non-empty
output.

**Notes:** the source artifact is never written. Promotion is a manual decision after reviewing
a `bench-compare` report.

### 9.7 `bench` — seeded baseline benchmark and gates

**Synopsis**

```text
cargo run -p dutch-blitz-bot --bin bench -- [--opponent simple|mid] [OPTIONS]
```

**Purpose:** measure playing strength by seating `bot-ml1` in seat 0 against three baseline bots
over seeded complete games.

**Reads:** a policy artifact via `--model-dir`, or an explicit fallback. No server or dataset.

**Writes:** `bench.json` and `bench.md` under `--out`.

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--opponent` | `simple`, `mid` | `simple` | Baseline policy in seats 1–3 |
| `--games` | integer | `100` | Games per series (primary and calibration) |
| `--target-score` | integer | `75` | Winning cumulative score |
| `--seed` | integer | `42` | Base seed; game `i` uses `seed + i` |
| `--model-dir` | directory | none | Trained policy artifact |
| `--fallback` | `mid`, `simple`, `none` | unset (mid at runtime) | Policy used when the model cannot decide; passing it explicitly also permits benchmarking without an artifact |
| `--out` | directory | `data/bench` | Report directory |
| `--allow-fail` / `--no-gate` | flag | off | Write reports and exit 0 even if the gate fails |
| `--max-steps` | integer | `100000` | Abort a game after this many actions |
| `--max-rounds` | integer | `1000` | Abort a game after this many start barriers |
| `--max-idle-polls` | integer | `2000` | Abort a game after this many idle polls |

**Exit status:** 0 when the requested gate passes or `--allow-fail` is given; 1 when it fails or
on error.

**Notes:** the calibration series (four mid bots) always runs. Passing `--fallback` explicitly is
what permits benchmarking without an artifact.

### 9.8 `bench-compare` — supervised vs RL comparison

**Synopsis**

```text
cargo run -p dutch-blitz-bot --bin bench-compare -- \
  --supervised DIR --rl DIR [OPTIONS]
```

**Purpose:** run both spec gates for a supervised and an RL checkpoint and report deltas plus an
advisory promotion verdict.

**Reads:** two policy artifact directories; games run in-process.

**Writes:** `comparison.json` and `comparison.md` under `--out`.

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--supervised` | directory | required | Supervised artifact |
| `--rl` | directory | required | Self-play artifact; must differ from `--supervised` |
| `--games-simple` | integer | `100` | Gate 1 games |
| `--games-mid` | integer | `200` | Gate 2 games |
| `--target-score` | integer | `75` | Winning cumulative score |
| `--seed` | integer | `42` | Base seed |
| `--fallback` | `mid`, `simple`, `none` | `mid` | Fallback when a model cannot decide |
| `--out` | directory | `data/bench/compare` | Report directory |
| `--max-steps`, `--max-rounds`, `--max-idle-polls` | integers | `100000`, `1000`, `2000` | Stall caps |

**Exit status:** 0 when the comparison is produced (including a `NO` verdict); 1 on an
operational error (bad path, same directory twice, benchmark failure).

**Notes:** never copies, replaces, or deletes an artifact. A `NO` verdict means the RL
checkpoint should not be promoted; promotion is manual.

### 9.9 `bot-ml1` — model-driven bot client

**Synopsis**

```text
cargo run -p dutch-blitz-bot --bin bot-ml1 -- --name NAME [--model-dir DIR] [OPTIONS]
```

**Purpose:** play on a live server using the trained candidate-scoring policy, with a
configurable fallback.

**Reads:** the server's HTTP API and, optionally, a policy artifact.

**Writes:** stdout action logs only; actions are submitted to the server.

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--server` | URL | `http://127.0.0.1:8080` | Server base URL |
| `--name` | text | required | Display name used when joining |
| `--join-id` | text | generated UUID | Idempotency key for the lobby join |
| `--poll-ms` | milliseconds | `250` | Polling interval |
| `--verbosity` | `quiet`, `normal`, `debug` | `normal` | Log detail |
| `--apm` | integer | `30` | Actions per minute; 0 = as fast as possible |
| `--jitter-pct` | integer | `50` | Jitter applied to each action gap |
| `--seed` | integer | none | Deterministic jitter seed |
| `--rounds` | integer | `0` | Stop after N rounds; 0 = play until the game finishes |
| `--model-dir` | directory | none | Policy artifact |
| `--fallback` | `mid`, `simple`, `none` | unset (mid at runtime) | Policy used when the model cannot decide; passing it explicitly also permits startup without an artifact |

**Exit status:** 0 after the requested rounds or a finished game; 1 on a startup or runtime
error, including a missing artifact when `--fallback` was **not** passed.

**Notes:** strict startup by default. Passing `--fallback` explicitly opts into starting without
a valid artifact, with a one-time warning. Ties prefer the first candidate. The bot never sees
hidden cards.

### 9.10 `latent-comparison` — latent-width reproducibility table

**Synopsis**

```text
cargo run -p dutch-blitz-ml --bin latent-comparison -- [OPTIONS]
```

**Purpose:** train and evaluate latent widths 8, 16, and 32 on a tiny deterministic synthetic
dataset, then write a Markdown comparison table.

**Reads:** no external data; the dataset is generated in a temporary directory from `--seed`.

**Writes:** a Markdown file at `--out` (default `training/latent-dim-comparison.md`).

| Option | Value | Default | Meaning |
|---|---|---|---|
| `-o`, `--out` | path | `training/latent-dim-comparison.md` | Output Markdown |
| `--seed` | integer | `42` | Dataset generation, weight init, and shuffle seed |
| `--epochs` | integer | `3` | Epochs per latent width |
| `--batch-size` | integer | `32` | Samples per optimizer step |

**Exit status:** 0 on success; 1 on error.

**Notes:** this is a reproducibility smoke check, not a model-selection experiment. The table is
reconstruction-only and shows differences too small to choose a width from.

### 9.11 `tools/plot_training.py` — training curves and run index

**Synopsis**

```text
python3 tools/plot_training.py --run DIR[:LABEL] [--run DIR[:LABEL]]... --out PATH.svg \
  [--csv PATH] [--index PATH] [--force]
```

**Purpose:** plot per-epoch training metrics for one or more artifact runs and maintain a
tracked run index. Standard library only (no matplotlib or pip).

**Reads:** each run's `metrics.jsonl`, `config.json`, and `manifest.json`.

**Writes:** an SVG; optionally a tidy CSV and index rows.

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--run` | `DIR[:LABEL]` | required, repeatable | Artifact run directory and optional legend label |
| `--out` | path | required | SVG output path |
| `--csv` | path | none | Also write `run,flavor,epoch,series,value` rows |
| `--index` | path | none | Append one row per run to this CSV (header created if missing) |
| `--force` | flag | off | Append even when an identical row already exists |

**Exit status:** 0 on success; 2 on bad arguments or unreadable/malformed metrics.

**Notes:** output is byte-identical for identical inputs. Panels whose flavor is absent are
omitted. See §8 for how to read each panel.

### 9.12 `tools/audit_dataset.py` — independent dataset verification

**Synopsis**

```text
python3 tools/audit_dataset.py --raw DIR --dataset DIR [--rerun DIR]
```

**Purpose:** independently verify that collector output and a built dataset agree with schema v1,
without trusting the Rust encoders.

**Reads:** the raw collector directory, the built dataset, and optionally a second build from the
same raw input.

**Writes:** a stdout report only; nothing on disk is changed.

| Option | Value | Default | Meaning |
|---|---|---|---|
| `--raw` | directory | required | Collector JSONL plus `manifest.json` |
| `--dataset` | directory | required | Dataset from `build-dataset` |
| `--rerun` | directory | none | Second build from the same raw input, for byte comparison |

**Exit status:** 0 all checks pass (notes may still print); 1 one or more concrete failures;
2 bad arguments or unreadable input.

**Notes:** re-derives all 160 card classes and 225 non-card values in Python. Duplicate records
are expected and informational; a `FAIL` means do not train on the dataset.

## 10. References

- Spec and tickets: `.scratch/bot-ml1/spec.md`, `.scratch/bot-ml1/issues/01..16-*.md`
- Experiment plan: `docs/TRAINING_PLAN.md` (milestones 1–5)
- Dataset audit and plotting procedures: `tools/README.md`
- Latent-width table: `training/latent-dim-comparison.md`
- Tracked runs/curves: `training/run-index.csv`, `training/training-curves.svg`
- Benchmark comparison: `training/bench-compare-spec/comparison.{json,md}`
