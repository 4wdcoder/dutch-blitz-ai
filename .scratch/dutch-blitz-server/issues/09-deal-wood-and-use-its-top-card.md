# 09: Deal Wood and use its top card

**What to build:** A player can deal from hand into a Wood Pile and play or move its visible top card while all other Wood and hand cards stay hidden.

**Blocked by:** 08: Rearrange Post piles.

**Status:** ready-for-agent

- [ ] Dealing is legal whenever the hand is non-empty, even if a play is available.
- [ ] Dealing adds 3 cards, or the final 1-2, with the last card dealt becoming the visible top.
- [ ] The Wood top can be played to a Dutch Pile or moved to one of the player's own Post Piles, and the next Wood card becomes visible after it leaves.
- [ ] The public view exposes only the Wood count and top; hidden hand and Wood cards never appear in public views, activity, or per-action logs.
- [ ] Formatting, lint, and workspace tests pass.
