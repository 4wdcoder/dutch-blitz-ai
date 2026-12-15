# 21: Manifest-gate the dataset loaders

**What to build:** Make the two-layer boundary (ticket 17) an API invariant instead of a
convention: `load_shards` / `load_split` / `Batcher::from_dir` must require and parse
`DatasetManifest`, and the `dataset_identity` manifest-less fallback must be deleted.

**Blocked by:** 17: Keep the raw collector logs as the archival ground truth.

**Status:** ready-for-demo

## Why

Ticket 17 documents the layers, but at the library API level "three shard files" is treated as a
dataset: the loaders never read `manifest.json`
(`crates/ml/src/dataset/loader.rs:317-342`, `:621-638`), and `dataset_identity` has an explicit
`NotFound` fallback that fabricates `FeatureSchema::VERSION` and default normalization for a
manifest-less directory (`crates/ml/src/train/runner.rs:375-389`). So "compact is versioned by
schema and carries provenance" is prose, with a documented bypass — a raw directory or a
provenance-stripped shard set loads anyway and fails later (or silently trains with defaults).

## What to do

- [x] `load_shards` (and the split/batcher entry points built on it) require a parseable
      `DatasetManifest` and return a clear "not a dataset" error when it is missing or invalid —
      a raw dir must fail at the door, not deep in `Sample::from_json`.
- [x] Delete the `NotFound` fallback in `dataset_identity`
      (`crates/ml/src/train/runner.rs:375-389`); schema version and normalization always come from
      the manifest.
- [x] Keep `DatasetManifest.source_files` provenance populated (ticket 17 note).

## Acceptance criteria

- [x] Loading a directory without `manifest.json` fails with an explicit manifest-missing error
      from every public entry point.
- [x] `dataset_identity` has no fabricated-defaults path; schema mismatch is refused before the
      first batch.
- [x] Existing tests (including ticket 17's `rebuild_smoke`) still pass; new tests cover the
      missing/invalid-manifest paths. (Locally `rebuild_smoke` passes by skipping — see Comments.)
- [x] `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
      `cargo test --workspace` pass.

## Notes

- Suggested by the ticket-17 architecture review as the cheapest structural step; no data on disk
  changes.

## Comments

Implemented 2026-12-14 on `work/bot-ml1` (uncommitted; Status left `ready-for-agent` for the lead).

**Design**

- `crates/ml/src/dataset/loader.rs`: new private `require_dataset_manifest(dir)` reads and
  parses `DatasetManifest` (`manifest.json`) and is called first by `load_shards` and
  `load_split`, before any shard is read; `Batcher::from_dir`/`Batcher::load` delegate to
  `load_split`, so every public directory entry point is gated. Errors stay in the loader's
  existing `io::Error` style with path context: missing →
  `NotFound`, "missing dataset manifest.json in <dir>: <dir>/manifest.json is not a dataset
  directory (…)"; unparseable → `InvalidData`, "invalid dataset manifest.json in <dir>: …";
  other read failures keep their kind with "cannot read dataset manifest.json in <dir>: …".
  `load_shard` (single-file API) is unchanged — it is not a directory entry point.
- `crates/ml/src/train/runner.rs`: deleted the `NotFound` fallback in `dataset_identity`
  (no fabricated `FeatureSchema::VERSION`/default normalization/directory-name id). Read
  errors now propagate as `TrainError::io(manifest_path)`, parse errors as
  `TrainError::json(manifest_path)`, and the existing schema-version/dimension
  `InvalidConfig` checks are unchanged. `train_autoencoder` now resolves
  `dataset_identity` before constructing any batcher, so a missing/invalid/mismatched
  manifest is refused before the first batch and before the run directory is created.
- Provenance kept: `builder.rs`/`store.rs` untouched — the builder still collects the input
  files into `source_files` and passes them to `DatasetManifest::new`
  (`builder.rs` source_files collection + manifest construction, verified by reading), and
  the existing `tests/dataset.rs` `source_files` assertions pass in the workspace run.

**Tests (test-first)**

- Updated shard-only helpers to write a minimal valid manifest where loads must succeed:
  loader unit test `works_for_train_val_and_test_splits` and public-API
  `loads_train_val_and_test_shards_from_disk` (`crates/ml/tests/loader.rs`). All other
  training/policy/bench helpers already wrote a manifest (verified by grep; runner/artifact
  `write_dataset`, `tests/policy.rs`, `tests/selfplay.rs`, `crates/bot` bench + `tests/ml1.rs`,
  `latent-comparison`).
- New tests: loader unit `missing_manifest_is_rejected_by_every_entry_point` +
  `invalid_manifest_is_rejected_by_every_entry_point` (kind + message + dir asserted for
  `load_shards`/`load_split`/`Batcher::from_dir`); public-API
  `missing_or_invalid_manifest_fails_at_every_public_entry_point`; runner
  `dataset_identity_without_manifest_errors_instead_of_fabricating_defaults` and
  `missing_dataset_manifest_is_rejected_before_training` (asserts the run dir is not created).
- Red (pre-fix): targeted lib run — 4 failed (`unwrap_err` on `Ok`: shard-only dirs loaded;
  `dataset_identity` returned the fabricated
  `("dataset", "ml-feature-schema-v1", Normalization::default())`; `train_autoencoder`
  trained 2 epochs successfully with no manifest) plus 1 failed public-API test. Green
  (post-fix): all new tests pass (targeted lib 6 passed incl. existing
  `incompatible_dataset_schema_is_rejected` + `works_for_train_val_and_test_splits`;
  `--test loader` 5 passed).

**Verification (exact commands run)**

- `cargo fmt --all` then `cargo fmt --all --check` → OK.
- `cargo clippy --workspace --all-targets -- -D warnings` → OK (no warnings).
- `cargo test --workspace` → all 48 test-result lines `ok`, 0 failed (first run via a
  `| tail` pipeline in the background, then re-run with `pipefail` + tee'd log and grepped:
  no `FAILED`, no non-zero failed counts).
- `cargo test -p dutch-blitz-ml --test rebuild_smoke -- --nocapture` → 5 passed, with
  `[rebuild_smoke] SKIP: corpus absent` notices: **honestly, the byte-compare tests did not
  run locally** — `data/raw/smoke-001/` holds only the tracked `SHA256SUMS` pin and
  `data/dataset/smoke-001/` is absent, so they early-return by design. Nothing under `data/`
  was modified.
- `bash scripts/check.sh` was **not** run as a whole; its parts were run individually with
  stricter/equivalent flags above, plus its unique remaining step
  `cargo check --release -p dutch-blitz-bot --all-targets` → OK.
- `graphify update .` run after the changes.

**Files changed**

- `crates/ml/src/dataset/loader.rs` (manifest gate + unit tests)
- `crates/ml/src/train/runner.rs` (fallback deleted, identity resolved first + unit tests)
- `crates/ml/tests/loader.rs` (manifest-writing helper + public-API gate test)
- this ticket (boxes ticked + these Comments; Status unchanged)

Pre-existing dirty ticket-22 edit and untracked ticket 39 were not touched; nothing committed.

### Review round 1 fixes

Implemented 2026-12-14 (findings 5–8 only, per adjudications 1–4; findings section untouched,
Status still `ready-for-agent`, nothing committed).

- **5. Gate validation beyond parse** — `require_dataset_manifest` now returns `()` (internal
  only; no caller used the parsed value) and validates after parsing:
  `feature_schema_version == FeatureSchema::VERSION`, `dimension == INPUT_DIM`, and non-empty
  `source_files`, else `InvalidData` naming dir + manifest path. No sample-count/game-id
  cross-checks and no `source_files` existence checks (adjudication 1). New unit test
  `manifest_validation_rejects_bad_schema_dimension_and_provenance` mutates each field and
  asserts rejection (kind, needle, dir, manifest path) from `load_shards`, `load_split`,
  `Batcher::from_dir`, and `Batcher::load`.
- **6. Error wording + `Batcher::load` coverage** — invalid-manifest and cannot-read loader
  messages now include the manifest path (`invalid dataset manifest.json in <dir> (<path>): …`);
  `dataset_identity` maps `NotFound` to `<dir> is not a dataset directory: missing dataset
  manifest.json (…)` while preserving the `TrainError::io` manifest path. Unit and public-API
  tests gained `Batcher::load` missing/invalid cases and dir (+ manifest-path) assertions on
  batcher errors.
- **7. Precedence test + honest fixtures** — new runner test
  `schema_mismatch_is_rejected_before_corrupt_shard_is_read`: schema mismatch + corrupt
  `train.jsonl` → `TrainError::InvalidConfig` naming the schema surfaces first and no run dir
  is created (locks the round-0 identity-before-batchers reorder; it was already green on
  arrival as a locking test). Loader unit helper (`manifest_for_shards`/`write_manifest_for`)
  and `crates/ml/tests/loader.rs` helper (`write_manifest_for(&shards)`) now derive
  sample_counts from shard lengths, split game ids from the samples' `game_id`s, and
  `source_files` from the distinct source games — no hardcoded 4/2/2, no empty provenance.
  The runner `write_dataset` helper now derives realistic `source_files` from the games it
  writes (it would otherwise fail the new gate); the same one-line provenance fix was applied
  to the other `Vec::new()` fixture manifests that feed gated loads (`train/artifact.rs`
  tests, `tests/policy.rs`, `tests/selfplay.rs`, `bot/tests/ml1.rs`, `bot/src/bench.rs`,
  `latent-comparison`, and the two `dataset/policy.rs` unit fixtures).
- **8. Escape-hatch docs** — doc comments added: `load_shard` and `read_jsonl` state they do
  NOT require a manifest and directory consumers must use
  `load_shards`/`load_split`/`Batcher::from_dir`; in-memory `Batcher::new`/`for_split`/
  `from_shards`/`from_split_vectors` note they are ungated building blocks. No visibility
  changes.

**Red/green (round 1):** pre-fix targeted runs failed as expected —
`manifest_validation_…`, `invalid_manifest_…` (manifest-path assertion),
`dataset_identity_without_…` (wording assertion), and the public missing/invalid test;
`schema_mismatch_is_rejected_before_corrupt_shard_is_read` passed on arrival (locking test).
Post-fix all targeted tests pass (lib 8 passed incl. precedence + updated missing/invalid;
`--test loader` 5 passed).

**Verification (exact):**

- `cargo fmt --all` + `cargo fmt --all --check` → OK.
- `bash scripts/check.sh` run whole → exit 0 (its `cargo fmt --check`, `cargo clippy
  --workspace --all-targets -- -D warnings`, `cargo test --workspace`, and
  `cargo check --release -p dutch-blitz-bot --all-targets` all passed; 48 test-result lines
  `ok`, 0 failed, no warnings in the log). This subsumes the individually-required
  clippy/test commands above.
- `rebuild_smoke` honesty unchanged: within `check.sh` it reports `ok` by skipping —
  corpus absent locally (`data/raw/smoke-001/` = tracked `SHA256SUMS` pin only), so the
  byte-compare remains unverified here by design (adjudication 4). No `data/` changes.
- `graphify update .` run after the changes.

**Files changed (round 1):** `crates/ml/src/dataset/loader.rs`,
`crates/ml/src/dataset/store.rs` (doc only), `crates/ml/src/train/runner.rs`,
`crates/ml/tests/loader.rs`, plus fixture-provenance one-liners in
`crates/ml/src/train/artifact.rs`, `crates/ml/src/dataset/policy.rs`,
`crates/ml/src/bin/latent-comparison.rs`, `crates/ml/tests/policy.rs`,
`crates/ml/tests/selfplay.rs`, `crates/bot/tests/ml1.rs`, `crates/bot/src/bench.rs`,
and this ticket's Comments. Ticket-22 dirty edit and untracked ticket 39 untouched.

## Review findings

Three parallel reviews (Rusty: fmt/clippy re-ran clean, cargo test denied in-reviewer; architecture:
mergeable as cheapest structural step; researcher: FIT). All ACs MET or honestly PARTIAL:
directory-entry gating + no-fabricated-defaults MET; loader-level schema refusal and
`rebuild_smoke` byte-compare (corpus absent, skips by design) PARTIAL. Aggregated with dispositions.

### Adjudicated by lead

1. **Validate beyond parseability in the gate (round 1, cheap).** The parsed manifest is already in
   hand: check `feature_schema_version == FeatureSchema::VERSION`, `dimension == INPUT_DIM`, and
   non-empty `source_files` inside `require_dataset_manifest` (InvalidData naming dir+path).
   Sample-count/game-id cross-checks against loaded shards are staged to a follow-up (authority
   between `sample_counts` struct and flat fields undecided); do NOT check `source_files` existence
   (builder-machine-local paths would false-reject relocated datasets).
2. **Ungated lanes documented, not demoted.** `load_shard`, `read_jsonl`, in-memory `Batcher`
   constructors remain public building blocks; round-1 documents them as explicit escape hatches
   ("does not require a manifest; directory consumers must use load_shards/load_split") rather than
   demoting (hidden-test compatibility + synthetic-data uses). Ticket AC wording scoped to the three
   directory entry points.
3. **Shared manifest loader deferred.** One `load_dataset_manifest` in `store.rs` replacing five
   hand-rolled readers (+ unified error taxonomy) is the natural follow-up refactor; this ticket
   keeps the per-site checks it already had (runner/policy/artifact keep their schema checks).
4. **`rebuild_smoke` skip honesty stands.** Corpus absent locally; byte-compare unverified here by
   design (loud under CI/`DUTCH_BLITZ_REQUIRE_DATA`). Demo states this plainly; builder untouched.

### Sent back to coder (round 1)

5. Gate validation per adjudication 1 + tests mutating schema version / dimension / empty
   `source_files` at loader level (all entry points reject). After validation, gate may return `()`
   (parsed value no longer discarded-and-needed) — keep or return manifest only if a caller uses it.
6. Error wording consistency: include manifest path in invalid-manifest loader messages; map
   `dataset_identity` NotFound to the same explicit "… is not a dataset directory" guidance
   (path preserved). Add `Batcher::load` missing/invalid cases + dir assertions for batcher errors.
7. Precedence test: schema mismatch + corrupt shard -> schema error first (identity-before-batchers
   reorder locked). Fix test-helper manifests to derive counts/game-ids from actually-written shards
   (no hardcoded 4/2/2 or empty provenance lies).
8. Document escape-hatch lanes per adjudication 2 (doc comments on `load_shard`/`read_jsonl` and
   in-memory Batcher constructors).

### Carried / deferred

- Shared `load_dataset_manifest` + unified error taxonomy (adjudication 3); thread one parsed manifest
  through train paths (3–4× re-reads; static-dir assumption).
- Sample-count cross-checks in loaders (needs nested-vs-flat authority decision); game-id geometry.
- `DatasetDir` validated-once type (artifact-format decision; defer).

## Delivery

Commit `d2d140f975e037b01343f386f2344782be6f94b6` on `work/bot-ml1` — "Manifest-gate the dataset loaders (ticket 21)".

Demo summary (accepted 2026-12-14): directory loaders require parseable manifest.json; schema version/dimension/non-empty source_files validated in gate; dataset_identity fabricated-defaults fallback deleted, identity resolved before batchers; ungated lanes documented as escape hatches; fixture manifests derive from written shards. Whole scripts/check.sh green (rebuild_smoke skips locally, corpus absent — by design). Review findings dispositioned above; shared-loader refactor + count cross-checks carried.

Status: ready-for-demo
