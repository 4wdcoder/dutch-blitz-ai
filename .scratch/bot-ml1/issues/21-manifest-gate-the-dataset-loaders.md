# 21: Manifest-gate the dataset loaders

**What to build:** Make the two-layer boundary (ticket 17) an API invariant instead of a
convention: `load_shards` / `load_split` / `Batcher::from_dir` must require and parse
`DatasetManifest`, and the `dataset_identity` manifest-less fallback must be deleted.

**Blocked by:** 17: Keep the raw collector logs as the archival ground truth.

**Status:** ready-for-agent

## Why

Ticket 17 documents the layers, but at the library API level "three shard files" is treated as a
dataset: the loaders never read `manifest.json`
(`crates/ml/src/dataset/loader.rs:317-342`, `:621-638`), and `dataset_identity` has an explicit
`NotFound` fallback that fabricates `FeatureSchema::VERSION` and default normalization for a
manifest-less directory (`crates/ml/src/train/runner.rs:375-389`). So "compact is versioned by
schema and carries provenance" is prose, with a documented bypass — a raw directory or a
provenance-stripped shard set loads anyway and fails later (or silently trains with defaults).

## What to do

- [ ] `load_shards` (and the split/batcher entry points built on it) require a parseable
      `DatasetManifest` and return a clear "not a dataset" error when it is missing or invalid —
      a raw dir must fail at the door, not deep in `Sample::from_json`.
- [ ] Delete the `NotFound` fallback in `dataset_identity`
      (`crates/ml/src/train/runner.rs:375-389`); schema version and normalization always come from
      the manifest.
- [ ] Keep `DatasetManifest.source_files` provenance populated (ticket 17 note).

## Acceptance criteria

- [ ] Loading a directory without `manifest.json` fails with an explicit manifest-missing error
      from every public entry point.
- [ ] `dataset_identity` has no fabricated-defaults path; schema mismatch is refused before the
      first batch.
- [ ] Existing tests (including ticket 17's `rebuild_smoke`) still pass; new tests cover the
      missing/invalid-manifest paths.
- [ ] `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
      `cargo test --workspace` pass.

## Notes

- Suggested by the ticket-17 architecture review as the cheapest structural step; no data on disk
  changes.
