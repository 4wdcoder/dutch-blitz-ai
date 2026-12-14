# 11: Detect and rotate stalls

**What to build:** When no player has a Dutch or Post play, the server rotates Wood cards automatically so the round cannot deadlock.

**Blocked by:** 10: Recycle a spent hand.

**Status:** ready-for-demo

- [x] A stall is detected when no round-advancing play (a Dutch play or a Post move) has occurred
      within the grace period — even if a legal Post move exists but is never taken; dealing and
      recycling do not count as progress and cannot suppress or invalidate a scheduled rotation
      (restated 2026-12-13 from the seed-94 diagnosis: the original "no legal Dutch or Post play"
      wording never schedules in the all-simple jam, where an untaken legal Post→Post move always
      exists).
- [x] After the grace period, the top card of every Wood Pile longer than one card moves to the bottom once, the state version increments, and the new public tops are broadcast.
- [x] A rotation emits a `stall_rotated` activity event only when at least one Wood Pile actually rotates (restated 2026-12-13: no training-log `ActionRecord` is fabricated for server-initiated rotations in this ticket — replay-from-log accounting for rotations is deferred, see Review findings).
- [x] Repeated stalls rotate again, and a full rotation cycle with no play ends the round as a stall with no blitzer.
- [x] No hidden card data is exposed by stall detection or rotation events.
- [x] The collector loop carries a bounded-step / no-progress watchdog so no configuration can hang
      a run forever (it errors clearly instead of looping unbounded).
- [x] Formatting, lint, and workspace tests pass.

## Comments

- 2026-12-10 (from ticket 38's measurements): concrete repro of the stall this ticket must fix —
  seed 94 with `--policy-mix simple`, and seed 1071 in the `mid vs 3×simple` bench series, both hit
  the 100k step cap in a pure `deal_wood`/`recycle_hand` loop with zero Post moves. Root cause
  confirmed on the untouched baseline: every accepted action bumps `stall_epoch`
  (`crates/server/src/game.rs:1125`), `try_rotate(epoch)` returns immediately on epoch mismatch
  (`:340-345`), and `maybe_schedule_stall` only schedules when `has_legal_play` is false
  (`:319-336`) — but `has_legal_play` deliberately excludes deal/recycle (`:1949-2026`). A bot that
  always has `DealWood`/`RecycleHand` invalidates every scheduled rotation before its grace period
  elapses, so the round never rotates. This is AC 4 ("Repeated stalls rotate again") on this ticket.
  Reproduced identical on baseline and on the ticket-38 fixed code — neither introduced nor fixed it.
- 2026-12-13 (seed-94 hang diagnosis, instrumentation removed after probes): refined root cause.
  Minimized repro: `collect --seed 94 --games 1 --policy-mix simple` (even `--players 2`) hangs
  deterministically (100% CPU, ~2.1 GB RSS/6 s, zero output); default mix `simple,mid,random`
  finishes (~1.6k records, `game_end finished=true`). Per-game seed is `--seed + game_index`
  (`crates/bot/src/bin/collect.rs:251`), so `--games 1` targets seed 94 directly.
  Two independent blockers, both measured:
  1) In the all-simple jam (dutch frozen at 63 by step ~63, then pure deal/recycle),
     `has_legal_play` is **never false** — 0 `maybe_schedule_stall` schedules in 190k steps —
     because one legal Post→Post move always exists (player 0, post 2→post 4, Yellow 8 → Blue 9,
     single-card onto single-card, blitz len 3). `simple::choose` ranks DealWood/RecycleHand above
     `move_to_post` (`crates/bot/src/policy.rs:291-302`) and hand/wood never both empty, so the bot
     never takes it; rotation is never even scheduled (`game.rs:319-336`). This corrects the
     2026-12-10 note's implication that scheduling happens in this loop — it does not.
  2) Where schedules DO occur (`--policy-mix mid`/`random`: ~68k schedules, 60k+ `try_rotate`
     fires), every fire sees `stall_epoch` ~20k ahead of the requested epoch (deal/recycle bump it
     every ~50 µs vs the 1 s grace) and returns on mismatch (`game.rs:340-345`) — so the epoch-churn
     mechanism from the 2026-12-10 note is real and independently confirmed as a second blocker.
  The collector has no step cap at all (`collect.rs` `run_game` loop), so either blocker means an
  infinite run. Recommended seam (not implemented): make stall detection progress-based (e.g. a
  progress epoch bumped only by Dutch/Post plays and round changes, driving rotation scheduling and
  `try_rotate` validity), and add a bounded-step watchdog to the collector loop. Regression test:
  paused-clock server test that feeds DealWood/RecycleHand past the grace and asserts a wood
  rotation fires while also asserting a Dutch/Post play still suppresses rotation; plus a collector
  harness asserting seed 94 `--policy-mix simple --games 1` completes under a step budget.

### Fix implemented

**Progress signal.** `GameState::stall_epoch` was replaced by `progress_epoch`, bumped only in the
generic `apply_action` path (accepted `PlayToDutch`/`MoveToPost`), at round start in `start()`, and
reset on replay load. `DealWood`/`RecycleHand` no longer bump it and no longer reset
`stall_rotation_count` (they keep recomputing `stall_cycle_length`), so deal/recycle churn can
neither suppress nor invalidate a scheduled rotation, and a rotation cycle can complete under churn.
This makes detection progress-based as recommended in the 2026-12-13 diagnosis.

**Scheduling.** `maybe_schedule_stall(&mut GameState)` now keeps at most one pending check per slot
(`stall_task: Option<(u64, JoinHandle<()>)>`): it no-ops when the pending check already targets the
current `progress_epoch`, otherwise aborts the stale handle and spawns
`sleep(grace) -> try_rotate(epoch)`. The `has_legal_play` gate is gone entirely (function deleted;
`dutch_target_for` stays for action validation) — diagnosis blocker 1 — and pending background
tasks are bounded to one per game instead of piling up.

**`try_rotate`.** Takes the write lock for the whole body, consumes its own `stall_task` entry, and
early-returns on epoch mismatch / phase != InProgress / hidden missing / replaying. On a fire it
rotates every Wood pile longer than one card top-to-bottom, increments `state_version`, rebuilds
the view so the new public tops are broadcast, and emits `stall_rotated` — activity/broadcast only
when `rotated`, and no `ActionRecord` is ever produced (so AC 3's training-log clause holds
vacuously). It increments `stall_rotation_count`, then either ends the round as a stall
(`round_stalled`, `blitzer = None`) when nothing rotated or the cycle completed, or reschedules the
check for the unchanged epoch — repeated stalls rotate again.

**Collector watchdog** (`crates/bot/src/bin/collect.rs`). `const MAX_GAME_STEPS: u64 = 2_000_000`;
`struct StepLimitExceeded { seed, steps, limit }` with `Display` + `Error`;
`run_game(..., max_steps, stall_grace) -> Result<(Vec<Record>, Vec<String>), StepLimitExceeded>`.
Every loop pass counts (idle refreshes included) and the bound is checked before each pass, so a
jam errors instead of hanging; `main` prints the error and exits 1. Bound sized from measurements:
seed-94 all-simple runs are timing-dependent (1 s real-time grace vs CPU-bound churn) and ranged
from 44,743 records / 9.5s (players 4) to 223,437 records / 81s (players 2), so 2M ≈ 9× worst
observed while a true pre-fix hang (no rotation at all) still fails within minutes.

**Tests written first — red evidence** (run against untouched `game.rs`):
- `stall_rotation_fires_after_grace_despite_deal_recycle_churn` — FAILED pre-fix (0 rotations: the
  untaken legal Post→Post move kept `has_legal_play` true so nothing was scheduled, and every
  accepted churn bumped `stall_epoch`).
- `a_full_rotation_cycle_with_no_play_ends_the_round_as_a_stall` — FAILED pre-fix (0 rotations).
- `no_rotation_possible_ends_the_round_without_a_rotation_event` — FAILED pre-fix (round never
  ended).
- `seed_94_all_simple_game_completes` (collector, 10 ms grace) — FAILED pre-fix via the new
  watchdog: `StepLimitExceeded { seed: 94, steps: 50000, limit: 50000 }` instead of hanging.
- Counter-tests `a_dutch_play_within_grace_suppresses_the_scheduled_rotation` and
  `a_post_move_within_grace_suppresses_the_scheduled_rotation` were GREEN pre-fix (regression
  guards; they also assert the epoch moves and the check is rescheduled for the new epoch), as was
  `step_watchdog_errors_instead_of_hanging` (bound 5, error path). All six are GREEN post-fix.

**Paused-clock mechanics.** With `tokio::time::pause()` the runtime only processes expired timers
when it parks, so the tests drive time with `advance(...)` and then await the pending `stall_task`
handle (`advance_and_run_stall_check`), which parks the runtime, lets `try_rotate` run, and waits
for it. `crates/server` dev-dependencies gained `tokio` with feature `test-util`.

**Verification (exact results, 2026-12-13):**
- `cargo fmt --all --check` — pass.
- `cargo clippy --workspace --all-targets -- -D warnings` — pass, no warnings.
- `cargo test --workspace` — 42 suites, 0 failures (server lib 109, bot 85, collect bin 4,
  including all six new tests above).
- Collect binary under an external 900s alarm, all exit 0 with last record
  `game_end finished=true`:
  - `--seed 94 --games 1 --policy-mix simple --players 2` → 126,093 records, 47.5s;
  - `--seed 94 --games 1 --policy-mix simple --players 4` → 23,639 records, 9.8s;
  - `--seed 42 --games 1` (default mix, players 4) → 1,608 records, 0.9s.
  Repeated seed-94 runs vary (74,598 records / 28.3s and 223,437 / 81s also observed) because the
  grace is wall-clock; every run completed with `game_end`.

**Files changed:** `crates/server/src/game.rs` (fix + 6 tests), `crates/server/Cargo.toml`
(`test-util` dev-dep), `crates/bot/src/bin/collect.rs` (watchdog + 2 tests), `crates/bot/src/policy.rs`
(two stale comments: an *accepted* Post move now counts as progress).

**Interpretations:** rotation emits no `ActionRecord`, so AC 3's "training-log record" clause is
satisfied vacuously — the `if rotated` gate on activity/broadcast is preserved. `DESIGN.md` §5.8
still describes the old `has_legal_play` semantics; left unchanged as out of scope. Status stays
`ready-for-agent`.

### Review round 1 fixes

Implemented findings 4–11 only; adjudications 1–3 respected (AC3 restatement untouched,
streaming deferred). Red first for the behavior findings, run against the round-0 code:
`recycle_to_empty_between_rotations_does_not_collapse_the_latched_cycle` FAILED (round ended
after 3 rotations), `empty_wood_fire_does_not_end_round_when_hands_can_recreate_rotatable_wood`
FAILED (RoundOver on the empty-Wood fire), `stall_end_crossing_target_finishes_the_game_with_winners`
FAILED (RoundOver instead of Finished). The black-box spawn test and the rewritten counter-tests
passed pre-fix as regression coverage. All green after the fixes below.

- **4. Latched cycle.** One helper `stall_cycle_length_for(hidden)` now feeds all four former
  duplication sites: `mark_progress` sets it fresh at progress moments (accepted generic-path
  actions, round starts); Deal/Recycle call `latch_stall_cycle_length`, i.e.
  `max(existing, momentary)`, so the cycle never shrinks mid-epoch. The round-0 full-cycle test's
  expectation moved from 3 to 5 rotations (the churn's first deal latches Alice's five-card pile),
  and the new interleaved test asserts exactly 5 rotations with a recycle-to-empty between them.
- **5. Empty-Wood fires.** Termination is now tick-based: every fire increments
  `stall_rotation_count`. A no-rotation fire ends the round early only when terminally empty
  (nothing rotates and no hand can be dealt into a rotatable pile — `can_recreate_rotatable_wood`:
  `wood + min(3, hand) > 1` for some player); otherwise it ticks and reschedules. At
  `count >= cycle` the round ends regardless, so a hand that never deals cannot hold the round
  open. New test: recycle-to-empty fire survives in progress, round ends after exactly
  4 rotations + 1 tick of the 5-cycle.
- **6. Target score on stall-end.** `end_round_after_scoring(state, RoundEndCause::{Blitz, Stall})`
  extracted from the blitz path and now used by both: normal scoring, target check, winners on
  `Finished` (`game_ended`), else `round_ended`/`round_stalled`. New test: stall score 74 + 2
  crosses 75 → `Finished`, winners `[Alice]`, one `game_ended`, blitzer none.
- **7. Spawn-path coverage.** New `spawned_stall_task_rotates_repeatedly_without_taking_the_handle`
  advances the paused clock in bounded steps and polls public `activity()`/`state_version` until
  two rotations appear — the handle is never taken, so the task's self-consume + reschedule branch
  is covered. Both counter-tests rewritten black-box (no epoch/handle asserts, no direct
  `try_rotate` call): no rotation at the original deadline, rotation after the new window.
- **8. Watchdog split.** `GameWatchdog` mirrors selfplay `check_caps`: accepted actions capped
  for the whole game, consecutive idle polls capped separately and reset on acceptance (and at
  round starts); idle passes no longer consume the step budget. Budgets are derived, not
  calibrated constants: `accepted_step_budget(target) = 20_000 * (target + 25)` (2M at target 75,
  ~9x the worst observed seed-94 run, >1000x a normal ~1.6k-record game) and
  `idle_poll_budget(grace) = max(1_000, 3 * 40 * grace/5ms)` (40 = longest possible latched
  cycle; 24,000 polls at the collector's 1s grace). Tiny-budget tests moved to the new seams:
  accepted-step via `run_game` (budget 5 on seed 94), idle via a direct watchdog unit test.
  Error type is now `WatchdogExceeded::{AcceptedStepBudget, IdlePollBudget}`.
- **9. Authoritative progress.** `GameAction::is_round_advancing()` added in protocol with an
  exhaustive match (PlayToDutch/MoveToPost = true, DealWood/RecycleHand = false; new variants
  fail compilation) plus a classification unit test. Server side: private `mark_progress`
  (bump + count reset + fresh cycle) and `reset_progress` (replay load: zeroed + abort pending
  task); Deal/Recycle/generic paths `debug_assert!` against the classification. The
  `progress_epoch` doc no longer overclaims: only accepted advancing actions and round starts
  bump it; scoring alone does not.
- **10. `try_rotate` shape.** Demoted `pub async` → private synchronous `fn try_rotate` (the
  spawned timer is the only caller; no await after the lock is now structural). Scheduling
  without `set_self_ref` warns once per slot (`std::sync::Once`, tracing) instead of a
  `debug_assert` — `GameSlot::new` without an `Arc` is a supported shape in tests/embedding, it
  just cannot rotate, and a panic would be wrong there. `finish_for_testing` now bumps the epoch
  and aborts the pending task, mirroring replay load.
- **11. Docs + grace default.** Server default grace raised 1000ms → 30s human-safe
  (`DEFAULT_STALL_GRACE` in `game.rs`, used by `GameSlot::new` and the registry fallback; CLI
  `DBZ_STALL_GRACE_MS` default 30_000 with sizing guidance). Collector (1s, comment corrected —
  it is now explicitly *not* the server default), bench and selfplay (3600s) explicit graces
  unchanged. No test relied on the old 1s default (stall tests pass explicit graces; the rest
  never wait one out). DESIGN.md §5.8 rewritten progress-based including the tick/latch
  termination rule and stall-end scoring; §11.2 and the §10 env table updated; README default
  30000 with the must-exceed-move+pacing-latency guidance.

**Verification (exact results, 2026-12-13):**
- `cargo fmt --all --check` — pass.
- `cargo clippy --workspace --all-targets -- -D warnings` — pass, no warnings.
- `cargo test --workspace` — all suites pass, 0 failures (server lib 113 incl. 4 new tests;
  collect bin 5 incl. idle-watchdog unit test; protocol 13 incl. classification test).
- Seed-94 repro under a 900s external alarm: `collect --seed 94 --games 1 --policy-mix simple
  --players 2` → exit 0, 180,679 records (180,678 accepted) in 61.0s, last record
  `game_end finished=true`. Timing-dependent as before; comfortably under the 2M accepted-step
  budget at target 75.

**Files changed (round 1):** `crates/server/src/game.rs` (latch/tick termination, shared
round-end helper, sync private `try_rotate`, progress helpers, 30s default, warn-once, 4 new
tests + counter-test rewrite + full-cycle expectation), `crates/protocol/src/lib.rs`
(`is_round_advancing` + test), `crates/bot/src/bin/collect.rs` (split watchdog + derivations +
tests), `crates/server/src/lib.rs` (CLI default/docs), `crates/server/src/registry.rs`
(default fallback), `DESIGN.md` (§5.8, §10, §11.2), `README.md` (default + guidance). Boxes
above re-verified after these fixes and remain ticked. Status stays `ready-for-agent`.

## Review findings

Three parallel reviews (Rusty-reviewer: code quality + spec; general: architecture; researcher:
requirement fitness). Rusty/architecture: no blockers in production logic; researcher:
fit-with-caveats. Criteria 1, 2, 5, 6 MET; 3 and 4 PARTIAL as found below. Aggregated with
dispositions.

### Adjudicated by lead

1. **AC3 training-log clause restated (above).** Rotations are server-initiated; fabricating an
   `ActionRecord` transition (actor/candidates) for them risks dataset/replay semantics and is
   pre-existing behavior, not a regression from this fix. Activity-only emission stands; replay
   accounting for rotations is deferred (ticket-14 replay scope).
2. **Human-facing grace default.** Progress-based rotation at the current 1000 ms default would fire
   between paced bot moves (~30 APM) and during slow human deliberation. Round-1 fix: raise the
   server *default* grace to a human-safe value (30 s unless code inspection shows a better-justified
   bound), keep collector/bench/selfplay explicit graces unchanged, document `DBZ_STALL_GRACE_MS`.
3. **Watchdog streaming deferred.** Collector buffers records in memory until game end (pre-existing);
   streaming-to-disk during `run_game` interacts with ticket 18's compressed writer on the sister
   branch and is out of scope here. The watchdog remains a backstop; the server fix removes the jam.

### Sent back to coder (round 1)

4. **High — latch `stall_cycle_length` per progress epoch.** Deal/Recycle currently recompute it from
   momentary wood sizes (4 duplicated sites), so a recycle-to-empty collapses it to 1 and ends the
   round after one rotation, while deals can extend it. Fix: extract one helper
   (`stall_cycle_length_for`); on churn use max(existing, momentary) so it never shrinks mid-epoch;
   reset only at progress bumps. Add an interleaved-churn full-cycle test: recycle-to-empty between
   rotations, assert the exact rotation count before stall-end.
5. **Medium — `!rotated` fire must not end the round when undealt hands can recreate rotatable
   piles.** End the round on a no-rotation fire only when nothing can rotate AND no hand card can be
   dealt into wood; otherwise count/reschedule. Add the recycle-to-empty-before-cycle-complete test.
6. **Medium — stall-end must respect target score.** Extract the blitz path's finish-or-round-over
   logic into a shared helper and use it in the stall-end branch; add a test where a stall score
   crosses target → `Finished` with winners.
7. **Medium — spawn-path self-consume coverage.** The paused-clock helper pre-takes the stall handle,
   so `try_rotate`'s consume-own-entry branch never runs in tests. Add a black-box test: advance
   clock, then poll public `activity()`/view until rotation appears (bounded), asserting repeated
   rotations — without taking the handle. Drop brittle white-box internal asserts where redundant.
8. **Medium — watchdog counting.** Split bounds like `selfplay::check_caps`: cap accepted-action steps
   (existing `step` counter) plus a consecutive-idle-poll cap reset on acceptance; stop counting idle
   passes against the step bound. Document the derivation (incl. target_score scaling or a CLI-visible
   constant rationale) instead of one-machine calibration.
9. **Should-fix — authoritative progress definition.** Add exhaustive `GameAction::is_round_advancing()`
   in protocol (new variants fail compilation until classified), a private `mark_progress` helper
   bundling bump + count/cycle reset, and `reset_progress` for replay load. Fix the doc comment that
   overclaims "round/score changes" bump the epoch.
10. **Should-fix — `try_rotate` visibility/shape.** Demote from `pub` (only spawn closure + in-module
    tests call it; external callers can double-rotate by detaching the timer). Extract a synchronous
    gated core if trivial so the no-await property is explicit; otherwise document spawn-internal with
    `pub(crate)` at minimum. Also: `debug_assert!`/warn-once when scheduling is attempted without
    `set_self_ref`; `finish_for_testing` bumps epoch + aborts pending task (mirror replay load).
11. **Docs.** Update `DESIGN.md` §5.8 to progress-based semantics (termination rule included) and
    document the grace default + `DBZ_STALL_GRACE_MS` guidance for human/paced deployments.

### Carried / deferred

- Collector record streaming to disk (item 3 above) — sister-branch refactor with ticket 18 writer.
- Branch convergence: land ticket 11 on `work/dutch-blitz-server`, then rebase/cherry-pick onto
  `work/bot-ml1`; expect `collect.rs` conflicts (watchdog here vs compressed writer there); re-run
  seed-94 collector test post-merge. `game.rs` exposure low.
- A policy endlessly taking accepted Post moves can still starve rotation by design (Post = progress);
  collector watchdog errors instead of hanging — accepted fallback.
- Duplicate-`zstd` dep edge and other ticket-18 nits live on the sister branch; untouched here.

## Delivery

Commit `133f572f4096d6282cf24d37ac116a79f4f992aa` on `work/dutch-blitz-server` — "Detect stalls by progress and rotate wood (ticket 11)".

Demo summary (accepted 2026-12-13): progress-based stall detection (`progress_epoch`, exhaustive `is_round_advancing()`, `mark_progress`/`reset_progress`) replaces legality gate + churn-invalidated epoch; latched cycle length, tick-based empty-wood handling, stall-end target-score `Finished` via shared `end_round_after_scoring`; default grace raised to 30s (collector 1s explicit unchanged); collector split watchdog (accepted-step + idle caps). Seed-94 all-simple now completes (180,679 records/61.0s, `game_end finished=true`; counts vary by wall-clock). Workspace fmt/clippy/test green. Review findings dispositioned above; AC3 restated activity-only. Convergence onto `work/bot-ml1` (rebase + `collect.rs` conflict + seed-94 re-run) follows as branch hygiene, not part of this commit.

Status: ready-for-demo
