# 15: Document the ML pipeline and reproducibility

**What to build:** End-user and maintainer documentation for the ML work: architecture,
feature schema, artifact contract, exact commands, benchmark results, and limitations. Link
it from the root README so the pipeline is discoverable.

**Blocked by:** 01–14.

**Status:** ready-for-agent

- [ ] `docs/ml.md` explains the phased design, the public-observation constraint, the crate
      layout, and the difference between autoencoder reconstruction and playing strength.
- [ ] The feature schema is documented with group sizes, offsets, normalization, masks, and
      the resolved visibility decisions from ticket 03.
- [ ] The artifact manifest fields and compatibility rules are documented, including what
      `bot-ml1` refuses to load.
- [ ] A copy-paste reproduction sequence covers collect → build dataset → train autoencoder →
      evaluate → train policy → benchmark.
- [ ] A model card records training data source, dataset id, schema version, metrics, win
      gates, known limitations, and the fact that hidden cards are excluded.
- [ ] Results from tickets 10 and 13 are summarized in a table, including negative or
      inconclusive outcomes.
- [ ] The root `README.md` links to the new document and shows how to run `bot-ml1`.
- [ ] Documentation commands are checked against the actual CLI flags and `cargo test` passes.
