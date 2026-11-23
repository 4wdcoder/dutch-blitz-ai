# 12: Implement the bot-ml1 inference policy

**What to build:** Replace the scaffold `Ml1Policy` with real inference. It loads a ticket
10/11 artifact, encodes the current public view and every candidate, picks the highest-scoring
legal action, and falls back to the mid policy when inference is unavailable.

**Blocked by:** 10: Evaluate reconstruction, export latents, and persist artifacts; 11: Train
the candidate-scoring policy.

**Status:** ready-for-agent

- [ ] `bot-ml1` accepts `--model-dir` and a fallback mode (`mid`, `simple`, or `none`); a
      missing artifact is either a clear startup error or an explicit fallback, never a
      panic.
- [ ] Startup validates the artifact's schema version, feature dimension, segment layout, and
      normalization against the compiled encoder and fails with an actionable error on
      mismatch.
- [ ] Per observation, the policy encodes the state once, scores all `policy::candidates`,
      and returns the argmax action.
- [ ] An empty candidate list, an all-invalid candidate set, or an inference error returns
      the configured fallback action and logs the problem once rather than per poll.
- [ ] The existing runner output (`JOINED`, `START`, step blocks, scores) is unchanged.
- [ ] A unit test covers fallback behavior and score ordering; an integration test runs one
      in-process round with a tiny artifact and asserts that at least one model-chosen action
      is submitted and the bot exits cleanly.
- [ ] `cargo fmt --check`, `cargo clippy --all-targets`, and `cargo test` pass.
