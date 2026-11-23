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
