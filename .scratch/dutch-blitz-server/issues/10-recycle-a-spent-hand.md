# 10: Recycle a spent hand

**What to build:** A player who has emptied their hand can recycle the Wood Pile into a new hand without shuffling and continue dealing from it.

**Blocked by:** 09: Deal Wood and use its top card.

**Status:** ready-for-agent

- [ ] Recycling is legal only when the hand is empty and the Wood Pile is non-empty.
- [ ] The entire Wood Pile becomes the new hand, preserving its top-to-bottom order with no shuffle.
- [ ] The visible Wood top becomes the next card dealt, followed by the card beneath it.
- [ ] Subsequent deals use groups of 3 and a final partial group correctly.
- [ ] Public views, activity, and per-action logs continue to expose only counts and visible tops for hand and Wood.
- [ ] Formatting, lint, and workspace tests pass.
