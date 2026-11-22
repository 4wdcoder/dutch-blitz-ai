# 26: Pace bot actions with APM and jitter

**What to build:** A pacing module that converts `--apm` (actions per minute, default 30, 0 = max speed) into a per-action gap, applies ± `--jitter-pct` percent jitter (default 50), and sleeps between actions. Jitter uses a seeded RNG (`--seed`) so tests can assert bounds deterministically. The gap is computed before each submitted action and never goes negative.

**Blocked by:** 23: Add the bot crate with lobby join, start barrier, and poll loop.

**Status:** ready-for-agent

- [ ] `--apm` and `--jitter-pct` flags exist with defaults 30 and 50; 0 APM disables the sleep.
- [ ] `--seed` makes jitter reproducible for tests.
- [ ] Gap is `60_000 / apm` ms before jitter; jitter scales it by `1.0 ± jitter_pct/100`.
- [ ] Unit tests assert the gap is 0 for APM 0 and within ±50% of the base gap for APM 30 across many seeds.
- [ ] Formatting, lint, and workspace tests pass.
