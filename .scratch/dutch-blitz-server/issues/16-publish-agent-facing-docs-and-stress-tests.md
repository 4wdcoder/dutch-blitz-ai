# 16: Publish agent-facing docs and stress tests

**What to build:** An agent or human has enough documentation and confidence signals to run, operate, and extend the service.

**Blocked by:** 14: Replay a round from training logs; 15: Verify retries, timeouts, and graceful shutdown.

**Status:** ready-for-agent

- [ ] Documentation covers running and configuring the service, creating and joining games, starting, acting, monitoring, logs, and replay.
- [ ] A four-player load test completes without deadlock or lost updates.
- [ ] Property or fuzz tests hold invariants such as card conservation, monotonic state versions, and no hidden-information leaks.
- [ ] The monitor supports pagination, heartbeat, and reconnect behavior.
- [ ] Final documentation covers stable error codes and silent-no-op behavior.
- [ ] Formatting, lint, and workspace tests pass.
