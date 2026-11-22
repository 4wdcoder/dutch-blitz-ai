# 28: Document and integration-test the bots

**What to build:** README and DESIGN.md describe the two bots (flags, APM/jitter, output, exit behavior, the `Policy` hook), and an integration test spins up a real server on an ephemeral port, runs two `bot-simple` instances with `--apm 0` to completion of a round, and asserts they exit 0 with the server reaching `round_over`.

**Blocked by:** 27: Add the template bot with a model policy hook.

**Status:** ready-for-agent

- [ ] README documents `bot-simple` and `bot-template` usage, flags, pacing, and output format.
- [ ] DESIGN.md (or a short section) describes the `Policy` hook and the no-op fallback.
- [ ] `crates/bot/tests/` contains an integration test that runs two simple bots against a live server and reaches `round_over`.
- [ ] Formatting, lint, and workspace tests pass.
