# 06: Make shared Dutch plays safe under concurrency

**What to build:** Players can race for the same shared Dutch Pile card and the server resolves the race deterministically without lost updates or allowing one player to act twice at once.

**Blocked by:** 05: Play a Blitz card to a Dutch pile.

**Status:** ready-for-agent

- [ ] When two players race for the same next Dutch card, exactly one play applies and the other receives a current view showing the unchanged result of its own attempt.
- [ ] Actions from the same player serialize, while different players can act concurrently.
- [ ] A duplicate action ID returns the original response without reapplying the action; reusing an ID with a different payload is rejected.
- [ ] State versions are monotonic and activity and log records contain only applied actions.
- [ ] No hidden card data appears in public surfaces.
- [ ] Formatting, lint, and workspace tests pass.
