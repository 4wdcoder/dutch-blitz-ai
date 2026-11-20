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

## Comments

- **Rusty-reviewer pass 1** (two-axis review): verdict "fit for user verification", no blockers. User-approved subset addressed: T2-ST-1 (barrier watch reset to `Pending`), T2-ST-3 (`StartGameResponse.view` → `Arc<PublicGameView>` moved without clone), T2-ST-4 (`StartOutcome.player_id` avoids extra read lock). Checks re-run: fmt/clippy clean, 38 tests passed. Remaining findings backlogged in `.scratch/dutch-blitz-server/review-findings.md`.
