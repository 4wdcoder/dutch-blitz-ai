# 34: Configurable bot verbosity with a compact default view

**What to build:** Replace `--quiet` with `--verbosity {quiet,normal,debug}` (default `normal`). Default output shows only the Dutch content, the bot's own state, and one combined action/server line; `describe_action` renders compactly. Remove the verbose per-step boards from the default.

**Blocked by:** 35: Abbreviate cards and reorder printed bot state.

**Status:** ready-for-agent

- [ ] `crates/bot/src/cli.rs` replaces `--quiet` with `--verbosity` (`quiet`/`normal`/`debug`, default `normal`), with parsing tests.
- [ ] `normal`: prints `DUTCH:` line, the bot's own state line, and one combined `ACTION ... | SERVER: ...` line per action.
- [ ] `quiet`: prints only the combined `ACTION ... | SERVER: ...` line.
- [ ] `debug`: prints the full before/after board with separate `ACTION` and `SERVER:` lines (current behavior).
- [ ] Output is emitted per action, including no-ops.
- [ ] `describe_action` renders `post2`/`blitz`/`wood` and the card as `R-8` instead of the raw card ID.
- [ ] README bot section documents `--verbosity` and the compact default.
- [ ] `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` pass.