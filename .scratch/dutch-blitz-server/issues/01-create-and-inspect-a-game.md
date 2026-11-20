# 01: Create and inspect a game

**What to build:** A user can create a game, get a unique game ID, and inspect its waiting public state, and an operator can verify the service is alive.

**Blocked by:** None (can start immediately).

**Status:** ready-for-agent

- [ ] A health check returns a successful response.
- [ ] Creating a game accepts 2, 3, or 4 players, an optional seed, and an optional target score, and returns a unique game ID plus derived configuration.
- [ ] An invalid player count returns a 400-class error; an unknown game returns a 404-class error.
- [ ] The returned public view has a waiting phase and contains no cards yet.
- [ ] Structured server logging is in place.
- [ ] Formatting, lint, and workspace tests pass.

## Comments

- **Rusty-reviewer pass 1** (two-axis review): verdict "fit for user verification", zero blocking findings. User-approved subset addressed: ST-1 (panicking lock acquisition in `registry.rs`), ST-2 (view deep-clone out of its `Arc` in `get_game`), SP-1 (error envelope for unrouted 404/405 — new stable codes `route_not_found` and `method_not_allowed` added to `DESIGN.md`). Checks re-run: fmt/clippy clean, 28 tests passed. All remaining findings are backlogged in `.scratch/dutch-blitz-server/review-findings.md` for future tickets.
