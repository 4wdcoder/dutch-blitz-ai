# 14: Fine-tune the policy with self-play RL

**What to build:** An experimental self-play fine-tuning pass that starts from the supervised
policy, samples actions instead of always taking the argmax, and updates the candidate-scoring
model from game outcomes. Replace the shipped artifact only when the benchmark improves.

**Blocked by:** 11: Train the candidate-scoring policy; 13: Benchmark bot-ml1 against the
baselines.

**Status:** ready-for-agent

- [ ] The chosen algorithm is documented in the ticket and code: listwise policy gradient with
      a baseline, or candidate-Q learning. It must support a variable number of candidates.
- [ ] Self-play runs four policy copies with seeded sampling and records state, candidates,
      chosen action, per-player reward, and terminal result.
- [ ] Reward uses the game outcome first (win/loss), with optional small shaping from round
      score or Dutch-pile progress; shaping is configurable and documented.
- [ ] Training starts from the supervised checkpoint, uses the same feature schema and
      candidate encoder, and writes a new artifact without overwriting the baseline.
- [ ] A short run has a smoke test for one update, finite loss, and no NaN values.
- [ ] The ticket 13 benchmark is re-run against the baselines; the report compares supervised
      and RL checkpoints.
- [ ] The RL artifact is promoted only if it does not regress Gate 1 and improves Gate 2; a
      negative result is recorded with the observed metrics.
