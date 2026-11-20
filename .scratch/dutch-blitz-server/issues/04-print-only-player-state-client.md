# 04: Print-only player state client

**What to build:** A human can run one print-only client per player to create or join a game, start it, and display the current public state for that player.

**Blocked by:** 03: Deal the initial round deterministically.

**Status:** ready-for-agent

- [ ] The client can create a game or join an existing game by ID, with a display name and server address.
- [ ] The client calls start and then polls and prints the current public view including its own player identity.
- [ ] The client prints no hidden hand, Blitz, or Wood cards and submits no gameplay actions.
- [ ] Four clients release from the start barrier with the same initial public state.
- [ ] Formatting, lint, and workspace tests pass.
