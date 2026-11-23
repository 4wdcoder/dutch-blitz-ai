# 03: Ingest and validate game snapshots

**What to build:** Typed ingestion for the collector's JSONL records and a validation layer
in `crates/ml::features` that rejects inconsistent public states instead of repairing them.
Resolve the five open questions from `docs/TRAINING_PLAN.md` §15 using collected data and
record the answers in this ticket's `## Comments` section.

**Blocked by:** 02: Build the headless self-play collector.

**Status:** ready-for-agent

- [ ] `RawRecord` and `GameSnapshot` deserialize collector records using the shared protocol
      types; malformed JSON and missing fields produce typed errors.
- [ ] Validation checks card identity consistency, colour, number 1–10, known owner, four
      unique players and seats, and that each visible card ID appears at most once.
- [ ] Validation checks `blitz_top` and `wood_top` are `None` exactly when their count is
      zero, and that each post pile's last card is its exposed top.
- [ ] Validation checks central Dutch piles are consecutive 1..10 from the bottom, stop at a
      complete 10, agree with their `top` and `complete` fields, and never exceed four piles
      per colour.
- [ ] Validation checks phase, round, target score, and that every player has a score entry.
- [ ] Errors distinguish duplicate visible cards, inconsistent counts, malformed piles,
      bad player data, and bad game metadata. Nothing is silently rewritten.
- [ ] The duplicate `BOT4:red:9` observation from the plan is investigated against collected
      records and the server's `apply_action` path; the cause is documented.
- [ ] The zero-Blitz-with-top case, maximum piles per colour, post-pile counts, and whether
      full post-pile contents are genuinely public are each resolved and documented.
- [ ] Tests cover one valid snapshot plus at least six invalid cases, using small checked-in
      fixtures rather than a large data file.
- [ ] A test confirms validation never consults hidden card identities.

## Review notes

- Rusty-reviewer fixes applied: Ready-phase (round 0) snapshots now validate; Waiting states may be empty; score entries must belong to known players; player-owned cards must be owned by their player; count bounds added; thiserror used for error types; hidden-ids test renamed to reflect public-only input. Deferred: post-pile count helper (use core config), fixture files, rand removal.

## Comments

### Investigation findings

Command run:
`cargo run -p dutch-blitz-bot --bin collect -- --out /tmp/scratchpad/dbg --games 2 --seed 7 --target-score 2 --players 4`
produced 417 records across 2 games.

1. **Duplicate `BOT4:red:9` (open question 1).** No duplicate visible card id occurs in any
   collected record (checked `observation_before`/`observation_after` across 415 transitions:
   Dutch piles all cards + Blitz/Wood/post tops). `apply_action` removes a card from its
   source before adding it to a Dutch pile, so a single snapshot never contains the same
   card in two visible locations. The `BOT4:red:9` duplication in the plan's supplied snapshot
   is a synthetic/stale inconsistency, not a simulator behavior. Strict validation therefore
   rejects any snapshot with a duplicate visible card id.

2. **Zero Blitz count with non-null top (open question 2).** Zero cases in collected data.
   Validation enforces `blitz_top`/`wood_top` are `None` exactly when their count is zero.

3. **Maximum Dutch piles per color (open question 3).** Observed maximum is 4 concurrent
   piles per color. Validation rejects more than 4 piles per color.

4. **Post-pile counts (open question 4).** The server's `build_view` serializes full
   `post_piles: Vec<Vec<PublicCard>>`, so counts are available as `post_piles[i].len()`.
   For 4 players each player has 3 post piles; for 2 players, 5. Validation checks
   `post_piles.len()` against the config-derived count and that each pile's (sole exposed)
   top is consistent with its last card.

5. **Full post-pile visibility (open question 5).** Full post-pile contents are genuinely
   public: `crates/server/src/game.rs::build_view` serializes every card in each post pile,
   not just the top. Validation uses those full contents for card-identity and consistency
   checks. For model inputs, ticket 04 keeps the plan's top-only visibility decision: only
   Blitz/Post/Wood tops are encoded, while buried post-pile cards remain location class 0
   (unknown). Full post-pile contents are retained in the snapshot for later use.

### Visibility decision for ticket 04

Protocol exposes full post piles; feature encoding uses top-only for Blitz/Post/Wood per the
plan's visibility table. Validation rejects duplicate visible ids across Dutch piles plus
all player tops (Blitz top, Wood top, and each post pile's top). Buried post-pile cards are
validated for identity but are not part of the duplicate-visible check and are encoded as
unknown by ticket 04.
