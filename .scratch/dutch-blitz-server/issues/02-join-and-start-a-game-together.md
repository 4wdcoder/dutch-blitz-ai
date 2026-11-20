# 02: Join and start a game together

**What to build:** The configured number of players can join a game and then all start together; every start call blocks until the last player calls, and the responses release as a group.

**Blocked by:** 01: Create and inspect a game.

**Status:** ready-for-agent

- [ ] Joining returns a player ID, opaque bearer token, seat, and deck design.
- [ ] The game becomes ready when the configured number of players has joined, and no further joins are accepted.
- [ ] Each start call blocks until every joined player has called start; all released responses carry the same state version and start timestamp.
- [ ] A start timeout returns a timeout error without corrupting the barrier, and a later start can still succeed.
- [ ] Stable errors cover not-ready, not-a-player, already-started, and finished cases.
- [ ] Formatting, lint, and workspace tests pass.
