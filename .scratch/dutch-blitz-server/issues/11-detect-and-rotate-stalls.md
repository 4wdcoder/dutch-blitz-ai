# 11: Detect and rotate stalls

**What to build:** When no player has a Dutch or Post play, the server rotates Wood cards automatically so the round cannot deadlock.

**Blocked by:** 10: Recycle a spent hand.

**Status:** ready-for-agent

- [ ] A stall is detected when no player has a legal Dutch or Post play; dealing and recycling do not count as plays for detection.
- [ ] After the grace period, the top card of every Wood Pile longer than one card moves to the bottom once, the state version increments, and the new public tops are broadcast.
- [ ] A rotation emits an activity event and a training-log record only when at least one Wood Pile actually rotates.
- [ ] Repeated stalls rotate again, and a full rotation cycle with no play ends the round as a stall with no blitzer.
- [ ] No hidden card data is exposed by stall detection or rotation events.
- [ ] Formatting, lint, and workspace tests pass.
