# 15: Verify retries, timeouts, and graceful shutdown

**What to build:** The service behaves correctly under retries, slow or disconnected start callers, and shutdown, with logs fully flushed.

**Blocked by:** 13: Finish the game at the target score.

**Status:** ready-for-agent

- [ ] Retrying an action ID returns the original response without reapplying the action, including dealing and recycling actions.
- [ ] A start timeout returns a timeout error, leaves the barrier usable, and lets a disconnected caller fetch state later.
- [ ] Graceful shutdown stops accepting requests, drains active games, flushes logs, and closes live streams.
- [ ] Formatting, lint, and workspace tests pass.
