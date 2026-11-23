# 13: Benchmark bot-ml1 against the baselines

**What to build:** A seeded, in-process benchmark harness in `crates/bot` that seats one
`bot-ml1` policy against three baseline policies for complete games and reports win rate and
scores. Evaluate the two gates from the spec.

**Blocked by:** 12: Implement the bot-ml1 inference policy.

**Status:** ready-for-agent

- [ ] A `bench` binary accepts opponent kind (`simple` or `mid`), game count, target score,
      seed, model directory, and output path.
- [ ] The harness drives games in-process like the collector, seating the ML policy in seat 0
      and the baseline in the other three seats, and plays until the game finishes.
- [ ] Results report sole wins, ties, win rate, average cumulative score, average round score,
      and per-opponent score averages, plus a baseline calibration run with four mid policies.
- [ ] Gate 1 passes when `bot-ml1` wins at least 50% of 100 seeded games against simple bots
      and its average score exceeds the simple average.
- [ ] Gate 2 passes when `bot-ml1` wins more than 25% of 200 seeded games against mid bots and
      its average score exceeds the mid average.
- [ ] The report is written as JSON and a short Markdown summary; the command exits non-zero
      when a requested gate fails, with an override flag for experimentation.
- [ ] Re-running with the same seed, model, and opponent set produces the same results.
- [ ] Formatting, lint, and workspace tests pass.
