# 02: Replace bot-template with bot-pointy

**What to build:** Replace the template bot with `bot-pointy`, per
`.scratch/bot-pointy/spec.md`. Delete `crates/bot/src/bin/bot-template.rs`
and add `crates/bot/src/bin/bot-pointy.rs` in the shape of `bot-mid.rs` /
`bot-ml1.rs`: a binary-local CLI struct flattening the shared `Cli` plus
`--pointy-threshold` (`u8`, default 5, clap range 1..=9 so 0 or >9 exits
non-zero before joining), constructing `PointyPolicy::try_new(..)` (error →
`eprintln!` + `ExitCode::FAILURE`) and passing it to `run`. Remove
`NoopPolicy`, `model_decision`, and the `noop_policy_returns_none_by_default`
test from `crates/bot/src/policy.rs`. Update the references that name the
template bot: `crates/bot/src/lib.rs` doc comment, the README bot table and
example block (pointy example shows `--pointy-threshold`), and the DESIGN
policy paragraph (drop the `NoopPolicy`/`model_decision` sentences, keep the
runner-fallback-to-simple fact, describe `PointyPolicy` alongside
`MidPolicy`). No `Cargo.toml` change: `src/bin/*.rs` binaries are
autodiscovered, as with `bot-simple`/`bot-mid`.

**Blocked by:** 01: Add the pointy policy module.

**Status:** ready-for-agent

- [ ] `bot-pointy` binary builds, runs `run(cli, PointyPolicy)`, exits 0 on normal completion; `--help` shows `--pointy-threshold` with default 5.
- [ ] `--pointy-threshold 0` and `--pointy-threshold 10` are rejected before any lobby join.
- [ ] `bot-template.rs`, `NoopPolicy`, and `model_decision` are gone; no references to them remain in `crates/bot`, `README.md`, or `DESIGN.md` (historical `.scratch/` tickets are not edited).
- [ ] README lists `bot-pointy` (not `bot-template`) and shows the threshold flag; DESIGN describes the pointy endgame rule next to `MidPolicy`.
- [ ] Integration test in `crates/bot/tests/integration.rs` mirroring `mid_and_simple_bots_complete_a_round`: one `bot-pointy` (with explicit `--pointy-threshold 5`) and one `bot-simple` finish a round, both exit 0.
- [ ] `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` pass.
