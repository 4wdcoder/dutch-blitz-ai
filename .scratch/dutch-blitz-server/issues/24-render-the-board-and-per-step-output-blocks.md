# 24: Render the board and per-step output blocks

**What to build:** A shared render module that prints, for each step, the current board state, then the chosen action, then the resulting board state, then a one-line server summary. The board shows phase, round, state version, target score, the four Dutch Piles (top and completeness), every player's public counts and tops (blitz, wood, hand, posts), and scores when present. Output is appended (not cleared) so the session is reviewable. A `--quiet` flag suppresses the board prints while keeping the one-line summaries.

**Blocked by:** 23: Add the bot crate with lobby join, start barrier, and poll loop.

**Status:** ready-for-agent

- [ ] `render::board(view, you)` prints the full public state in a compact, labeled block.
- [ ] `render::step` emits, in order: current board, `ACTION ...`, resulting board, `SERVER ...`.
- [ ] The server summary is one line: `applied state_version=N`, `no-op state_version=N`, or `error <code>`.
- [ ] Scores and the blitzer are printed when present.
- [ ] Unit tests assert key substrings (Dutch tops, a player's blitz count, state version) appear in the rendered output.
- [ ] Formatting, lint, and workspace tests pass.
