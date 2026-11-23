# 31: Bots continue into the next round

**What to build:** Bots no longer exit when a round ends. On `round_over`, each bot prints the scores, then re-registers for the next start barrier; the loop repeats until `finished` or until the bot has completed `--rounds N` rounds. Add `--rounds` to the shared bot CLI (`0`, the default, means play until the game finishes). Treat `already_started` as "another bot released the barrier", `game_finished` as terminal, and retry `start_not_ready`/`start_timeout`. The print-only test client also re-registers after `round_over` so mixed test-client/bot games continue, and stops calling start once the game is `finished`.

**Blocked by:** 30: Document multiple Dutch piles per color.

**Status:** ready-for-agent

- [ ] `crates/bot/src/cli.rs` adds `--rounds` (default `0` = until the game finishes) with help text and parsing tests.
- [ ] `crates/bot/src/api.rs` exposes `error_code(&ClientError) -> Option<String>`; `start_game` makes one start attempt and the runner owns the retry policy.
- [ ] `crates/bot/src/runner.rs` splits the single-round loop into an outer round loop plus `start_round` and `play_round` helpers.
- [ ] `start_round` retries `start_not_ready`/`start_timeout`, treats `already_started` as a released barrier, and treats `game_finished` as terminal.
- [ ] After `round_over`, the bot prints scores and immediately re-registers; after `finished` it prints the final scores/winners and exits 0.
- [ ] `--rounds N` exits 0 after the Nth completed round; docs say every bot in a game must use the same value.
- [ ] The test client re-registers after `round_over` and does not call start again once the game is `finished`.
- [ ] `crates/bot/tests/integration.rs`: the existing one-round test passes `--rounds 1`; a new test runs two bots with `--rounds 2`, asserts both exit 0, the game reached round 2, and each bot printed at least two `SCORES:` lines.
- [ ] README bot section documents multi-round play, `--rounds`, and the changed exit behavior; DESIGN.md section 6.9 mentions the repeated barrier/play loop.
- [ ] `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` pass.
