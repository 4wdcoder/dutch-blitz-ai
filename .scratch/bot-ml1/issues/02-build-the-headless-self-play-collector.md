# 02: Build the headless self-play collector

**What to build:** A `collect` binary in `crates/bot` that drives complete games in-process
through the public `GameSlot` API and writes one JSONL record per submitted action. Add a
seeded `RandomPolicy` for data diversity. No HTTP server process is used.

**Blocked by:** 01: Add the ML crate and bot-ml1 scaffold.

**Status:** ready-for-agent

- [ ] A seeded `RandomPolicy` returns a uniformly chosen candidate action, or `None` when
      there are no candidates.
- [ ] `collect` accepts `--out`, `--games`, `--seed`, `--target-score`, `--players`, and a
      policy mix such as `--policy-mix simple,mid,random`.
- [ ] Each game uses `GameConfig::new`, `GameSlot::new_with_stall_grace`, and
      `set_self_ref`, then joins four named players and releases the start barrier with
      `join!` over their tokens.
- [ ] The loop drives every round until `Finished`: read `view()`, compute candidates for
      the acting player, choose with that seat's policy (falling back to `simple` when it
      returns `None`), call `apply_action`, and record the transition.
- [ ] Each record includes `game_id`, `seed`, `round`, `step`, `player_id`, `seat`,
      `policy`, `observation_before`, `candidates`, `chosen`, `accepted`, and
      `observation_after`. A final record carries the game result.
- [ ] Only public data is recorded. A test asserts that hidden Blitz card IDs are absent
      from a serialized record.
- [ ] The same seed produces the same action sequence and state-version sequence; UUIDs and
      timestamps are excluded from the comparison.
- [ ] One command can produce at least 10,000 records, and the output directory contains a
      small collection manifest with seed, policy mix, game count, and record count.
- [ ] Formatting, lint, workspace tests, and a short collection run pass.

## Comments

- Rusty-reviewer: replaced blocking `thread::sleep` with `tokio::time::sleep`; hidden-id test
  now checks the quoted id to avoid false positives; reproducibility test compares normalized
  action sequences; `RandomPolicy` and `Ml1Policy` gained unit tests. Low: workspace `rand`
  alignment deferred.
