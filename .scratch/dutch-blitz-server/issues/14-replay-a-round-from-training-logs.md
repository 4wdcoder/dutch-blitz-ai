# 14: Replay a round from training logs

**What to build:** A developer can replay a recorded round from its hidden starting state and verify that the logged public observations are reproducible.

**Blocked by:** 12: Score a round and start the next.

**Status:** ready-for-agent

- [ ] A replay loads a round-start hidden snapshot and applies the logged actions in order.
- [ ] The computed public view after each replayed action matches the logged public after-view.
- [ ] A mismatch fails with a clear diagnostic.
- [ ] Replay does not expose hidden data to public views, activity, or ordinary action logs.
- [ ] Formatting, lint, and workspace tests pass.
