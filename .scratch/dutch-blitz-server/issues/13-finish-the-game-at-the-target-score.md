# 13: Finish the game at the target score

**What to build:** The game finishes when a player reaches the target score, with winners shown and no further play allowed.

**Blocked by:** 12: Score a round and start the next.

**Status:** ready-for-agent

- [ ] After scoring, if any cumulative score is at least the target, the phase becomes finished.
- [ ] Winners are the highest-scoring qualified players, and ties are a shared win.
- [ ] The game-end log records winners, final scores, a full hidden snapshot, and a public view that hides hidden cards.
- [ ] Actions and start calls after the game is finished are rejected.
- [ ] Formatting, lint, and workspace tests pass.
