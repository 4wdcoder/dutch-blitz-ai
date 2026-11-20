# 12: Score a round and start the next

**What to build:** A completed round is scored, shown to players, and followed by a fresh round that starts only when every player calls start again.

**Blocked by:** 11: Detect and rotate stalls.

**Status:** ready-for-agent

- [ ] Each player scores +1 per own card in any Dutch Pile, including incomplete piles, and -2 per card remaining in their Blitz Pile.
- [ ] The blitzer is identified, and the round-end log records scores, blitzer, a full hidden snapshot, and a public view that hides hidden cards.
- [ ] The phase becomes round-over, actions are rejected, and the next start barrier releases all players together.
- [ ] The next round reshuffles each player's same deck, increments the round number, resets round scores, and preserves cumulative scores and deck designs.
- [ ] A stalled round is scored normally with no blitzer.
- [ ] Formatting, lint, and workspace tests pass.
