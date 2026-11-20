# 07: Play a Post card to Dutch and refill Blitz

**What to build:** A player can play the top card of a Post Pile to a Dutch Pile, with a Blitz refill only when that Post Pile becomes empty.

**Blocked by:** 06: Make shared Dutch plays safe under concurrency.

**Status:** ready-for-agent

- [ ] A Post Pile top can be played to a Dutch Pile using the same Dutch validation rules.
- [ ] When the source Post Pile becomes empty, the Blitz top moves face up into that Post Pile.
- [ ] When the source Post Pile still has cards underneath, no refill occurs and the next card is simply exposed.
- [ ] If a play or refill empties the Blitz Pile, the round ends immediately, the acting player is recorded as blitzer, and later actions are rejected as round-over.
- [ ] Activity events and training logs show the refill and round end without revealing hidden cards.
- [ ] Formatting, lint, and workspace tests pass.
