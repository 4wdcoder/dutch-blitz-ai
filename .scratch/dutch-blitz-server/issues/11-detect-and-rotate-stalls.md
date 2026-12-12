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

## Comments

- 2026-12-10 (from ticket 38's measurements): concrete repro of the stall this ticket must fix —
  seed 94 with `--policy-mix simple`, and seed 1071 in the `mid vs 3×simple` bench series, both hit
  the 100k step cap in a pure `deal_wood`/`recycle_hand` loop with zero Post moves. Root cause
  confirmed on the untouched baseline: every accepted action bumps `stall_epoch`
  (`crates/server/src/game.rs:1125`), `try_rotate(epoch)` returns immediately on epoch mismatch
  (`:340-345`), and `maybe_schedule_stall` only schedules when `has_legal_play` is false
  (`:319-336`) — but `has_legal_play` deliberately excludes deal/recycle (`:1949-2026`). A bot that
  always has `DealWood`/`RecycleHand` invalidates every scheduled rotation before its grace period
  elapses, so the round never rotates. This is AC 4 ("Repeated stalls rotate again") on this ticket.
  Reproduced identical on baseline and on the ticket-38 fixed code — neither introduced nor fixed it.
