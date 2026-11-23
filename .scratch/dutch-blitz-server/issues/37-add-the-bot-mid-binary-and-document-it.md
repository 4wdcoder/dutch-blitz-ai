# 37: Add the bot-mid binary and document it

**What to build:** Add `crates/bot/src/bin/bot-mid.rs` (same shape as `bot-simple.rs`, using `MidPolicy`), list it in the README bot section, mention `mid` in DESIGN section 6.9, and add an integration test that runs a `bot-mid` and a `bot-simple` in the same game to `round_over`/`finished`.

**Blocked by:** 36: Add the mid policy module.

**Status:** ready-for-agent

- [ ] `bot-mid` binary runs `run(cli, MidPolicy)` and exits 0 on normal completion.
- [ ] README lists `bot-mid` and the mid heuristics in one or two sentences.
- [ ] DESIGN section 6.9 notes the `mid` policy alongside `simple`.
- [ ] Integration test: one mid bot + one simple bot finish a round; both exit 0.
- [ ] `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` pass.