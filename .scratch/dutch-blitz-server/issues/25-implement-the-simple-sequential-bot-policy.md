# 25: Implement the simple sequential bot policy

**What to build:** The simple bot's decision policy, which scans accessible cards in the order Blitz top, Post Piles 0..N, Wood top and plays the first legal `play_to_dutch`. When no Dutch play exists it deals wood (if hand > 0), recycles the hand (if wood > 0), and only as a last resort (hand == 0 and wood == 0, i.e. the deal/recycle cycle is exhausted) attempts a `move_to_post` that makes the moved card or the newly exposed source top playable to a Dutch Pile. Otherwise it waits and polls. The runner submits the chosen action, refetches and recomputes on a silent no-op or stale state, and exits at `round_over`. Legal-play checks are computed from the public view and `Color::gender()`.

**Blocked by:** 23: Add the bot crate with lobby join, start barrier, and poll loop; 24: Render the board and per-step output blocks.

**Status:** ready-for-agent

- [ ] `simple::choose(obs) -> Option<GameAction>` returns the first legal Dutch play in Blitz → Posts → Wood order.
- [ ] Falls back to `deal_wood` when no Dutch play exists and `hand_count > 0`.
- [ ] Falls back to `recycle_hand` when no Dutch play exists, `hand_count == 0`, and `wood_count > 0`.
- [ ] Falls back to a single useful `move_to_post` only when no Dutch play exists, `hand_count == 0`, and `wood_count == 0`.
- [ ] Returns `None` when nothing is playable and the deal/recycle cycle is not exhausted, so the runner waits and polls.
- [ ] No-op responses trigger a refetch and recomputation rather than exiting.
- [ ] Unit tests cover candidate ordering, each fallback branch, and the last-resort condition.
- [ ] Formatting, lint, and workspace tests pass.
