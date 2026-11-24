# 15: Document the ML pipeline and reproducibility

**What to build:** End-user and maintainer documentation for the ML work: architecture,
feature schema, artifact contract, exact commands, benchmark results, and limitations. Link
it from the root README so the pipeline is discoverable.

**Blocked by:** 01–14.

**Status:** done

- [x] `docs/ml.md` explains the phased design, the public-observation constraint, the crate
      layout, and the difference between autoencoder reconstruction and playing strength.
- [x] The feature schema is documented with group sizes, offsets, normalization, masks, and
      the resolved visibility decisions from ticket 03.
- [x] The artifact manifest fields and compatibility rules are documented, including what
      `bot-ml1` refuses to load.
- [x] A copy-paste reproduction sequence covers collect → build dataset → train autoencoder →
      evaluate → train policy → benchmark.
- [x] A model card records training data source, dataset id, schema version, metrics, win
      gates, known limitations, and the fact that hidden cards are excluded.
- [x] Results from tickets 10 and 13 are summarized in a table, including negative or
      inconclusive outcomes.
- [x] The root `README.md` links to the new document and shows how to run `bot-ml1`.
- [x] Documentation commands are checked against the actual CLI flags and `cargo test` passes.
- [x] The graphs from ticket 16 are documented panel by panel: what each curve measures, how
      to read it, which trends are positive or negative, and a short plain-language
      interpretation for each.

## Comments

### Implementation notes

- Created `docs/ml.md` with: phased design (tickets 01–16), public-observation constraint
  (hidden cards/game metadata excluded, top-only post encoding), crate layout, and an explicit
  autoencoder-reconstruction vs playing-strength warning backed by the smoke numbers.
- Documented feature schema v1: four groups and exact offsets (0/3520/3672/3736), lengths
  (3520/152/64/9 = 3745), card index/location classes, 38 player slots per seat, Dutch and
  context layouts, 88 numeric + 137 binary split, presence masks, the nine normalization
  constants, unclamped score/round-score inputs, and all five ticket-03 visibility decisions
  (including the two-player post-pile limitation and the `BOT4:red:9` finding).
- Documented the autoencoder and policy artifact files and manifest fields, manifest/dataset
  compatibility rules, the strict `bot-ml1` startup path (schema/version/dim/layout/
  normalization checks), the explicit-`--fallback` opt-in for fallback-only startup, runtime
  fallback triggers, and `best.bpk` as canonical with `model.bpk`/`model.mpk` compatibility
  copies (Burn 0.22 has no MessagePack recorder).
- Added a copy-paste sequence: `collect` → `build-dataset` → optional determinism rebuild +
  `audit_dataset.py` → `train-autoencoder` → `evaluate` → `train-policy` → `bench` (both
  gates) → `bot-ml1` → optional `train-selfplay`/`bench-compare` → `plot_training.py` with
  `--csv`/`--index`. Every flag was checked against the binaries' `--help` output.
- Added a model card (data source, `smoke-001`, schema v1, AE/policy metrics, gate definitions,
  limitations, hidden-card exclusion) and a results table covering tickets 03, 06, 09, 10, 11,
  13, 14 and 16, including the smoke-only dataset, ungated benchmark, inconclusive latent-width
  comparison, and the negative RL result with no promotion.
- Added a panel-by-panel graph guide matching `tools/plot_training.py`'s `PANELS` and exact
  series names: `Total loss (train/val)`, `Card loss`, `Binary loss`, `Numeric loss`,
  `Policy NLL`, `Policy accuracy vs random baseline`, `Learning rate`. It explains units,
  train/val line styles, positive/negative trends, widening gaps, plateaus, the
  accuracy/NLL calibration warning, and the epoch (not game-round) x axis. Linked from
  `tools/README.md` via `#7-graph-interpretation-guide`.
- Linked `docs/ml.md` from the root `README.md` in a new "ML bot (bot-ml1)" section with a
  runnable `bot-ml1` command and added `crates/ml` to the workspace-layout table.
- No Rust behavior changes, CLI flags, schema, or metrics were modified. All changes are
  Markdown documentation plus the ticket bookkeeping above.

### Rusty-reviewer follow-up

- **MUST-FIX — context offset.** §2.4 said the context group starts at 3672; the canonical
  offset is **3736** (`schema.rs` group `context`, `state_encoder.rs` `off_d = off_c +
  DUTCH_GROUP_LEN`, and the `context_encoding` test asserting 3736). Corrected the absolute
  base to 3736.
- **Dutch base reference frame.** §2.3 mixed a group-B-local value with absolute offsets.
  It now states that `(color_index * 4 + slot) * 4` is a 0-based offset **within group C** and
  gives the absolute form `3672 + local_base` (with the `+0..+3` table offsets explicitly
  relative to that slot base). Also clarified §2.2's `seat * 38` as group-B-local with
  absolute equivalent `3520 + seat * 38`. Re-checked every group base against `schema.rs`
  and `state_encoder.rs`: 0 / 3520 / 3672 / 3736, total 3745.
- **Graph guide wording.** "Two general rules apply to every loss/NLL panel" preceded three
  bullets, one of which was policy-specific. Reworded to "A few general rules" and moved the
  accuracy/NLL calibration warning under its own policy-specific heading.
- Re-ran `python3 tools/test_plot_training.py`, `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings`, and `cargo test --workspace`: all pass.
