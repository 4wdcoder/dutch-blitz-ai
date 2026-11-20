# 04: Print-only player state client

**What to build:** A human can run one print-only client per player to create or join a game, start it, and display the current public state for that player.

**Blocked by:** 03: Deal the initial round deterministically.

**Status:** ready-for-agent

- [ ] The client can create a game or join an existing game by ID, with a display name and server address.
- [ ] The client calls start and then polls and prints the current public view including its own player identity.
- [ ] The client prints no hidden hand, Blitz, or Wood cards and submits no gameplay actions.
- [ ] Four clients release from the start barrier with the same initial public state.
- [ ] Formatting, lint, and workspace tests pass.

## Comments

- **Rusty-reviewer pass 1** (two-axis review): verdict "fit for user verification", no blockers. User-approved subset addressed: T4-ST-1 (start retry now keys on `error.code == "start_not_ready"`), T4-ST-2 (`rejects_missing_name` now uses `--create`), T4-ST-3 (60s timeout on all HTTP requests). Checks re-run: fmt/clippy clean, 41 tests passed. Remaining findings backlogged in `.scratch/dutch-blitz-server/review-findings.md`.
