# 08: Rearrange Post piles

**What to build:** A player can rearrange their own Post Piles by moving one visible top card to another Post Pile, including chains that expose more Blitz cards.

**Blocked by:** 07: Play a Post card to Dutch and refill Blitz.

**Status:** ready-for-agent

- [ ] A player can move the top card of their Blitz Pile or a Post Pile to one of their own Post Piles.
- [ ] A move requires a non-empty target that is not the source, a card exactly one lower than the target top, and alternating gender.
- [ ] Only one card can be moved; a descending alternating sequence cannot be moved as a unit.
- [ ] Emptying the source Post Pile refills it from the Blitz top; a non-empty source is simply exposed.
- [ ] A refill chain can empty the Blitz Pile and end the round.
- [ ] Invalid moves are silent no-ops, and activity and logs contain no hidden card data.
- [ ] Formatting, lint, and workspace tests pass.
