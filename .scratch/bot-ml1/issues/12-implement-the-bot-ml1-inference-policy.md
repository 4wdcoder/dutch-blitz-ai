# 12: Implement the bot-ml1 inference policy

**What to build:** Replace the scaffold `Ml1Policy` with real inference. It loads a ticket
10/11 artifact, encodes the current public view and every candidate, picks the highest-scoring
legal action, and falls back to the mid policy when inference is unavailable.

**Blocked by:** 10: Evaluate reconstruction, export latents, and persist artifacts; 11: Train
the candidate-scoring policy.

**Status:** done

- [x] `bot-ml1` accepts `--model-dir` and a fallback mode (`mid`, `simple`, or `none`); a
      missing artifact is either a clear startup error or an explicit fallback, never a
      panic.
- [x] Startup validates the artifact's schema version, feature dimension, segment layout, and
      normalization against the compiled encoder and fails with an actionable error on
      mismatch.
- [x] Per observation, the policy encodes the state once, scores all `policy::candidates`,
      and returns the argmax action.
- [x] An empty candidate list, an all-invalid candidate set, or an inference error returns
      the configured fallback action and logs the problem once rather than per poll.
- [x] The existing runner output (`JOINED`, `START`, step blocks, scores) is unchanged.
- [x] A unit test covers fallback behavior and score ordering; an integration test runs one
      in-process round with a tiny artifact and asserts that at least one model-chosen action
      is submitted and the bot exits cleanly.
- [x] `cargo fmt --check`, `cargo clippy --all-targets`, and `cargo test` pass.

## Comments

### Implementation

- `crates/bot/src/ml1.rs` is now the real inference policy. `Ml1Policy::new` calls
  `dutch_blitz_ml::PolicyArtifact::load`, which runs the loader's `validate_manifest`:
  artifact/model versions, feature and candidate schema versions (segment layouts), state and
  candidate dimensions, head/latent dims, and base-encoder normalization are all checked
  against the compiled encoders before the model is used. A missing `--model-dir` or an
  unreadable/incompatible artifact returns `Ml1Error` (no panic) with an actionable message.
- Each `choose` maps `policy::candidates` to actions, calls `score_candidates` once (one state
  encoding, one batch of candidates) and returns the argmax action; ties prefer the first
  candidate. Empty candidates, malformed/non-finite scores, or a scoring error use the
  configured fallback (`mid` default, `simple`, or `none`) and emit a single stderr warning
  per run. Inference is reached through a private `CandidateScorer` trait whose production
  implementation is `PolicyArtifact`; no direct Burn dependency was added to `crates/bot`.
- The deferred `const _: () = { let _ = dutch_blitz_ml::FeatureSchema::VERSION; };` shim is
  gone. `runner.rs`, `render.rs`, and the protocol/simulator are untouched.
- CLI (valid artifact):
  `cargo run -p dutch-blitz-bot --bin bot-ml1 -- --server http://127.0.0.1:8080 --name Alice --model-dir artifacts/policy-smoke-001 --fallback mid --rounds 1`
- `--fallback` defaults to `mid` for runtime failures. Passing `--fallback` explicitly is what
  authorizes startup without a valid artifact; e.g.
  `cargo run -p dutch-blitz-bot --bin bot-ml1 -- --name Alice --fallback simple` starts on the
  simple policy instead of failing, while omitting it yields the clear startup error plus a
  hint. `--fallback none` makes `Ml1Policy::choose` return `None` (the runner retains its
  existing simple-policy last resort).

### Tests and verification

- Unit tests in `ml1.rs` use a deterministic fake scorer to cover mid/simple/none fallback,
  empty candidates, one-time warning state, score ordering/tie-breaking, inference errors,
  malformed scores, and missing-artifact startup errors.
- `crates/bot/tests/ml1.rs` generates a tiny but valid policy artifact in a `tempfile`
  directory through public `dutch_blitz_ml` training APIs (`train_autoencoder` +
  `train_policy`), starts an in-process HTTP server, and runs `bot-ml1` against a `bot-mid`
  opponent. It asserts clean exit, unchanged `JOINED`/`START`/`SCORES` output, and that at
  least one submitted action matches the artifact's argmax while differing from the mid
  fallback (recomputed from each recorded `observation_before`). It also tampers the
  generated `manifest.json` to confirm startup rejects a schema mismatch with an actionable
  error. No checked-in or gitignored `artifacts/` model is needed, and the bot crate gains no
  Burn dependency (only `tempfile` as a dev-dependency).
- Limitation: an untrained tiny artifact tends to cycle deal/recycle, and Dutch Blitz can
  reach a state with only "unuseful" legal post moves, so a full round is not guaranteed to
  terminate. After 5 seconds the test uses the server's debug-only
  `GameSlot::finish_for_testing()` watchdog to end the round; bots then exit cleanly through
  the normal runner path. The model-choice assertion is evaluated over all actions submitted
  before that point.
- Verified: `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings`, and
  `cargo test --workspace` all pass (bot integration test repeated several times).

### Rusty-reviewer follow-up

- Dropped `Clone` from `Ml1Policy` so the one-time fallback warning flag cannot be duplicated
  into a copy (`Clone` was unused in the workspace), and moved `cli.model_dir` instead of
  cloning it in `bot-ml1.rs`.
- Replaced the doc overclaim: the loader checks schema/dimensions/layouts and the artifact's
  own base-vs-policy normalization agreement, but did not compare against the compiled
  encoder. Added `compiled_normalization()` and `validate_compiled_normalization()` to
  `dutch_blitz_ml` (re-exported at the crate root) and called the latter from
  `Ml1Policy::new`; a mismatch now fails startup with an error naming both normalizations.
  The ml1 integration test tampers both embedded normalization copies identically (so only
  the new check can catch it) and asserts the actionable startup error.
