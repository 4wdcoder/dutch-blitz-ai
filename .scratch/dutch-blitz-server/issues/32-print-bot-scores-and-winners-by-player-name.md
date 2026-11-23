# 32: Print bot scores and winners by player name

**What to build:** Bot output no longer shows player UUIDs where a display name is available. `SCORES:` uses the player's name and the round/overall score template; `WINNERS:` (always singular) and board `BLITZER:` map IDs to names. Add `PublicGameView::player_name(&self, player_id) -> String` in `crates/protocol` with a seat-number fallback, and use it in the bot renderer/runner and the test client. Keep the existing score layout, e.g. `SCORES: Alice:5 => 21`.

**Blocked by:** 31: Bots continue into the next round.

**Status:** ready-for-agent

- [ ] `crates/protocol` adds `PublicGameView::player_name`, returning the score's `name`, else the matching player's `name`, else `seat {n}` (zero-based seat), else the raw ID; unit test covers each step.
- [ ] Bot `SCORES:` prints one line per player, ordered by seat number: `SCORES: {name}:{round_score} => {score}` (no `(you)` marker).
- [ ] Bot `WINNER:` prints names joined with ` & ` (always singular label); unknown ID falls back to `seat {n}`.
- [ ] Board `BLITZER:` and test client `SCORES:`, `BLITZER:`, and `WINNER:` use names.
- [ ] Score/winner formatting is exposed as pure functions with unit tests asserting a sample UUID does not appear and `Alice`/`Bob` do, plus the multi-winner join and seat fallback.
- [ ] `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` pass.