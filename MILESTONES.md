# Dutch Blitz Server — Milestones

Status: implementation plan
Date: 2026-11-20
Companion design: `DESIGN.md`

This file defines the implementation sequence for coding agents. Each milestone is a separate deliverable. A coding agent must complete the milestone, run its demo and checks, report the result, and **stop for user verification** before starting the next milestone.

The design in `DESIGN.md` is binding. Do not invent rule behavior that is not covered there. If a rule is genuinely ambiguous, stop and ask rather than guessing.

---

## 1. How to Use This Plan

1. Read `RULES.MD`, `SERVER_REQUIREMENTS.MD`, and `DESIGN.md` before starting M0.
2. Implement only the current milestone. Do not scaffold future milestones "while you are there."
3. Keep the rules engine in `core` free of HTTP, Tokio, and I/O.
4. Add tests with each milestone. A milestone is not complete because the happy path works manually.
5. Run the full workspace checks before reporting.
6. Report:
   - what was implemented;
   - exact commands used for the demo;
   - test results;
   - known limitations or deferred items;
   - confirmation that no hidden information leaks into public views or action logs.
7. Stop and wait for approval before the next milestone.

---

## 2. Global Definition of Done

Every milestone must satisfy all of the following unless the milestone explicitly says an item is deferred:

- `cargo fmt --check` passes.
- `cargo clippy --workspace --all-targets -- -D warnings` passes.
- `cargo test --workspace` passes.
- New behavior has unit, fixture, or integration tests as appropriate.
- The milestone demo works from a clean checkout.
- Public views, activity events, and training logs contain no hidden card identities or hidden order.
- The server starts from documented configuration and shuts down cleanly.
- README or milestone notes are updated for new commands and configuration.
- The coding agent stops and reports for user review.

### Hidden-information rule

The following must never appear in a public view, activity event, or per-action training-log observation:

- hand cards or hand order;
- Blitz cards below the visible top;
- Wood cards below the visible top.

Full hidden state is allowed only in the server process and in `round_start` / `round_end` / `game_end` training snapshots.

---

## 3. Milestone Overview

| Milestone | Theme | Main outcome |
|---|---|---|
| M0 | Skeleton and connectivity | Server runs; create/get game works |
| M1 | Lobby, setup, start barrier | Players join, deal is deterministic, all start together |
| M2 | Dutch Piles, concurrency, monitor | Shared-pile races work; live activity feed works |
| M3 | Post Piles and refill chains | Post moves and Blitz refills work; round can end |
| M4 | Wood Pile and stall rotation | Deal/recycle and forced rotation work |
| M5 | Scoring, multi-round, game end | Full game from first deal to 75 points |
| M6 | Hardening, replay, docs | Reliable, replayable, documented service |

---

## 4. M0 — Skeleton and Connectivity

### Goal

Prove the server runs and the REST shell works. No gameplay yet.

### Deliverables

- Rust workspace with:
  - `crates/core`
  - `crates/protocol`
  - `crates/server`
  - `crates/test-client`
- Workspace-level formatting and lint configuration.
- Server configuration via environment variables or CLI:
  - bind address;
  - log directory;
  - default RNG seed;
  - start timeout;
  - stall grace.
- `GET /healthz`.
- `POST /v1/games` with in-memory registry.
- `GET /v1/games/{game_id}` returning the `waiting` public view.
- UUID game IDs.
- Structured `tracing` logs.
- `.gitignore`, `README.md`, and a simple check script or documented commands.
- `logs/` ignored by git.

### Acceptance

- Server starts and `GET /healthz` returns `200`.
- `POST /v1/games` returns a UUID and config.
- `GET /v1/games/{id}` returns the public view with phase `waiting`.
- An invalid player count returns `400`.
- An unknown game returns `404`.
- `fmt`, `clippy`, and tests pass.
- No gameplay code is implemented ahead of M1.

### Demo

```sh
cargo run -p dutch-blitz-server
curl -s http://127.0.0.1:8080/healthz
curl -s -X POST http://127.0.0.1:8080/v1/games \
  -H 'content-type: application/json' \
  -d '{"player_count":4,"seed":12345}'
```

Then `GET` the returned game ID.

### Stop

Stop for user review. Do not start M1.

---

## 5. M1 — Lobby, Deterministic Setup, Start Barrier, Test Client

### Goal

Players can join, the game becomes ready, every player calls start, all responses release together, and each player sees the correct initial public state.

### Deliverables

- `POST /v1/games/{game_id}/players`:
  - player ID;
  - opaque bearer token;
  - seat assignment by join order;
  - deck design assignment by seat;
  - phase transition to `ready` when full.
- Rejection of joins after the game is full or the first barrier begins.
- Deterministic seeded shuffle and deal for 2, 3, and 4 players.
- 5 Post Piles for 2 players; 3 Post Piles for 3–4 players.
- Blitz Pile: 10 total, 9 hidden plus a face-up top.
- Hand counts: 25 for 2 players, 27 for 3–4 players.
- Redeal loop: sum Post Piles 0–2 plus Blitz top; if >30, reshuffle and redeal.
- Public `GameView` with hidden cards omitted.
- `POST /v1/games/{game_id}/start` blocking barrier:
  - all players must call;
  - all waiting responses release with the same state version;
  - timeout returns `408`;
  - duplicate calls are idempotent.
- `GET /v1/games/{game_id}/me` returning the public view plus `you`.
- Print-only test client:
  - can create or join a game;
  - calls start;
  - polls and prints the current public state for its player;
  - does not submit gameplay actions.
- `round_start` JSONL record with full hidden-state snapshot.
- Never log or expose hidden cards in the public view.

### Acceptance

- 2-player games have 5 Post Piles; 3- and 4-player games have 3.
- Same seed produces identical initial states; different seeds produce different states.
- Redeal triggers when Post 0–2 plus Blitz top exceeds 30, and terminates.
- Top Blitz card is public; other Blitz cards are hidden.
- Start calls block until the last player calls; all responses have the same `state_version`.
- A timed-out start does not corrupt the game; a later start can still succeed.
- The test client prints the same public state for all players.
- Public state contains no hand, hidden Blitz, or hidden Wood cards.
- Tests cover exact deals, 2p variant, redeal, barrier, and four clients.
- `fmt`, `clippy`, and tests pass.

### Demo

```sh
cargo run -p dutch-blitz-server
cargo run -p dutch-blitz-test-client -- --server http://127.0.0.1:8080 --create --name Alice --players 4
# Start three more clients against the returned game ID.
```

Show that all clients release together with the same state version and that the log has a full `round_start` snapshot.

### Stop

Stop for user review. Do not start M2.

---

## 6. M2 — Dutch Piles, Concurrency, Monitor

### Goal

Implement the central race: players play cards onto shared Dutch Piles while other players do the same, with linearizable outcomes and a live activity feed.

### Deliverables

- Action endpoint `POST /v1/games/{game_id}/actions`.
- `play_to_dutch` from:
  - the player's Post Pile top;
  - the player's Blitz top;
  - the player's Wood top.
- Full Dutch Pile validation:
  - empty pile accepts only a 1;
  - same color;
  - exactly one higher;
  - complete at 10 and locked;
  - a second 1 cannot start a new pile of that color.
- Post refill when the source Post Pile becomes empty:
  - move the Blitz top face up into that Post Pile;
  - if cards remain underneath, do not refill;
  - if the Blitz count reaches 0, set phase to `round_over` as a guard and reject further actions with `409 round_over`.
- Blitz and Wood top reveal after a card leaves.
- State version increments only on applied mutations.
- One in-flight action per player.
- `action_id` idempotency cache.
- Silent rule-invalid no-op:
  - `200 OK`;
  - current view;
  - unchanged `state_version`;
  - no reason;
  - no training-log record;
  - no monitor event.
- Activity ring buffer.
- `GET /v1/games/{game_id}/activity`.
- `GET /v1/games/{game_id}/events` SSE:
  - snapshot on connect;
  - activity events;
  - heartbeat;
  - `Last-Event-ID` replay.
- `GET /monitor/{game_id}` HTML activity page.
- Training log `action` records with public `observation_before` and `observation_after`.
- Activity events for applied plays.
- Tests for Dutch rules and races.

### Acceptance

- Legal plays from Post, Blitz, and Wood top work.
- Illegal color, number, skip, out-of-order, duplicate 1, and completed-pile plays are silent no-ops.
- Two players racing for the same next Dutch card: exactly one applies; the loser receives an unchanged view and can refresh.
- `state_version` is monotonic.
- A second action from the same player waits for the first to finish; different players proceed concurrently.
- Duplicate `action_id` returns the cached response without re-applying.
- Activity JSON and SSE show applied actions only.
- Monitor page updates live and reconnects with `Last-Event-ID`.
- Action logs contain public state only.
- No hidden cards leak.
- `fmt`, `clippy`, and tests pass.

### Demo

```sh
cargo run -p dutch-blitz-server
# Start four clients, then open:
open http://127.0.0.1:8080/monitor/<game-id>
# Submit a scripted play_to_dutch sequence with curl, including a race.
```

Show activity updates and the corresponding action log.

### Stop

Stop for user review. Do not start M3.

---

## 7. M3 — Post Piles, Blitz Refill, Round End

### Goal

Implement personal Post Pile rearrangement, the refill chain, and clean round termination for all action types.

### Deliverables

- `move_to_post` from:
  - the player's Post Pile top;
  - the player's Blitz top;
  - the player's Wood top.
- Validation:
  - target is the acting player's own Post Pile;
  - target is non-empty;
  - target is not the source pile;
  - exactly one lower;
  - alternating gender;
  - one card only;
  - sequences cannot be moved as a unit.
- Refill only when the source Post Pile becomes empty.
- Multi-card Post play exposes the next card without refill.
- Blitz top reveal after a direct Blitz move.
- Wood top reveal after a Wood move.
- Round end when Blitz count reaches 0 after a full action effect, including refill.
- `409 round_over` for actions after round end.
- Activity events and training logs for Post moves, refills, and round end.
- Temporary round-end state may be used until M5 adds scoring and the next-round barrier.

### Acceptance

- All legal and illegal Post move cases pass.
- One-card Post refill vs multi-card no-refill distinction is correct.
- A refill chain can empty Blitz and end the round.
- `move_to_post` only uses the acting player's own Post Piles.
- No sequence moves are accepted.
- No further state mutation occurs after round end.
- Card-conservation and Post-non-empty invariants hold during active play.
- Activity and logs show refills publicly.
- `fmt`, `clippy`, and tests pass.

### Demo

Run a scenario fixture that:
1. plays a Post card to a Dutch Pile;
2. refills from Blitz;
3. plays the refilled card;
4. empties Blitz and ends the round.

Show the monitor activity and JSONL records.

### Stop

Stop for user review. Do not start M4.

---

## 8. M4 — Wood Pile, Recycling, Stall Rotation

### Goal

Complete the hidden-information draw pile and the server-forced stall escape hatch.

### Deliverables

- `deal_wood`:
  - legal whenever the hand is non-empty;
  - deal 3, or the final 1–2;
  - last card dealt is on top;
  - allowed even if a play exists.
- `recycle_hand`:
  - legal only when hand is empty and Wood is non-empty;
  - Wood becomes the new hand;
  - no shuffle;
  - visible Wood top becomes the next card dealt.
- Wood top may be played to a Dutch or Post Pile.
- Public view exposes only Wood count and top.
- Stall detection:
  - no player has a legal `play_to_dutch` or `move_to_post`;
  - deal and recycle are ignored for detection.
- Stall grace timer.
- On stall:
  - move the top card to the bottom of every non-empty Wood Pile once;
  - increment `state_version`;
  - emit `stall_rotated`;
  - broadcast the new public state;
  - reset the timer and repeat if still stalled.
- Stall termination:
  - full rotation cycle with no play ends the round as a stall;
  - if no Wood pile can rotate, end after the grace period;
  - `blitzer = null`;
  - normal scoring deferred to M5;
  - emit `round_stalled`.
- Activity and training-log records for stall rotations and stall end.

### Acceptance

- Deal 3, deal 1–2, and last-card-on-top behavior are correct.
- Deal is allowed with hand cards even if a play exists.
- Recycle preserves top-to-bottom order and does not shuffle.
- Recycle is rejected when the hand is not empty or Wood is empty.
- No hidden Wood, Blitz, or hand cards appear in public views or action logs.
- Stall detection ignores deal/recycle and rotates each non-empty Wood once.
- New public top is broadcast.
- Repeated stalls rotate again.
- Full-cycle termination works.
- Tests cover deal/recycle cycles, hidden information, and stall.
- `fmt`, `clippy`, and tests pass.

### Demo

Run a fixture that:
1. deals to Wood;
2. plays the Wood top;
3. recycles the hand;
4. enters a stall;
5. forces a rotation;
6. reaches stall termination.

Show monitor activity and JSONL records.

### Stop

Stop for user review. Do not start M5.

---

## 9. M5 — Scoring, Multi-Round, Game End

### Goal

Complete the game loop from round end through the target score.

### Deliverables

- Round scoring:
  - +1 per own card in any Dutch Pile, including incomplete;
  - −2 per card remaining in the Blitz Pile.
- Blitzer identification.
- `round_end` training-log record with scores, blitzer, full hidden-state snapshot, and public view.
- `round_over` phase and next-round start barrier.
- Next round:
  - reshuffle each player's same 40-card deck;
  - fresh deal and redeal check;
  - reset round scores;
  - preserve cumulative scores and deck designs;
  - increment round number.
- `finished` phase when any player reaches the target score.
- Winners:
  - qualified players with the highest cumulative score;
  - ties are a shared win.
- `game_end` training-log record with winners, final scores, full hidden-state snapshot, and public view.
- Stall round scoring with no blitzer.
- Rejection of actions after game end.

### Acceptance

- Scoring fixtures match hand-computed values, including incomplete Dutch Piles.
- Cumulative scores and round increments are correct.
- Game ends at ≥75 with the highest total; shared ties work.
- Next round cannot begin until all players call start.
- No actions after game end.
- A stalled round scores normally and can end the game.
- `round_end` and `game_end` snapshots contain full hidden state; public views do not.
- Tests cover scoring, multi-round, tie, and stall scoring.
- `fmt`, `clippy`, and tests pass.

### Demo

Run a scripted multi-round scenario that reaches the target score. Show:
- round scores;
- cumulative scores;
- next-round barrier;
- final winners;
- `round_end` and `game_end` log records.

### Stop

Stop for user review. Do not start M6.

---

## 10. M6 — Hardening, Replay, Documentation

### Goal

Make the server reliable, replayable, and usable by coding agents and future training work.

### Deliverables

- Action idempotency verified under retries, including `deal_wood` and `recycle_hand`.
- Start timeout and cancellation behavior verified.
- Graceful shutdown:
  - stop accepting requests;
  - drain the actor;
  - flush JSONL logs;
  - close SSE streams.
- Replay tool or test:
  - load `round_start.full_state`;
  - apply logged actions;
  - compare computed public views to logged after-views.
- OpenAPI spec and `/docs` if practical.
- README with:
  - run instructions;
  - configuration;
  - API walkthrough;
  - test client usage;
  - demo commands;
  - milestone status.
- Load/concurrency test:
  - 4 players;
  - many actions;
  - no deadlocks or lost updates.
- Property/fuzz tests for invariants.
- Monitor polish:
  - pagination;
  - heartbeat;
  - reconnect.
- Final documentation of error codes and silent-no-op behavior.
- `.gitignore` and log-retention notes.

### Acceptance

- Full workspace test suite, clippy, and fmt pass.
- Replay reproduces logged public state.
- Four-player load test completes without stalls or data races.
- Graceful shutdown flushes logs.
- Docs are sufficient for a coding agent to create a game, join players, start, act, and inspect logs with curl.
- No hidden information leaks in any public surface.
- `fmt`, `clippy`, and tests pass.

### Demo

```sh
cargo test --workspace
cargo run -p dutch-blitz-server
# Run the load test and replay test.
# Open the monitor page and API docs.
```

Show the replay result and a clean shutdown with flushed logs.

### Stop

Stop for final user review.

---

## 11. Milestone Dependency Notes

- M1 must not implement actions. It stops at the initial public state and barrier.
- M2 introduces `play_to_dutch` and the refill helper because a Post-source play must not leave an empty Post Pile. M3 reuses that helper for `move_to_post`.
- M2 includes a temporary round-end guard when Blitz reaches 0. Full scoring and the round-over flow are M5.
- M3 completes `move_to_post` and the round-end guard for all action types, but does not score.
- M4 depends on all action types existing so stall detection can inspect every accessible card.
- M5 replaces temporary round-end behavior with scoring, `round_over`, and the next-round barrier.
- M6 must not change rule behavior; it hardens, tests, and documents.

---

## 12. Review Checklist for the User

For each milestone, verify:

- The demo works exactly as reported.
- The expected rule behavior is correct, especially the resolved decisions in `DESIGN.md` section 2.
- No hidden cards appear in public JSON, SSE events, or action logs.
- State versions behave as described.
- Invalid actions are silent no-ops and do not mutate state.
- Tests cover the milestone's edge cases, not just the happy path.
- Deferred items are clearly listed and belong to a later milestone.

If a decision in `DESIGN.md` section 11 is wrong, correct it before the milestone that depends on it.

---

## 13. Milestone Report Template

When reporting a completed milestone, include:

```text
Milestone: Mx — <name>
Status: ready for review

Implemented:
- ...

Deferred:
- ...

Demo:
- <command>
- <observed result>

Checks:
- cargo fmt --check: pass/fail
- cargo clippy --workspace --all-targets -- -D warnings: pass/fail
- cargo test --workspace: pass/fail (N tests)

Hidden-information check:
- Public view: no hidden hand/Blitz/Wood data
- Activity/SSE: no hidden data
- Per-action logs: public observations only
- Full snapshots: training logs only

Known limitations:
- ...

Awaiting user verification before starting M(x+1).
```

