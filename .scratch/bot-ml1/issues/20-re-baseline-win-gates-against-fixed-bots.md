# 20: Re-baseline the win gates against the fixed bots

**What to build:** Re-run `bot-ml1`'s Win gates (Gate 1 vs three `bot-simple`, Gate 2 vs three
`bot-mid`) against the post-ticket-38 bots — the ones that no longer read buried Post Pile cards —
and record the results in `.scratch/bot-ml1/spec.md`.

**Blocked by:** dutch-blitz-server issue 38 (the fixed bots must be merged first).

**Status:** ready-for-demo

## Why

The gates were baselined against bots containing an information oracle (dutch-blitz-server ticket
38). Ticket 38 measured the strength change of the fix as within noise at n=300/70, and the old
gates are conservative against weakened baselines (a false pass is unlikely), but the spec's numbers
carry no pinned commit or seeds, so any future ml1 number compared against them is confounded.

## What to do

- [x] Pin the baseline: record the git commit of the fixed bots, the seeds, and the gate command
      used, alongside the gate numbers in `.scratch/bot-ml1/spec.md`.
- [x] Re-run Gate 1 (100 seeded games vs three `bot-simple`) and Gate 2 (200 seeded games vs three
      `bot-mid`) with the same seeds the gates were originally measured with, if recoverable;
      otherwise choose fresh seeds and say so.
- [x] If a gate moves, treat it as a gate-baseline change (re-baseline), not an ml1 regression, and
      record the new numbers with a date.
- [x] Account for the pre-existing stalls when choosing seed ranges (seed 94 stalls with an
      all-`simple` mix; seed 1071 in the mid series — dutch-blitz-server ticket 11).
- [x] Note the `candidates()` gap: it still advertises longer→shorter Post moves (server-legal)
      that fixed `simple`/`mid` refuse, so ml1's Post behavior differs from the baselines; state
      whether the gate measurement is affected.

## Acceptance criteria

- [x] `.scratch/bot-ml1/spec.md` Win gates section carries the new numbers plus pinned
      commit/seeds/date, and the stale-marker block added in ticket 38 is replaced by the
      re-baselined values.
- [x] The re-run uses the fixed bots (no buried-card oracle) and the seed range avoids the known
      stalls, or documents how stalls were handled.
- [x] Results (including any negative result) are recorded in the spec and in this ticket's
      Comments.

## Comments

### 2026-12-14 re-baseline run (HEAD `d2d140f975e037b01343f386f2344782be6f94b6`, branch `work/bot-ml1`)

Negative results first: **both canonical gates FAIL**, and the §5.3-prescribed seed-42 windows
cannot complete at all (seed-94 stall, below). No production code was changed.

**Artifact locate-or-retrain decision.** Searched first: repo `artifacts/**` contains both
`mid-100-policy` and `policy-smoke-001` (contrary to the run briefing, which expected
`artifacts/` to have been cleaned); `find ~/Documents -maxdepth 6` for either name found only
those two in-worktree directories, `mdfind "mid-100-policy"` found only the in-worktree
directory and `docs/ml.md`, and no `/tmp` probe directory contains a `mid-100-policy`. Because a
supervised artifact with a manifest existed, it was used as-is and **not** retrained/overwritten
today. Provenance from its manifest and file timestamps: dataset `mid-100-v2` built from
`data/raw/batch-002` (100 `.jsonl.zst` games, split seed 42, 88,299/16,574/18,969
train/val/test samples, 0 duplicates), autoencoder `artifacts/mid-100-ae-z16`
(`created_at_unix_secs` 1797219849 = 2026-12-13 22:44 EST, 22 epochs run, best 16), policy
`artifacts/mid-100-policy` (`created_at_unix_secs` 1797220048 = 2026-12-13 22:47 EST; config =
raw `data/raw/batch-002`, dataset `mid-100-v2`, base encoder `artifacts/mid-100-ae-z16`,
epochs 10, batch 32, seed 42, patience 3, lr 0.001, head `[64]`, unfrozen; 44,039 train /
8,265 val mid decisions; best epoch 3, val top-1 0.9850, NLL 0.0245). The 22:40 dataset →
22:44 autoencoder → 22:47 policy → 22:49 pre-existing 50-game partial benches
(`data/bench/v2-partial50-{simple,mid}-seed42`, both below spec game counts, not used as gates)
timestamps identify this as the §5.3 v2 retrain run of 2026-12-13; it is **not proven
byte-identical to any earlier artifact**, so the spec records these numbers as a fresh
re-baseline with retrain variance confounded rather than as a same-artifact bot-fix delta.
Dataset re-audit today: `python3 tools/audit_dataset.py --raw data/raw/batch-002 --dataset data/dataset/mid-100-v2`
→ **PASS** (100 games, 123,842 transitions, 0 rejected/duplicates; 71.7 s).

**Runs** (all `cargo run -q --release -p dutch-blitz-bot --bin bench -- ... --target-score 75 --model-dir artifacts/mid-100-policy --allow-fail`;
target 75 and game counts per §5.3 step 6; completed runs exit 0 via `--allow-fail` with
`gate_passed: false`, `gate_overridden: true` in `bench.json`):

| Attempt | Command (differs only as shown) | Wall time | Exit | Result |
|---|---|---:|---:|---|
| Gate 1, prescribed seed 42 | `--opponent simple --games 100 --seed 42 --out data/bench/v2-gate1` | 18.0 s | 1 | **Stalled**: game 52 (seed 94) 100,000 steps, 4 rounds, 0 idle polls; no `bench.json`/`bench.md` written |
| Gate 2, prescribed seed 42 | `--opponent mid --games 200 --seed 42 --out data/bench/v2-gate2` | 7.9 s | 1 | **Stalled** identically at seed 94; no report written |
| Gate 1, base seed 95 (intermediate) | `--opponent simple --games 100 --seed 95 --out data/bench/v2-gate1` | 8.2 s | 0 | Completes: 44/100 sole wins, 1 tie, rate 0.440, avg ml1 66.290 vs simple 51.513 — **FAIL** (rate). Superseded by the unified-seed run below (same out dir overwritten) |
| Gate 2, base seed 95 | `--opponent mid --games 200 --seed 95 --out data/bench/v2-gate2` | 16.2 s | 1 | **Stalled**: game 183 (seed 278), 100,000 steps, 5 rounds; no report |
| Gate 2, base seed 279 | `--opponent mid --games 200 --seed 279 --out data/bench/v2-gate2` | 9.3 s | 1 | **Stalled**: game 69 (seed 348), 100,000 steps, 11 rounds; no report |
| Gate 2, canonical base seed 349 | `--opponent mid --games 200 --seed 349 --out data/bench/v2-gate2` | 16.3 s | 0 | **44/200 sole wins, 2 ties, rate 0.220; avg ml1 52.580 vs mid 52.770 — FAIL** (rate not > 0.25 and no score advantage). Calibration (4×mid): 59/200, 0.295, 57.905 vs 50.953 |
| Gate 1, canonical base seed 349 | `--opponent simple --games 100 --seed 349 --out data/bench/v2-gate1` | 7.9 s | 0 | **46/100 sole wins, 1 tie, rate 0.460; avg ml1 65.830 vs simple 51.440 — FAIL** (rate < 0.50; score advantage holds). Calibration: 33/100, 0.330, 60.220 vs 52.380 |

0 rejected actions in both canonical runs; outcome counts are the full 100/200 per series.
Seed-selection procedure (outcome-blind, recorded here in full): prescribed base 42 → stall at
94 in both gates → base 95 (smallest shift past 94; Gate 1 completed, Gate 2 stalled at 278) →
base 279 (past 278; Gate 2 stalled at 348) → base 349 (past 348; first window completing both
gates). The canonical Gate 1 uses the same base 349 as Gate 2 for a single pinned seed range;
the intermediate seed-95 Gate 1 (44/100, also FAIL) shows the Gate 1 verdict is not an artifact
of the one canonical window. No canonical window contains seeds 94/278/348 or mid-series stall
seed 1071. Contradicting the run briefing's expectation, bench's internal caps did **not** make
the seed-94 stall harmless: the 100,000-step cap aborts the whole run with exit 1 and no
outputs (the 1 h idle grace never engages, 0 idle polls). Reported bench limitation (not fixed,
out of scope): a stall in either series — the error names neither the primary nor the
calibration series, and the identical seed-94 stall under both opponents is consistent with
the common calibration series — voids the entire report instead of being recorded per-game.

**Delta vs previously recorded supervised numbers.** `docs/ml.md` §7 / ticket 14 record Gate 1
32/100 (0.320, score 8.200) and Gate 2 36/200 (0.180, score 5.110). Verified against ticket 14
and `docs/bot-ml1/bench-compare-spec/comparison.json`: those were `artifacts/policy-smoke-001`
at **seed 7, target 10** — so the scores (target-10 scale) are not comparable with the
target-75 re-baseline, and the rate changes (0.320 → 0.460; 0.180 → 0.220) confound the
ticket-38 bot fix, the smoke → mid-100-v2 artifact change (incl. Dec-13 retrain variance), and
the seed/target change. Per the ticket, any movement is recorded as a gate-baseline change,
not an ml1 regression (or improvement) attributable to the fix alone; both gates still fail.

**`candidates()` gap — measurement affected?** Yes in the "measures as-is" sense, unquantified:
`candidates()` (`crates/bot/src/policy.rs:88-129`) includes every server-legal `move_to_post`
satisfying `post_pair_legal` only, including longer→shorter Post moves, whereas fixed
`simple`/`mid` refuse those (length rule in `last_resort_move`, `policy.rs:221-225`) and refuse
emptying a single-card Post without a Blitz refill (`policy.rs:209-211`). `bot-ml1`'s
`model_decision` (`crates/bot/src/ml1.rs:155-176`) argmaxes exactly that candidate list, so the
gate numbers include whatever those moves do in play. `bench.json` records no per-action
breakdown, so the effect size cannot be separated from these runs; whether longer→shorter
cycling contributes to the step-cap stalls is unproven (accepted Post moves count as progress
and can suppress stall rotation — `policy.rs:173-178` — but the bench error names no
series/action).

### Review round 1 fixes (docs-only, items 4–8; gate numbers unchanged, no re-run)

- **Item 4 — spec precision.** (a) Both literal canonical commands now inline in spec §Win
  gates (seed 349, target 75, `--games 100`/`200`, `--model-dir artifacts/mid-100-policy`,
  outs `data/bench/v2-gate{1,2}`, `--allow-fail`), citation fixed to `docs/ml.md` §5.9 step 6,
  with a note that bench caps stayed at defaults (no `--max-*` flags; 100,000 steps / 1,000
  rounds / 2,000 idle polls as recorded in `bench.json`). (b) Retention reworded: artifact
  *used as-found on 2026-12-14*; byte-identity to any earlier artifact unproven (the
  "not demonstrably retained" phrasing removed). (c) "Outcome-blind" qualified: the seed scan
  was Gate-2-driven and outcome-blind *for Gate 2*; Gate 1 @95 was already known FAIL (44/100)
  when base 349 was found, and Gate 1 was re-run at 349 only to unify the pinned range.
  (d) Gate 2 score glossed "−0.19, essentially tied" beside 52.580 vs 52.770. (e) One sentence
  pre-registers the next-baseline rule: record the first completing window per gate via the
  stall-seed+1 rule, on completion only, before running.
- **Item 5 — tracked evidence.** Canonical outputs copied to
  `docs/bot-ml1/win-gates-2026-12-14/gate1/{bench.json,bench.md}` and `…/gate2/…` after
  verifying contents match the spec numbers (seed 349, target 75; Gate 1 46/100/0.460
  65.830 vs 51.440, calibration 33 sole + 1 tie; Gate 2 44/200/0.220 52.580 vs 52.770,
  calibration 59 sole + 1 tie; both `gate_passed: false`). SHA-256 recorded in spec:
  `artifacts/mid-100-policy/manifest.json`
  `b28d1a9338cec81dae11f3f078289157920439c3c8774f045634a1a7ff04b5cf`; loaded checkpoint
  `best.bpk` (manifest `best_checkpoint`; canonical file loaded by `PolicyArtifact::load`;
  `model.bpk`/`model.mpk` byte-identical copies of it)
  `e1990db5c5d3c4b308aadcd0fcbf8d135db32d964216a9141a92ad8ef4abcb73`.
  Run index: header inspected (`date,label,run_dir,flavor,seed,key_config,best_epoch,best_val,last_val`
  — no dedicated dataset/encoder columns, but the precedent `flavor=policy` smoke row shows
  policy rows are carried there, with dataset/encoder provenance in the artifact manifest);
  appended via the canonical `tools/plot_training.py --index` path as
  `2026-12-14,policy-v2,artifacts/mid-100-policy,policy,42,epochs=10;batch_size=32;learning_rate=0.001;latent_dim=16;head_hidden=[64];freeze_encoder=false,3,nll=0.0245331;accuracy=0.984997;random_baseline=0.717403,nll=0.024757;accuracy=0.987417;random_baseline=0.717403`.
- **Item 6 — `candidates()` hazard at home (comments/docs only, no behavior change).** WARNING
  lines added to the `candidates()` doc comment in `crates/bot/src/policy.rs`: included Post
  moves are round-advancing per protocol classification and can ping-pong; fixed `simple`/`mid`
  refuse longer→shorter and unrefilled single-card Post moves in `last_resort_move`, but the
  candidate list does not filter them. Known-limitations bullet added in `docs/ml.md` §6 (after
  the policy-accuracy bullet): `candidates()` includes server-legal moves demonstrators never
  choose; ml1 argmaxes the raw list (off-distribution extrapolation); narrowing `candidates()`
  would invalidate/rebuild datasets — decision deferred.
- **Item 7 — `docs/ml.md` pointers.** §5.9 step 6 annotated: canonical base currently 349
  (ticket 20); seed 42 aborts at stall seed 94 in bench. §7 recorded-results row added for the
  2026-12-14 re-baseline (Gate 1 46/100 0.460 65.830 vs 51.440 FAIL; Gate 2 44/200 0.220
  52.580 vs 52.770 FAIL; confounds: fixed bots + Dec-13 retrain instance + seed/target change
  vs historical smoke seed 7/target 10), cross-linking the §6 `candidates()` limitation bullet.
- **Item 8 — errata.** (i) Calibration tie counts, verified from the tracked `bench.md` files:
  Gate 1 calibration 33 sole wins **+ 1 tie** (0.330, 60.220 vs 52.380); Gate 2 calibration
  59 sole wins **+ 1 tie** (0.295, 57.905 vs 50.953). The round-0 table stated the primary
  tie counts but omitted these calibration ties. (ii) Seed-7 rationale (adjudication 3): the
  original supervised gates (ticket 14) used seed 7 / target 10 with `policy-smoke-001` via
  `bench-compare`; seed 7 was not reused because artifact, target, and protocol all changed
  (§5.9 `bench`, `mid-100-policy` Dec-13 retrain instance, target 75 — and the prescribed
  seed-42 windows stall, hence the Gate-2-driven scan to 349). (iii) Forward rule: future
  intermediate bench attempts should use distinct `--out` dirs — in round 0 the Gate 1 seed-95
  intermediate run wrote to `data/bench/v2-gate1` and was overwritten by the canonical seed-349
  run in the same directory, so its outputs survive only in the round-0 comment above.
  (iv) Citation errata: round-0 references to "§5.3 step 6" should read §5.9 step 6 (the
  concrete iteration commands); spec/docs fixed in round 1, round-0 text left as history.

**Verification (round 1):** copied evidence byte-identical to `data/bench/v2-gate{1,2}` —
`cmp` OK for all four files and SHA-256 match (gate1 `bench.json`
`de9fb269a975f0ae794ddead5c18e805e0c968cc51916e827cef89fb39ddc588`, `bench.md`
`840f401b8de9c785f9092f60b2ddeda817464659e606bde2ef135d2eb7e2b340`; gate2 `bench.json`
`382d77d46098820207bc5ba8884cde5572f04d571fb0b0523121f4319b94392a`, `bench.md`
`358973f43fff10996fa221cad16c6269bac4fb8019f5d4d7bdf9ba8fb22befd6`);
`cargo fmt --all --check` exit 0; `cargo clippy -p dutch-blitz-bot --all-targets -- -D warnings`
exit 0. No gate re-run; numbers unchanged.

## Review findings

Three parallel reviews (Rusty-reviewer: docs/measurement quality + spec; general: architecture;
researcher: FIT, all ACs met). Canonical numbers cross-checked against on-disk bench.json by two
reviewers. Aggregated with dispositions; all round-1 items are docs-only.

### Adjudicated by lead

1. **Seed-shifting methodology accepted.** Sequential stall-seed+1 shifting, driven by Gate 2
   completions, all attempts recorded, both windows FAIL (no pass obtained by shopping). Wording
   must be qualified (item 4 below). No re-run.
2. **Bench stall seam is a follow-up ticket, not ticket 20.** The 3600s bench grace is deliberate
   (determinism — identical-report guarantee); shortening it to the collector's 1s would break that
   interface and would not fix Post-move cycling (Post moves are progress at any grace). The real
   defect is all-or-nothing stall aborts. Deferred to new ticket
   `.scratch/bot-ml1/issues/23-record-bench-stalls-instead-of-voiding-reports.md`.
3. **Fresh-seed rationale (seed 7 not reused).** Original supervised gates were seed 7 / target 10
   with the smoke artifact; not reused because artifact, target, and protocol all changed
   (mid-100-v2, target 75). Recorded in round 1.

### Sent back to coder (round 1, docs-only)

4. **Spec precision fixes.** (a) Inline both literal canonical bench commands (seed 349, target 75,
   artifact, outs, --allow-fail) and fix the citation to docs/ml.md §5.9 step 6 (not §5.3 step 6).
   (b) Reword artifact retention: used as-found 2026-12-14; byte-identity to any earlier artifact
   unproven (not "not retained"). (c) Qualify "outcome-blind": Gate-2-driven; Gate 1@95 was already
   known FAIL (44/100) and re-run at 349 only to unify the range. (d) Gate 2 score gloss
   "(−0.19, essentially tied)". (e) Pre-register next-baseline seed rule: first completing window per
   gate via stall-seed+1, chosen/recorded before running (one sentence in spec).
5. **Tracked evidence.** Copy canonical `data/bench/v2-gate{1,2}/bench.json` + `bench.md` to tracked
   `docs/bot-ml1/win-gates-2026-12-14/`; record SHA-256 of artifact `manifest.json` + loaded checkpoint
   file(s) in spec; add the run's row to `docs/bot-ml1/run-index.csv` if its format allows (inspect
   header first; skip with note if not).
6. **`candidates()` hazard at its home.** Add warning line to `candidates()` doc comment in
   `crates/bot/src/policy.rs` (included Post moves are round-advancing and can ping-pong; fixed
   simple/mid refuse longer→shorter / unrefilled single-card) and a Known limitations bullet in
   `docs/ml.md`. (Comment/docs only — no behavior change.)
7. **docs/ml.md pointers.** Annotate §5.9 step 6 (canonical base currently 349; seed 42 stalls at
   seed 94 in bench), add §7 re-baseline row (2026-12-14, both FAIL, confounds), cross-link the
   `candidates()` limitation.
8. **Errata note.** Round-1 comment records calibration tie counts (Gate1 calib 33 sole + 1 tie;
   Gate2 calib 59 sole + 1 tie — verify from bench.md) and the seed-7 rationale (adjudication 3);
   future intermediate attempts should use distinct `--out` dirs.

### Carried / deferred

- Bench stall recording + series-tagged errors + unified grace policy across bench/selfplay —
  new ticket 23 (adjudication 2).
- Where `candidates()` filtering should live (candidates vs ml1-only) — decision sequenced with
  dutch-blitz-server ticket 39 (now wontfix/cancelled, so re-sequence: filtering decision is its own
  future ticket; note datasets would need retraining if candidates() narrows).
- `BenchmarkReport` self-description fields (artifact hash, fallback, grace, commit) — bundle with
  ticket 23.

## Delivery

Commit `c087f5de82db98233610cc76aeac39534e8fdbfd` on `work/bot-ml1` — "Re-baseline the win gates against the fixed bots (ticket 20)".

Demo summary (accepted 2026-12-14): gates re-run vs fixed bots at canonical seed 349 (seed 42 aborts at stall seed 94 in bench; sequential stall-seed+1 shifting recorded): Gate 1 46/100 (0.460, 65.830 vs 51.440) FAIL, Gate 2 44/200 (0.220, 52.580 vs 52.770) FAIL. Spec pins commit d2d140f, date, literal commands, artifact SHA-256s; canonical bench outputs tracked under docs/bot-ml1/win-gates-2026-12-14/; candidates() hazard documented. Bench stall-recording follow-up filed as ticket 23.

Status: ready-for-demo
