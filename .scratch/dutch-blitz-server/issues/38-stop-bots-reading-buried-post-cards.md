# 38: Stop the bots reading buried Post Pile cards

**What to build:** Remove the oracle in `crates/bot/src/policy.rs` that peeks at the card underneath a
Post Pile top. A Post card is face down under the exposed top and is visible to no player, so the
`simple` and `mid` policies are currently using hidden information. Replace it with a decision rule
that only uses information in the public view.

**Blocked by:** None. Independent of the protocol/visibility work in issue 39.

**Status:** ready-for-demo

## Why

`simple::last_resort_move` and `mid` both read `pile[pile.len() - 2]` and only take a Post-to-Post
move when that hidden card is playable to a Dutch pile:

- `crates/bot/src/policy.rs:237-238` — `beneath` in `simple::last_resort_move`.
- `crates/bot/src/policy.rs:342-344` — `beneath_playable` used to sort `mid`'s Post plays.
- `crates/bot/src/policy.rs:461-462` — `beneath` in `mid::last_resort_move`.

Only the exposed top of a Post Pile is face up (`RULES.MD:99-120`); the rest is revealed one card at
a time as the top is played. The public view happens to serialize full piles (issue 39), which is
why this is possible, but the information is hidden by the rules. The current comment even states the
opposite of the rules: a single-card pile is emptied and refilled from the **visible** Blitz top,
while a multi-card pile exposes a card **nobody can identify**.

So `simple` and `mid` are stronger than a legal player, and they are the baselines for
`bot-ml1`'s win gates.

## The only legal lookahead

When a Post top leaves:

- **Pile has cards underneath** (`len >= 2`): the new top is a buried, face-down card. Its identity is
  unknown to every player. There is no legal way to test whether it is Dutch-playable.
- **Pile becomes empty** (`len == 1`): `build_view`/`apply_action` refill it from the Blitz top when
  the Blitz pile is non-empty (`crates/server/src/game.rs:1061-1066` and `:1085-1088`). The Blitz top
  is public, so this replacement is known. Emptying a Post also sheds one Blitz card, which is
  always progress (+2 points and closer to ending the round).
- **Pile becomes empty with an empty Blitz**: it stays empty. Avoid this; it removes a playable slot.

## What to change

1. Delete every `pile[pile.len() - 2]` read and the `is_dutch_playable` calls that consume it.
2. Replace the "exposed card is playable" test with a visible-information rule for Post-to-Post
   moves: accept the move when `target_len >= source_len`, and reject a single-card source when
   `blitz_top` is `None`. Blitz→Post and Wood→Post sources keep their existing checks.
3. In `mid::choose`, drop the `chain` sort key. Sort Post plays by `(empty_pile_first, index)`; the
   "empty first" key is legal and meaningful because emptying sheds a Blitz card.
4. Use `card.number.checked_add(1) == Some(target_top.number)` in `simple` as well. `simple` currently
   subtracts (`crates/bot/src/policy.rs:268`), which underflows `u8` and panics in debug builds when a
   low source card is compared against a higher target top (e.g. blue 2 against yellow 5).
5. `simple::last_resort_move` and `mid::last_resort_move` are now identical; merge them into one
   file-scope helper shared by both policies.

### Why the length rule

Taking the top off a Post and putting it on another Post strictly increases the sum of squared Post
pile lengths when `target_len >= source_len`:

```text
ΔΣlen² = 2·(target_len − source_len) + 2  > 0
```

The sum is bounded, so a bot cannot cycle Post tops forever. This matters because a legal Post move
suppresses the server's stall rotation — `has_legal_play` counts Post-to-Post moves
(`crates/server/src/game.rs:1988-2011`), so a ping-pong loop would hang the round instead of letting
`try_rotate` end it.

## Acceptance criteria

- [ ] No `pile[len - 2]`, `beneath`, or `beneath_playable` remains in `crates/bot/src`.
- [ ] **Information-set invariance test:** two views that differ only in the identities of buried Post
      cards produce the same action from `simple::choose` and `mid::choose`.
- [ ] `last_resort_move_to_post` is rewritten so its source is a single-card pile (legal refill) or a
      target at least as long as its source (`target_len >= source_len`; corrected in review — the
      original wording had the comparison backwards).
- [ ] `mid_prefers_chaining_post` is removed or replaced: it asserts the cheating behavior.
- [ ] New tests: a longer pile is not split onto a shorter one; a single-card source is rejected when
      `blitz_top` is `None`; `simple` does not panic when the source number is below the target top.
- [ ] `returns_none_when_stuck` still returns `None` for both policies.
- [ ] A seeded collector run (`cargo run -p dutch-blitz-bot --bin collect` or the in-process test)
      finishes with no unbounded Post shuffle — bounded consecutive Post moves and no per-game record
      blow-up (restated in review: "fewer records than before" was a poor proxy and is neither met
      nor desirable; see `## Review findings`).
- [ ] `cargo fmt --all --check`, `cargo clippy -p dutch-blitz-bot --all-targets -- -D warnings`, and
      `cargo test -p dutch-blitz-bot` pass.
- [ ] The ticket comments record the measured strength change. The re-baseline of `bot-ml1`'s win
      gates is **record-only for this ticket** (lead ruling): a dated stale marker was added to
      `.scratch/bot-ml1/spec.md` and the actual re-run is tracked in
      `.scratch/bot-ml1/issues/20-re-baseline-win-gates-against-fixed-bots.md`.

## Notes

- This does not require the protocol change in issue 39. The bots simply stop using information the
  view should not have exposed.
- Do not compensate by giving the bots a different oracle (e.g. reading `wood` internals or the
  server's `hidden` state). The point is that decision inputs match a legal player's view.
- If issue 39 later truncates Post Piles to their top, the `len` checks above must keep working;
  issue 39 is responsible for preserving own-pile depth in the view.

## Comments

### Agent change summary (branch `work/dutch-blitz-server`, uncommitted — for lead review)

`crates/bot/src/policy.rs`:

- Deleted every `pile[pile.len() - 2]` read, both `beneath` / `beneath_playable` sites, and both
  `is_dutch_playable` helpers. The only remaining `len() - 2` in `crates/bot/src` is card-id string
  parsing in `runner.rs` (`"<uuid>:<color>:<number>"`), unrelated to Post piles.
- `simple::last_resort_move` and `mid::last_resort_move` merged into one file-scope
  `last_resort_move(me)` shared by both policies (no `dutch` param needed any more). It walks
  Blitz → Posts → Wood, keeps the gender + `checked_add(1) == Some(target_top.number)` checks for
  every source, and adds the Post-only rules: reject a single-card source when `blitz_top` is `None`,
  and reject `target_pile.len() < source_len`. Per the lead's ruling, Blitz→Post and Wood→Post are
  re-enabled — after deleting the `beneath` gate they keep only their existing card checks (they were
  previously always rejected because `beneath` was `None`).
- `mid::choose` sort key for Post plays is now `(empty_pile_first, index)`; the `chain` key is gone.
- `checked_add` also removes the `u8` underflow panic at old `policy.rs:268` (blue 2 vs yellow 5).

Tests in `policy.rs` (red → green):

- Added `buried_post_cards_do_not_change_the_action` (information-set invariance: views differing
  only in buried Post identities give the same action from `simple::choose` and `mid::choose`),
  `longer_pile_is_not_split_onto_a_shorter_one`,
  `single_card_source_is_rejected_when_blitz_is_empty`,
  `simple_does_not_panic_when_source_number_is_below_target_top`.
- Rewrote `last_resort_move_to_post` (single-card source + visible `blitz_top` refill; asserts
  `MoveToPost { source: Post { index: 1 }, target_post: 0 }` for both policies).
- Replaced `mid_prefers_chaining_post` with
  `mid_orders_post_plays_by_index_not_by_buried_cards` (asserts index 0).
- `returns_none_when_stuck` still returns `None` for both policies.

Two pre-existing failures at HEAD had to be fixed for the `cargo` acceptance criteria (both reproduced
on the untouched baseline):

- `render.rs` had lost the `you_marker` in commit 69993a1, which failed
  `render::tests::board_contains_key_substrings` and tripped `clippy -D warnings` (unused `you`).
  Restored `" (you)"`.
- `pacing.rs:43` had a `cargo fmt --all --check` violation (`/ 100,0)`); fixed by `cargo fmt`.

Checks: `cargo fmt --all --check`, `cargo clippy -p dutch-blitz-bot --all-targets -- -D warnings`,
and `cargo test -p dutch-blitz-bot` (65 passed, 3 ignored) all pass.

### Measured strength change

Strength probe = `bench::run_series` at target 75 (temporary bin, deleted after measuring), run on
baseline (pre-change) and on the fixed code with identical seeds:

| series | seeds / games | baseline | after |
| --- | --- | --- | --- |
| simple vs 3×mid | 42, 50 games | win_rate 0.100 (5 sole, 1 tie), avg 34.5 vs 57.6 | 0.100 (5 sole, 1 tie), 34.2 vs 57.6 |
| mid vs 3×simple | 42, 50 games | 0.560 (28 sole), 69.5 vs 48.2 | 0.560 (28 sole), 69.5 vs 48.2 |
| simple vs 3×mid | 42, 52 games | 0.096 (5 sole, 1 tie), 34.8 vs 57.9 | 0.096 (5 sole, 1 tie), 34.6 vs 57.9 |
| mid vs 3×simple | 42, 52 games | 0.538 (28 sole), 68.9 vs 49.0 | 0.538 (28 sole), 68.9 vs 49.0 |
| simple vs 3×mid | 1000, 300 games | 0.083 (25 sole, 0 ties), 36.9 vs 56.7 | 0.080 (24 sole, 1 tie), 36.9 vs 56.8 |
| mid vs 3×simple | 1000, 70 games | 0.486 (34 sole), 70.8 vs 50.0 | 0.486 (34 sole), 70.8 vs 50.0 |

**Measured change: no change detectable at these sample sizes (n=300/70)** (simple 0.083 → 0.080
over 300 games = one game; mid identical in every run). The reason is structural, not a measurement
artifact: `last_resort_move` is only reached when hand and wood are both empty *and* no Dutch play
exists, and in 300 collector games `simple` reached it **0 times before and 0 times after** (per-policy
`move_to_post` over 300 games: simple 0 → 0, mid 3292 → 3293, random 10538 → 10538). The oracle was
real — the unit tests demonstrate it — but it was almost never decisive in self-play.

Two limits on what those numbers show:

- The effect of dropping `mid`'s `chain` sort key was **inferred, not directly measured**: only 2 of
  300 games produced different action sequences, and the probe reports aggregate win rate, so no run
  isolates the sort-key change on its own.
- "No change detectable at these sample sizes (n=300/70)" states the resolution of this measurement,
  not proof of equivalence. Expect the same when re-running `bot-ml1`'s gates: a shift there is more
  likely noise than an effect of this ticket.

### Collector record count (acceptance criterion note)

`cargo run -p dutch-blitz-bot --bin collect`, default mix (`simple,mid,random`), seeds 42+ — the
300-game run covers seeds 42–341. The all-`simple` mix is deliberately excluded: it stalls at seed
94 (pre-existing, ticket 11), so it cannot produce a finished baseline to compare against.

| run | baseline | after |
| --- | --- | --- |
| 20 games (the collect default: `--games` defaults to 20, `collect.rs:21-22`) | 25660 records | **25660 records** |
| 5 games (`--games 5 --seed 42`) | 6454 records | **6454 records** |
| 100 games | 123180 | 123397 |
| 300 games (seeds 42–341) | 366761 | **366978** |

Per-kind over 300 games: `move_to_post` 13830 → 13831, `play_to_dutch` 114683 → 114743,
`deal_wood` 217082 → 217224, `recycle_hand` 20866 → 20880.

- The 20-game default run finishes 20/20 on both sides with byte-equal totals (25640 transitions
  each).
- All 300/300 games emitted `game_end` on both sides — nothing hangs.
- Only **2 of 300** games have a different action sequence (games 31 and 231); game 31 accounts for
  the entire +217 delta (1555 → 1772 records).
- Longest run of consecutive `move_to_post` actions: **2** on both sides (baseline included), and
  per-game record max is 1960 on both sides. **No Post shuffle**, bounded or otherwise.

**Deviation to flag:** the AC says "fewer records than before"; the measured totals are equal (5-game
run) or +0.06% (300-game run), i.e. very slightly *more*, not fewer. The direction is explained by
the change itself: the old code rejected legal moves the new code accepts (Blitz/Wood sources were
dead, and Post sources required the buried card to be Dutch-playable), so where the old bot fell
through to `None` the new bot plays. The intent behind the AC — "finishes, no unbounded Post
shuffle" — holds on every measurement above. Lead to decide whether to accept the evidence as
written or restate the AC.

### `bot-ml1` win-gate re-baselining

`.scratch/bot-ml1/spec.md` "Win gates" (Gate 1: ≥50% of 100 games vs `simple`; Gate 2: >25% of 200
games vs `mid`) were baselined against the oracle-bearing bots. Both gates must be **re-run against
the bots as fixed here** before their numbers are trusted:

- Given the measured strength delta is within noise, re-baselining should reproduce the old gate
  values; if a gate moves, treat it as a gate-baseline change (re-baseline) rather than as an
  `ml1` regression, and record the new numbers in the spec.
- Re-baseline with the same seeds the gates were originally measured with so the comparison is
  apples-to-apples, and note the pre-existing stalls below when choosing a seed range.

### Pre-existing issues found while measuring (not caused by this ticket)

- Bench/collector stalls reproduce on the **untouched baseline**: seed 94 with an all-`simple` mix,
  and seed 1071 in the `mid vs 3×simple` series, both hit the 100k step cap in a pure
  `deal_wood`/`recycle_hand` loop with zero Post moves. Verified identical action counts on baseline
  and on the fixed code (`zz-cycle` tracer, since deleted), so this ticket neither introduces nor
  fixes them. Worth a separate ticket: the stall rotation never fires because `deal_wood`/
  `recycle_hand` keep bumping `stall_epoch`.
- The all-`simple` collector mix hangs at seed 94, so a `--policy-mix simple` run over seeds 42–…
  stops at game 52; seed ranges above 200 also stall around seed 256+. The default mix ran 300 games
  clean.

### Review round 1 fixes

Findings 4–9 under `## Review findings` → "Sent back to coder (round 1)". Findings 1–3 and 10 were
adjudicated by the lead, so the acceptance criteria, the `## Review findings` section, the `bot-ml1`
spec marker, ticket 11 and ticket 20 were left untouched. Branch `work/dutch-blitz-server`, all
changes uncommitted.

- **4 — shared legality predicate (done).** New file-scope `post_pair_legal(card, target_top)`
  (`checked_add(1) == Some(target_top.number)` plus alternating gender) is now used at all four
  sites: `candidates` (which still used `+1`), `last_resort_move`, mid step 2a, mid step 2b. That
  helper is the only place in the file that decides Post-pair legality.
- **5 — invariance gaps (done, test-first).**
  - `buried_post_cards_do_not_change_the_action` rewritten: three Post slots, each varied in turn;
    `candidates()` asserted invariant on every slot (needs `#[derive(PartialEq, Eq)]` on `Candidate`);
    `mid` asserted before `simple`, so on pre-fix code the oracle check is what fails instead of the
    old `u8` underflow masking it.
  - New `mid_post_play_sort_is_invariant_to_buried_cards`: both Post tops Dutch-playable, both piles
    equal length, buried identities flipped between the two views (the yellow Dutch piles with tops
    2 and 4 accept exactly one of the two legal buried identities each).
  - Fixtures made physically legal — `beneath(top) = top + 1` in the opposite gender, only the hidden
    color varying — via a `buried_for(top, color)` helper, in the invariance test,
    `longer_pile_is_not_split_onto_a_shorter_one`,
    `single_card_source_is_rejected_when_blitz_is_empty`,
    `simple_does_not_panic_when_source_number_is_below_target_top`,
    `mid_prefers_post_emptying_play` and `mid_orders_post_plays_by_index_not_by_buried_cards`.
  - **Discrimination proven, not assumed:** the file was rebuilt as pre-fix (HEAD) production code
    plus these tests and run — 16 passed, **8 failed**, including three clean oracle failures at the
    right spot: "the action must not depend on the buried Post card (slot 1)", "the sort must not
    depend on the buried Post cards", and "index decides, not the buried card". The remaining five
    fail on the pre-existing `policy.rs:268` underflow, which is itself the bug ticket 38 item 4
    removed.
- **6 — Comments edits (done).** The strength conclusion now reads "no change detectable at these
  sample sizes (n=300/70)" instead of claiming the bots are not measurably stronger or weaker, and
  the `chain` sort-key effect is explicitly labelled **inferred, not directly measured** (2 of 300
  games diverged; the probe reports aggregate win rate). The "5 games (the AC's default command)" nit
  is replaced by a measured 20-game row — the real default (`collect.rs:21-22`): 25660 → 25660
  records, 20/20 `game_end` on both sides. Collector evidence is scoped to the default mix
  (`simple,mid,random`), seeds 42–341, with the all-`simple` seed-94 stall (pre-existing, ticket 11)
  called out as the reason that mix is excluded. Tables kept.
- **7 — issue-39 dependency (done).** Comment on the `pile.len()` length-rule read in
  `last_resort_move`: if issue 39 truncates the acting player's Post piles to `[top]`, every pile
  reads as 1 and the rule silently degenerates, with no compile error.
- **8 — Blitz→Post coverage (done).** New `simple_moves_blitz_to_post_as_a_last_resort` (hand and
  wood empty, no Dutch play, visible Blitz top Post-playable but not Dutch-playable — the path the
  old `beneath` gate made unreachable). The `last_resort_move` doc now notes the `Wood` arm is
  shadowed by the recycle step: both callers return `RecycleHand` whenever `wood_count > 0`.
- **9 — nits (done).** The source-only single-card/empty-Blitz rule is hoisted out of the target loop
  (evaluated once per source as `post_source`) and the duplicated `if let ActionSource::Post` is
  gone; `"p1:blue:2b"` is now `"p1:yellow:5"` (the `<owner>:<color>:<number>` convention, and a card
  that is actually legal under `blue:4`); `longer_pile_is_not_split_onto_a_shorter_one` names its
  yellow Dutch pile as the oracle-discrimination guard; `last_resort_move` and `post_pair_legal` now
  sit above the `#region SimplePolicy` block so the cross-policy sharing is visible in the outline.

Final checks after the refactor: `cargo fmt --all --check` ✓, `cargo clippy -p dutch-blitz-bot
--all-targets -- -D warnings` ✓, `cargo test -p dutch-blitz-bot` ✓ — 67 passed, 3 ignored (65 before
round 1: +2 new tests). Nothing committed.

## Review findings

Three parallel reviews (Rusty-reviewer: code quality + spec conformance; general: architecture/module
shape; researcher: requirement fitness). Aggregated and severity-ranked; disposition per finding.

### Adjudicated by lead (ticket text corrected — no code change)

1. **AC7 "produces fewer records than before" — NOT MET as written (blocker → restated).**
   Measurements: 5g 6454→6454 (equal), 100g 123180→123397, 300g 366761→366978 (+0.06%; the +217 is
   confined to 1 of 300 games). Intent holds: 300/300 `game_end`, longest consecutive `move_to_post`
   run = 2 on both sides, per-game record max 1960 on both sides, and no-cycle is structural
   (Post→Post strictly increases Σlen²; Blitz/Wood→Post consume finite cards). Old wording was a
   poor proxy — record counts legitimately rise where the old code fell through to `None` on moves
   that are now legal. **Disposition: AC7 restated to "finishes (default mix, seeds 42–341) with no
   unbounded Post shuffle — bounded consecutive Post moves, no per-game record blow-up".**
2. **AC3 wording inverted (nice-to-have → corrected).** AC said source "at least as long as its
   target" (source ≥ target); item 2 and the ΔΣlen² derivation require `target_len >= source_len`.
   The code (policy.rs:226) follows item 2 and is correct; the AC text was wrong.
   **Disposition: AC3 wording corrected.**
3. **AC9 win-gate re-baseline (should-fix → split from this ticket).** The measurement recording is
   done; the re-baseline was not. `.scratch/bot-ml1/spec.md` gates are unpinned (no commit/seed) and
   were measured against oracle-bearing bots. Researcher assessment: false-pass risk is low (old
   gates are conservative against weakened baselines); main risk is comparability of future ml1
   numbers. **Disposition: AC9 ruled record-only for this ticket; dated stale marker added to the
   bot-ml1 spec; follow-up ticket `.scratch/bot-ml1/issues/20-re-baseline-win-gates-against-fixed-bots.md`
   created.** Residual noted there: `candidates()` still advertises longer→shorter Post moves
   (server-legal) that fixed `simple`/`mid` refuse, so ml1's Post behavior differs from the baselines.

### Sent back to coder (round 1)

4. **should-fix — legality predicate written 4×** (policy.rs:110, :213, :373, :408) and already
   drifted (`candidates` uses `+1`, the helper uses `checked_add`). Extract one shared predicate
   (checked_add + alternating gender) used at all four sites. *(arch S1; Rusty 4)*
5. **should-fix — invariance coverage guards one branch of one policy.** Add: a mid-sort-path
   invariance variant (both post tops Dutch-playable, buried identities flipped); an assertion that
   `candidates()` is invariant (derive `PartialEq` on `Candidate` or map to `GameAction`);
   variation over every buried Post slot rather than one; and physically legal buried cards
   (beneath(top) = top+1 with opposite gender per RULES.MD:105-114). *(arch S2; Rusty 1+2;
   researcher 7)*
6. **should-fix — Comments edits.** Soften the strength conclusion to "no change detectable at these
   sample sizes" and state explicitly that the `chain`-sort-key effect was inferred, not directly
   measured; fix the factual nit "5 games (the AC's default command)" — the default is 20 games;
   scope the collector evidence to the default mix, seeds 42–341, cross-referencing the seed-94
   all-simple stall. *(researcher 1, 5, §6)*
7. nice-to-have — issue-39 dependency comment at policy.rs:216: `post_piles[i].len()` silently
   becomes 1 for every pile if issue 39 truncates to `[top]`, degenerating the length rule with no
   compile error. *(arch N2; researcher 4)*
8. nice-to-have — test the re-enabled Blitz→Post last-resort path in `simple` (currently only
   mid's step 2a is covered); note in the doc that the Wood arm is shadowed by the recycle step.
   *(arch N1)*
9. nice-to-haves while in the file: hoist the source-only single-card rule out of the target loop
   and dedupe the `if let ActionSource::Post` match *(Rusty 3)*; fix test id `"p1:blue:2b"` to the
   `<owner>:<color>:<number>` convention *(Rusty 5)*; one-line comment naming the
   oracle-discrimination setup in `longer_pile_is_not_split_onto_a_shorter_one` *(Rusty 6)*; move
   `last_resort_move` out of the `#region SimplePolicy` block so the cross-policy sharing is
   visible *(arch N3)*.
10. **AC8 verification:** cargo fmt/clippy/test ran green twice independently — coder (65 passed,
    3 ignored) and the architecture reviewer re-run post-change (65 unit + 6 integration; also
    confirmed the render.rs/pacing.rs fixes were genuinely pre-existing at HEAD). The lead's session
    is permission-blocked from cargo; recorded here as the AC8 evidence line.

### Carried / deferred (not blocking this ticket)

- **Pre-existing stall** (seed 94 all-simple mix, seed 1071 mid series; pure `deal_wood`/`recycle_hand`
  loop keeps bumping `stall_epoch` so `try_rotate` never fires — identical on baseline): out of scope
  here; it is ticket 11's AC 4. Repro recorded in ticket 11's Comments.
- Arch N4: migrate older hand-built `Observation` fixtures to `obs_for` when next touching the file.
- Arch N5: extract shared player-line formatting so the `(you)` marker cannot drift between
  `board_string` and `own_state_line`; **commit message must call out the bundled render.rs/pacing.rs
  pre-existing repairs.**
- Wire view still serializes full Post stacks — issue 39's scope (still `needs-triage`); the
  structural guard (view type cannot express buried cards) belongs to issue 39 option 1. For now the
  invariance tests are the runtime guard.

## Delivery

Commit `1b5cee8` on `work/dutch-blitz-server` — "Stop bots reading buried Post Pile cards (ticket 38)".

Demo summary (accepted 2026-12-12): oracle removed from every `crates/bot` decision path;
visible-information Post-to-Post rule (`target_len >= source_len`, single-card source needs visible
Blitz top); `checked_add` underflow fix; `mid` sort key `(empty_pile_first, index)`; shared
`last_resort_move` + `post_pair_legal`; invariance/length/refill/underflow/Blitz tests (67 passed,
3 ignored); fmt/clippy green. Review findings all dispositioned (AC7 restated, AC3 corrected, AC9
split to bot-ml1 ticket 20, round-1 fixes applied, `#region Shared` added per user review comment).
Carried: pre-existing stall → ticket 11 Comments; nice-to-haves noted in `## Review findings`.

Status: ready-for-demo
