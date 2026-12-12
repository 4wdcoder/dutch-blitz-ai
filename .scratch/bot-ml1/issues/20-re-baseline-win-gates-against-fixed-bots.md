# 20: Re-baseline the win gates against the fixed bots

**What to build:** Re-run `bot-ml1`'s Win gates (Gate 1 vs three `bot-simple`, Gate 2 vs three
`bot-mid`) against the post-ticket-38 bots — the ones that no longer read buried Post Pile cards —
and record the results in `.scratch/bot-ml1/spec.md`.

**Blocked by:** dutch-blitz-server issue 38 (the fixed bots must be merged first).

**Status:** ready-for-agent

## Why

The gates were baselined against bots containing an information oracle (dutch-blitz-server ticket
38). Ticket 38 measured the strength change of the fix as within noise at n=300/70, and the old
gates are conservative against weakened baselines (a false pass is unlikely), but the spec's numbers
carry no pinned commit or seeds, so any future ml1 number compared against them is confounded.

## What to do

- [ ] Pin the baseline: record the git commit of the fixed bots, the seeds, and the gate command
      used, alongside the gate numbers in `.scratch/bot-ml1/spec.md`.
- [ ] Re-run Gate 1 (100 seeded games vs three `bot-simple`) and Gate 2 (200 seeded games vs three
      `bot-mid`) with the same seeds the gates were originally measured with, if recoverable;
      otherwise choose fresh seeds and say so.
- [ ] If a gate moves, treat it as a gate-baseline change (re-baseline), not an ml1 regression, and
      record the new numbers with a date.
- [ ] Account for the pre-existing stalls when choosing seed ranges (seed 94 stalls with an
      all-`simple` mix; seed 1071 in the mid series — dutch-blitz-server ticket 11).
- [ ] Note the `candidates()` gap: it still advertises longer→shorter Post moves (server-legal)
      that fixed `simple`/`mid` refuse, so ml1's Post behavior differs from the baselines; state
      whether the gate measurement is affected.

## Acceptance criteria

- [ ] `.scratch/bot-ml1/spec.md` Win gates section carries the new numbers plus pinned
      commit/seeds/date, and the stale-marker block added in ticket 38 is replaced by the
      re-baselined values.
- [ ] The re-run uses the fixed bots (no buried-card oracle) and the seed range avoids the known
      stalls, or documents how stalls were handled.
- [ ] Results (including any negative result) are recorded in the spec and in this ticket's
      Comments.
