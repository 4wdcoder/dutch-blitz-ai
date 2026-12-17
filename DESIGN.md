# Dutch Blitz Server — Design

Status: design for implementation
Date: 2026-11-20
Sources of truth: `RULES.MD`, `SERVER_REQUIREMENTS.MD`, and the resolved decisions in this document.

This document defines the server-only Rust implementation. It is intentionally written so a coding agent can implement one milestone at a time without inventing rule behavior. The milestone sequence and review gates are in `MILESTONES.md`.

---

## 1. Summary

The service is a real-time, server-authoritative Dutch Blitz game for 2–4 players.

- REST/JSON API.
- One Tokio actor per game owns all mutable game state.
- All actions are linearized by the actor, so shared Dutch Pile races are safe.
- The start of every round is a blocking barrier: all players call `POST /start`; all responses release together.
- Public game views never contain hidden hand, Blitz, or Wood cards.
- A JSONL log (future/deferred, see §8) would record applied actions and full hidden state at round boundaries for future neural-network training; today only stdout tracing is emitted.
- An SSE activity stream and an embedded HTML monitor/replay viewer provide live observation and
  replay playback, including a graphical board built only from public data.
- A print-only test client joins, starts, and prints the current public state.

The initial build is server-only. It does not include an AI player agent or persistent live games.

---

## 2. Resolved Rule Decisions

These decisions resolve conflicts or ambiguities in `RULES.MD`. They are binding for the implementation.

| Area | Decision |
|---|---|
| Blitz Pile | 10 cards total: 9 face down plus a face-up, public top card. Only the top card is playable. The next card is revealed when the top leaves. |
| Blitz play | The Blitz top may be played directly to a Dutch Pile or to one of the owner's Post Piles. |
| Post Pile sequence | A card may be placed on a Post Pile only if it is exactly one lower than the target top and the gender alternates. |
| Gender | Blue and Red are boys. Yellow and Green are girls. |
| Players | 2–4 players. |
| 2-player setup | 2 players use 5 Post Piles each. 3–4 players use 3 Post Piles each. |
| Redeal | After dealing, sum Post Piles 0, 1, and 2 plus the face-up Blitz top. If the sum is greater than 30, reshuffle and redeal that player's deck. Repeat until the sum is ≤30. For 2-player games, Post Piles 3 and 4 are ignored by this check. |
| Post refill | Player decision by default (**Manual**): when a Post Pile becomes empty it stays empty until the owner fills it by moving the Blitz top onto it (the only legal move onto an empty Post). **Automatic** opt-out (`--post-refill automatic`): the server refills the pile from the Blitz top immediately when it empties. If a Post Pile still has cards underneath, playing its top card simply exposes the next card in either mode. |
| Post-to-Post moves | One card only. A descending/alternating sequence cannot be moved as a unit. |
| Post ownership | A player may only use their own Post Piles as a source or target. Post Piles are personal. |
| Wood dealing | A player may deal the next group of 3 cards, or the final 1–2 cards, whenever their hand is non-empty, even if a legal play exists. |
| Wood recycling | Recycling is legal only when the hand is empty and the Wood Pile is non-empty. The Wood Pile becomes the new hand with no shuffle. Its visible top becomes the next card dealt, then the card beneath it, and so on. |
| Scoring | +1 for every card of that player in any Dutch Pile, including incomplete piles. −2 for every card remaining in that player's Blitz Pile. |
| Game end | After a round, if any player has a cumulative score of at least the target score (default 75), the highest cumulative score wins. Ties are a shared win. |
| Start flow | When the game is full, phase becomes `ready`. Every player calls `POST /start`; all calls block until the last player calls, then all responses release together. The same barrier is used before every round. |
| Invalid moves | A rule-invalid action during active play is a silent no-op: `200 OK` with the current public view and an unchanged `state_version`. No reason is returned, no training-log record is written, and no monitor event is emitted. This lets a client that lost a race refresh its copy. |
| Per-player concurrency | At most one in-flight action per player. Different players act concurrently. |
| `Dutch!` | Not implemented. There is no pause/resume. Invalid moves are silent no-ops. |
| Stall handling | If no player has a legal Dutch or Post play, the server forcibly rotates the top card to the bottom of every non-empty Wood Pile once, broadcasts the new public state, and repeats on the next stall check. There is no player-facing `rotate_wood` action. |
| Monitoring | SSE activity stream plus an embedded graphical monitor/replay viewer built only from public data. |
| Training logs | Future/deferred per §8: public before/after views for every applied action, plus full hidden-state snapshots at round start and round end. Today only stdout tracing is emitted. |
| Persistence/auth | Games are in memory. Each player gets a bearer token. Monitor endpoints are read-only and public. Games are lost on restart. |
| Deck designs | Assigned by seat: seat 0 Pump, seat 1 Carriage, seat 2 Pail, seat 3 Plow. |

### 2.1 Deviations from `RULES.MD` that are intentional

1. `RULES.MD` says the Blitz Pile is 10 cards face down, but also says the top card may be played directly. The server uses 9 hidden cards plus 1 public top card, matching the official game.
2. `RULES.MD` specifies 3 Post Piles for every player count. The server uses the official 2-player variant of 5 Post Piles.
3. `RULES.MD` says "whenever you play the exposed card from a Post Pile, immediately replace it." The server instead defaults to **Manual** refill (ticket 40): an emptied Post Pile stays empty until the owner fills it from the Blitz top, making refill timing a player decision. `--post-refill automatic` restores the immediate server refill (only when the source Post Pile becomes empty, preserving valid Post sequences) for legacy comparisons.
4. The scoring bullet containing `-1` is a sign typo. The server uses `+1` per Dutch Pile card.
5. "Completed Dutch Pile" is not required for scoring. Every card in every Dutch Pile scores, including an incomplete pile.
6. The `Dutch!` pause/resume rule is not modeled. The server validates every move, so an illegal move never commits.

---

## 3. Scope and Non-Goals

### In scope

- Rust REST server for 2–4 players.
- Deterministic, seeded setup and fixture-based tests.
- Full round and multi-round gameplay.
- Concurrent actions with linearizable ordering.
- Blocking start barrier before every round.
- Public monitor activity API, SSE stream, and HTML page.
- Replay support for the collector source (`data/raw/<run>/<seed>-<index>.jsonl[.zst]`); server-side JSONL training logs are future work (see §8).
- Print-only test client.

### Out of scope for the initial build

- Player agent or AI decision-making.
- True webhook callbacks to external monitor URLs.
- Persistence of live game state across server restarts.
- Accounts, OAuth, or IAM.
- 5–8 player expansion.
- `Dutch!` pause/resume.
- Cross-region or distributed deployment.

---

## 4. Architecture

### 4.1 Workspace layout

```text
dutch-blitz/
  Cargo.toml                  # Rust workspace
  crates/
    core/                     # pure rules engine; no async, no network
    protocol/                 # wire DTOs shared by server and test client
    server/                   # Axum HTTP server, game actor, SSE, logging
    test-client/              # print-only CLI client
  fixtures/
    states/                   # exact game-state JSON fixtures
    scenarios/                # fixture + action sequence + expected result
  docs/
    api.md                    # optional generated/curated API reference
    rules-decisions.md        # optional copy of section 2
  logs/                       # runtime output; gitignored
```

`core` contains the rules and is deterministic. It must not depend on Axum, Tokio, or any I/O. `server` maps HTTP requests to `core` actions and owns runtime concerns. `protocol` contains request/response types and public DTOs.

### 4.2 One actor per game

Each game has exactly one Tokio task that owns the mutable `GameState`.

```text
Client A ─┐
Client B ─┼── HTTP ──> Axum handlers ──> GameRegistry ──> mpsc ──> GameActor
Client C ─┘                                     │                    │
                                                │                    ├── owns GameState
                                                │                    ├── applies actions
                                                │                    ├── emits GameView
                                                │                    └── emits ActivityEvent
                                                │
Monitor ─── SSE ──> broadcast<ActivityEvent> <───┘
Logger  <── mpsc ──────────────────────────────────┘
```

Command sketch:

```rust
enum GameCommand {
    Join { name: String, reply: oneshot::Sender<JoinResult> },
    Start { player_id: PlayerId, reply: oneshot::Sender<StartResult> },
    Action {
        player_id: PlayerId,
        request: ActionRequest,
        reply: oneshot::Sender<ActionOutcome>,
    },
    Snapshot { reply: oneshot::Sender<Arc<GameView>> },
    Shutdown,
}
```

Properties:

- No shared mutable game state.
- No `Mutex<GameState>` in request handlers.
- Commands are processed in arrival order, giving linearizable action ordering.
- When two players race for the same Dutch Pile card, the first legal command wins. The loser receives a silent no-op with the current view.
- A single writer produces state versions, activity events, and log records.

The actor publishes:

- `watch<Arc<GameView>>` for the latest public view;
- `broadcast<ActivityEvent>` for SSE subscribers;
- an `mpsc` channel to the JSONL logger task.

### 4.3 Per-player action serialization

The registry holds a per-`(game_id, player_id)` async mutex or semaphore. An action request acquires it before sending the command and releases it after the response. This enforces "one card at a time" and prevents a player from pipelining conflicting actions. Different players are not blocked by each other.

### 4.4 Start barrier

The actor owns a set of players that have called start for the current barrier, plus a `watch::Sender<StartSignal>`:

```rust
enum StartSignal {
    Pending,
    Started { view: Arc<GameView>, started_at: OffsetDateTime },
    Failed { reason: String },
}
```

Flow:

1. `POST /start` registers the player for the current barrier. Duplicate calls are idempotent.
2. The handler waits on the watch channel with a server-configured timeout.
3. When every joined player has registered, the actor transitions to `in_progress`, deals or redeals if needed, increments `state_version`, publishes one `Arc<GameView>` and `started_at`, and sends `Started`.
4. All waiting handlers wake from the same watch value and return the same state version. Responses are as concurrent as Tokio scheduling allows.
5. If a request times out, it returns `408`. The player remains registered and can fetch state later with `GET /me`. Other players are not required to wait indefinitely on a dropped connection.

The same path starts each new round from `round_over`.

### 4.5 State versions

`state_version` is a monotonically increasing `u64` included in every public view, action response, activity event, and log record.

It increments on every committed mutation that changes public state:

- player joins;
- barrier start and deal;
- applied actions, including Post fills/refills and reveals;
- server-forced stall rotations;
- round transitions and scoring;
- game finish.

It does not change for a silent rule-invalid no-op. Clients detect "my action was not applied" by comparing `state_version` before and after.

### 4.6 Action idempotency

Every action request includes a client-generated `action_id` (UUID string).

The actor keeps a bounded per-player cache of recent action IDs. Each cache entry stores the response that was returned for that action, including the public view at that time. A retry with the same `action_id` returns the cached response without re-applying the action. This is especially important for `deal_wood` and `recycle_hand`, which have no card ID that would otherwise make a retry naturally safe.

- A duplicate ID with the same payload returns the cached response.
- A duplicate ID with a different payload is a protocol error: `409 action_id_conflict`.
- The cache is bounded (default 256 entries per player, configurable).
- To retry an action after a no-op, the client must use a new `action_id`.

The cache stores only public data.

### 4.7 Error policy

There are three categories:

1. **Rule-invalid action during active play**
   - `200 OK`
   - Body: `{ "state_version": <unchanged>, "view": <current public view> }`
   - No reason, no `accepted` field, no training-log record, no monitor event.
   - The client can see that `state_version` did not change.

2. **Protocol/auth/phase errors**
   - Standard HTTP status with a stable `code` and message.
   - Examples: malformed JSON, bad token, unknown game, game full, not a player, round over, game finished.
   - These are not gameplay moves and may be logged as server diagnostics, not training records.

3. **Internal failures**
   - `500` with a generic message.
   - Details go to server logs only.

Errors must never reveal hidden card identities or hidden pile order.

---

## 5. Domain Model

### 5.1 Cards

```rust
enum Color { Blue, Red, Yellow, Green }
enum Gender { Boy, Girl } // Blue/Red = Boy; Yellow/Green = Girl
enum DeckDesign { Pump, Carriage, Pail, Plow }

struct Card {
    id: CardId,          // "{owner}:{color}:{number}", e.g. "p1:blue:5"
    owner: PlayerId,
    color: Color,
    number: u8,          // 1..=10
}
```

Each player owns one 40-card deck: four colors × numbers 1–10. Deck designs are assigned by seat order. For 2 players, only Pump and Carriage are used.

### 5.2 Pile ordering convention

All piles are `Vec<Card>` with **the last element = top / visible / playable card**:

- Post Pile: bottom-to-top; the last card is the lowest visible card and the only card playable from that pile.
- Blitz Pile: bottom-to-top; the last card is the face-up top card.
- Wood Pile: bottom-to-top; the last card is the visible top card.
- Hand: bottom-to-top; the last card is the next card dealt.
- Dutch Pile: bottom-to-top; the last card is the highest number.

This convention is used everywhere: fixtures, logs, tests, and API examples.

### 5.3 Phases

```text
waiting -> ready -> in_progress -> round_over -> in_progress -> ... -> finished
```

- `waiting`: fewer than the configured number of players have joined.
- `ready`: the game is full and waiting for every player to call `POST /start`.
- `in_progress`: a round is active.
- `round_over`: the round is scored; waiting for the next start barrier.
- `finished`: the game is over; no further actions or starts.

A stalled round ends in `round_over` or `finished`, the same as a normal round, with `blitzer = null`.

### 5.4 Setup algorithm

For each player, per round:

1. Build the canonical 40-card deck for that player.
2. Shuffle with a deterministic RNG derived from the game seed, round number, and seat.
3. Deal `P` Post Piles face up, one card each:
   - `P = 5` for 2 players;
   - `P = 3` for 3–4 players.
4. Deal the next 10 cards as the Blitz Pile. The last of these 10 is the face-up top; the other 9 are hidden.
5. The remaining cards form the hand: 25 cards for 2 players, 27 cards for 3–4 players.
6. Redeal check: sum Post Piles 0, 1, and 2 plus the face-up Blitz top. If the sum is greater than 30, reshuffle the same player's deck and redeal. Repeat with the same deterministic RNG stream until the sum is ≤30.
7. Wood Pile starts empty.

Redeal is evaluated per player. A player's redeal does not change another player's deal.

The actor deals only when the start barrier releases, not when the game becomes full. This prevents an early information advantage.

### 5.5 Public information

During play, the public view contains:

- the shared Dutch Piles (any number per color), with all cards;
- every player's Post Piles, with all cards;
- every player's Blitz count and face-up top card;
- every player's Wood count and visible top card;
- every player's hand count;
- scores, phase, round, state version, names, seats, and deck designs;
- the blitzer and winners when relevant.

The following are hidden from everyone, including the owner:

- hand card identities and order;
- Blitz cards below the top;
- Wood cards below the top.

There is no private per-player information during play. A single `GameView` is sufficient. Authenticated player responses add `you: PlayerId` only for convenience.

The full hidden state exists only inside the server and in training-log snapshots. Public views must never include hidden cards, even at round end.

### 5.6 Actions

All actions are submitted to `POST /v1/games/{game_id}/actions` with an `action_id`.

#### `play_to_dutch`

```json
{
  "type": "play_to_dutch",
  "source": { "pile": "post", "index": 0 },
  "card_id": "p1:blue:5",
  "target_color": "blue"
}
```

Source forms:

```json
{ "pile": "post", "index": 0 }
{ "pile": "blitz" }
{ "pile": "wood" }
```

Legal when:

- phase is `in_progress` and the player belongs to the game;
- the source is the player's own Post Pile, Blitz top, or Wood top;
- `card_id` matches the accessible top card of that source;
- `target_color` matches the card color;
- if the card is a 1, it starts a new Dutch Pile of its color, even if that color already has piles;
- otherwise, at least one same-color Dutch Pile is not complete and has a top exactly one lower; the server extends the first such pile in creation order;
- a Dutch Pile complete at 10 never accepts another card.

Effect:

1. Remove the card from the source. If the card is a 1, append a new Dutch Pile of its color; otherwise append it to the first same-color pile whose top is one lower.
2. If the source was a Post Pile and is now empty, it stays empty in Manual mode (the owner may fill it later with a `move_to_post` from Blitz); in Automatic mode the server moves the top Blitz card face up into it. If the source still has cards, the next card is exposed.
3. If the source was the Blitz Pile, the next Blitz card becomes visible.
4. If the source was the Wood Pile, the next Wood card becomes visible.
5. If the player's Blitz count is now 0, the round ends immediately and that player is the blitzer.

#### `move_to_post`

```json
{
  "type": "move_to_post",
  "source": { "pile": "blitz" },
  "card_id": "p1:red:8",
  "target_post": 2
}
```

Source forms are the same as `play_to_dutch`. The target is an index into the acting player's own Post Piles.

Legal when:

- phase is `in_progress` and the player belongs to the game;
- `card_id` matches the accessible top card of the source;
- `target_post` is a valid index for this game's Post Pile count;
- the target Post Pile is non-empty during active play, unless the source is the Blitz Pile and the mode is Manual (a fill of an empty Post);
- the source is not the same Post Pile as the target;
- the card is exactly one lower than the target top (no sequence constraint for a fill onto an empty Post);
- the card's gender is opposite the target top's gender (fills have no target top).

Effect:

1. Remove the card from the source and append it to the target Post Pile.
2. If the source was a Post Pile and is now empty, it stays empty in Manual mode; in Automatic mode the server refills it from the Blitz top face up. If the source still has cards, no refill.
3. If the source was the Blitz Pile, reveal the next Blitz card.
4. If the source was the Wood Pile, reveal the next Wood card.
5. If the player's Blitz count is now 0, the round ends immediately and that player is the blitzer.

A player may not move an entire descending sequence. Only one card.

#### `deal_wood`

```json
{ "type": "deal_wood" }
```

Legal whenever phase is `in_progress` and the player's hand is non-empty.

Effect:

- Deal `min(3, hand.len())` cards from the top of the hand, one at a time, onto the Wood Pile.
- The last card dealt becomes the visible top.
- If only 1–2 cards remain, deal them as the final partial group.
- This is allowed even if a legal play exists.

#### `recycle_hand`

```json
{ "type": "recycle_hand" }
```

Legal when phase is `in_progress`, the hand is empty, and the Wood Pile is non-empty.

Effect:

- The entire Wood Pile becomes the new hand.
- The Wood Pile becomes empty.
- No shuffle.
- The visible Wood top becomes the next card dealt, then the card beneath it, and so on.

There is no player-facing `rotate_wood` action.

### 5.7 Round end

A round ends immediately when any player's Blitz Pile count reaches 0 after the full effect of an action, including a Post fill (Manual) or refill (Automatic). The player who caused it is the blitzer.

- All later action requests return `409 round_over` with the current view.
- No further state mutation occurs after round end.
- The round is scored.

Scoring:

```text
round_score(player) =
    count of that player's cards in all Dutch Piles
  - 2 * cards remaining in that player's Blitz Pile
```

All Dutch Pile cards count, including incomplete piles. Cards in Post, Wood, and hand do not score.

Cumulative scores carry across rounds. After scoring:

- If any player has a cumulative score ≥ the target score (default 75), phase becomes `finished`. The winners are the qualified players with the highest cumulative score. Ties are a shared win.
- Otherwise phase becomes `round_over` and waits for the next start barrier.

Starting the next round reshuffles each player's same 40-card deck, deals a fresh setup, resets round scores, preserves cumulative scores and deck designs, and increments the round number. The start barrier is used again.

### 5.8 Stall handling

Stall detection is progress-based, not legality-based. *Progress* means an accepted round-advancing action — a `play_to_dutch` or `move_to_post` (classified authoritatively by `GameAction::is_round_advancing`) — or a round start. `deal_wood` and `recycle_hand` are not progress: they only rearrange the acting player's own hand and Wood cards, so they neither reset stall tracking nor invalidate a scheduled check. (Legality-based detection deadlocked in practice: a bot that never takes an available legal Post move kept the round looking un-stalled forever while dealing and recycling in a loop.)

After each applied action and each round start, one stall check is scheduled for the current progress epoch, to fire after the grace period (`stall_grace_ms`; see Section 10 for the default and sizing guidance). At most one check is pending per game: progress replaces it, and non-progress actions reuse it unchanged.

1. If a round-advancing action lands before the timer fires, it moves the progress epoch; the pending check is replaced, and any already-queued fire for the old epoch finds a stale epoch and does nothing.
2. `deal_wood` / `recycle_hand` before the fire changes nothing about the schedule — the check still fires on time.
3. When the timer fires, every Wood Pile longer than one card rotates top-to-bottom once. If at least one pile rotated, `state_version` increments and a `stall_rotated` activity event carrying the new public tops is emitted and broadcast. Rotations are server-initiated and produce no player action record.
4. The check reschedules itself for the next grace period while the round is still in progress and the cycle below is incomplete, so repeated stalls rotate again. There is no player-facing rotate action.

Termination. Track `stall_rotation_count` (timer fires since the last progress) and `stall_cycle_length`:

- `stall_cycle_length` is latched per progress epoch: at the progress moment it is the maximum Wood Pile length, or 1 if every pile is empty. During the epoch, dealing/recycling can only grow it (`max(existing, momentary)`); it never shrinks until the next progress moment, so a recycle-to-empty between rotations cannot collapse the cycle, while a deal that enlarges a pile extends the remaining cycle.
- Every fire ticks `stall_rotation_count`, including a fire that rotated nothing because all Wood piles were momentarily empty (for example, just recycled into hands).
- The round ends as a stall — `blitzer = null`, normal scoring, `round_stalled` event — when the tick count reaches `stall_cycle_length` (a full cycle of grace periods with no progress), or earlier when a fire rotates nothing, no Wood Pile can rotate, and no undealt hand card could be dealt into a rotatable pile (terminally empty: further waiting cannot change anything).
- A stall-ended round is scored normally through the same finish-or-round-over path as a blitzed round: crossing the target score finishes the game with winners (`game_ended`); otherwise the round is over (`round_stalled`) and waits for the next start barrier.
- No `stall_rotated` event is emitted when no Wood Pile actually rotates.

This deliberately ends a round after a full latched cycle even if hands still hold cards that could be dealt: deal/recycle churn alone cannot hold a round open indefinitely, and the cycle length bounds how long a genuinely stuck round can linger.


---

## 6. REST API

Base path: `/v1`. JSON in, JSON out.

Player endpoints require:

```http
Authorization: Bearer <player_token>
```

### 6.1 Endpoints

| Method | Path | Auth | Purpose |
|---|---|---|---|
| `GET` | `/healthz` | none | Health check |
| `POST` | `/v1/join` | none | Join the server-configured lobby |
| `POST` | `/v1/games` | none | Create a game |
| `GET` | `/v1/games/{game_id}` | none | Public game view |
| `POST` | `/v1/games/{game_id}/players` | none | Join a game |
| `GET` | `/v1/games/{game_id}/me` | bearer | Player's view plus `you` |
| `POST` | `/v1/games/{game_id}/start` | bearer | Blocking start barrier |
| `POST` | `/v1/games/{game_id}/actions` | bearer | Submit one action |
| `GET` | `/v1/games` | none | List active (non-finished) games (monitor index) |
| `GET` | `/v1/games/{game_id}/activity` | none | Activity JSON, `after`/`limit` |
| `GET` | `/v1/games/{game_id}/events` | none | Live SSE activity stream |
| `GET` | `/v1/replays` | none | List replay runs |
| `GET` | `/v1/replays/{run}` | none | List games in a replay run |
| `GET` | `/v1/replays/{run}/{index}/events` | none | Replay SSE activity stream |
| `GET` | `/monitor` | none | Monitor index page |
| `GET` | `/monitor/` | none | Monitor index page |
| `GET` | `/monitor/{game_id}` | none | Live HTML monitor page (graphical) |
| `GET` | `/replay` | none | Replay run browser page |
| `GET` | `/replay/{run}` | none | Replay game browser page |
| `GET` | `/replay/{run}/{index}` | none | Replay HTML viewer page (graphical) |
| `GET` | `/static/{asset}` | none | Embedded CSS/JS |

`GET /v1/games/{game_id}/me` returns:

```json
{ "you": "player-uuid", "view": { } }
```

### 6.2 Create game

```http
POST /v1/games
Content-Type: application/json

{
  "player_count": 4,
  "seed": 12345,
  "target_score": 75
}
```

- `player_count` must be 2, 3, or 4.
- `seed` is optional. If omitted, the server generates one and records it.
- `target_score` is optional and defaults to 75.

Response `201`:

```json
{
  "game_id": "uuid",
  "status": "waiting",
  "config": {
    "player_count": 4,
    "target_score": 75,
    "post_piles": 3,
    "redeal_threshold": 30
  }
}
```

### 6.3 Join game

```http
POST /v1/games/{game_id}/players

{ "name": "Alice" }
```

Response `201`:

```json
{
  "player_id": "uuid",
  "player_token": "opaque-token",
  "seat": 0,
  "deck_design": "pump"
}
```

- Seat order is join order, 0-based.
- Names are display-only and need not be unique.
- When the configured number of players has joined, phase becomes `ready`.
- No new players may join after the game is full or after the first barrier begins.

### 6.4 Start barrier

```http
POST /v1/games/{game_id}/start
Authorization: Bearer <token>
```

Blocks until every joined player has called start for the current barrier. Response:

```json
{
  "you": "player-uuid",
  "started_at": "2026-11-20T12:34:56.789Z",
  "state_version": 1,
  "view": { }
}
```

Errors:

| Status | Code | Meaning |
|---|---|---|
| `403` | `not_a_player` | Token does not belong to this game |
| `408` | `start_timeout` | Barrier did not complete before the server timeout |
| `409` | `start_not_ready` | The game is not full |
| `409` | `already_started` | The game is already in progress |
| `409` | `game_finished` | The game is over |

The same endpoint starts each new round from `round_over`.

### 6.5 Submit action

```http
POST /v1/games/{game_id}/actions
Authorization: Bearer <token>

{
  "action_id": "client-generated-uuid",
  "action": {
    "type": "play_to_dutch",
    "source": { "pile": "blitz" },
    "card_id": "p1:blue:5",
    "target_color": "blue"
  }
}
```

Response for both applied and silently ignored rule-invalid actions:

```json
{
  "state_version": 42,
  "view": { }
}
```

If `state_version` did not change, the action was not applied. No reason is returned for rule-invalid actions.

Protocol errors:

```json
{
  "error": {
    "code": "not_a_player",
    "message": "Player token does not belong to this game"
  }
}
```

Stable codes:

- `game_not_found`
- `route_not_found`
- `method_not_allowed`
- `game_full`
- `not_accepting_players`
- `not_a_player`
- `invalid_request`
- `start_not_ready`
- `start_timeout`
- `already_started`
- `round_over`
- `game_finished`
- `action_id_conflict`
- `join_id_conflict`
- `internal`

Actions after round end or game end return `409` with `round_over` or `game_finished` plus the current view. `join_id_conflict` is a `409` returned when a `join_id` is reused with a different name.

### 6.6 Public game view

Every public card object has this shape:

```json
{ "id": "p1:blue:5", "owner": "p1", "color": "blue", "number": 5 }
```

Example view:

```json
{
  "game_id": "uuid",
  "phase": "in_progress",
  "round": 1,
  "target_score": 75,
  "state_version": 42,
  "started_at": "2026-11-20T12:34:56.789Z",
  "scores": [
    { "player_id": "p1", "name": "Alice", "score": 0, "round_score": 0 }
  ],
  "dutch_piles": {
    "blue": [
      {
        "cards": [
          { "id": "p1:blue:1", "owner": "p1", "color": "blue", "number": 1 },
          { "id": "p2:blue:2", "owner": "p2", "color": "blue", "number": 2 }
        ],
        "top": 2,
        "complete": false
      },
      {
        "cards": [
          { "id": "p3:blue:1", "owner": "p3", "color": "blue", "number": 1 }
        ],
        "top": 1,
        "complete": false
      }
    ],
    "red": [],
    "yellow": [],
    "green": []
  },
  "players": [
    {
      "player_id": "p1",
      "name": "Alice",
      "seat": 0,
      "deck_design": "pump",
      "post_piles": [
        [
          { "id": "p1:blue:10", "owner": "p1", "color": "blue", "number": 10 },
          { "id": "p1:green:9", "owner": "p1", "color": "green", "number": 9 }
        ],
        [{ "id": "p1:red:7", "owner": "p1", "color": "red", "number": 7 }],
        [{ "id": "p1:yellow:4", "owner": "p1", "color": "yellow", "number": 4 }]
      ],
      "blitz_count": 10,
      "blitz_top": { "id": "p1:blue:5", "owner": "p1", "color": "blue", "number": 5 },
      "wood_count": 6,
      "wood_top": { "id": "p1:green:3", "owner": "p1", "color": "green", "number": 3 },
      "hand_count": 21
    }
  ],
  "blitzer": null,
  "winners": []
}
```

- `blitz_top` and `wood_top` are `null` when those piles are empty.
- Every public card object includes its `id` so clients can submit it as `card_id`.
- No hidden card identities or orders appear anywhere in this view.
- Each color maps to an array of piles in creation order; a color with no piles is `[]`. A 1 always starts a new pile, so multiple piles of the same color may appear.
- Each pile's `top` is its highest number (a live pile always has at least a 1). `complete` is true only when the pile contains a 10.
- Before the start barrier releases, no cards are dealt. The view has empty pile lists and zero/missing counts until the first `round_started`.
- Seeds are not exposed in public views or public activity events. They appear only in training logs.

### 6.7 Activity JSON

```http
GET /v1/games/{game_id}/activity?after=12&limit=100
```

Returns public events in order. Each event has a monotonic `seq`, timestamp, type, state version, optional player, summary, and public details.

Event types:

- `game_created`
- `player_joined`
- `game_ready`
- `round_started`
- `action`
- `stall_rotated`
- `round_ended`
- `round_stalled`
- `game_ended`

Example:

```json
{
  "seq": 12,
  "ts": "2026-11-20T12:34:56.789Z",
  "game_id": "uuid",
  "round": 1,
  "type": "action",
  "state_version": 12,
  "player": { "id": "p1", "name": "Alice" },
  "summary": "Alice played Blue 5 to a Blue Dutch Pile",
  "details": {
    "action": "play_to_dutch",
    "source": "blitz",
    "card": { "id": "p1:blue:5", "owner": "p1", "color": "blue", "number": 5 },
    "dutch_top": 5
  }
}
```

Silently ignored rule-invalid actions do not appear here. Public activity events never contain seeds or hidden card data.

### 6.8 Server-configured lobby

The server may be started with a lobby player count (`--players` / `DBZ_PLAYERS`, default 4, range 2–4). In that mode clients do not create or address games directly; instead every client calls:

```http
POST /v1/join

{ "name": "Alice", "join_id": "optional-client-key" }
```

Response `201`:

```json
{
  "game_id": "uuid",
  "player_id": "uuid",
  "player_token": "opaque-token",
  "seat": 0,
  "deck_design": "pump"
}
```

- The first caller lazily creates the lobby using the server seed (or a generated one) and the default target score of 75; later callers join the same lobby until it is full.
- `join_id` is an optional client-generated idempotency key. Repeating it with the same name returns the original credentials without consuming a seat or changing `state_version`; reusing it with a different name returns `409 join_id_conflict`.
- One implicit lobby exists at a time. While it has room it accepts players; once full it returns `game_full`; once started or between rounds it returns `not_accepting_players`. When the game finishes, the next join creates a fresh lobby with a new game ID, and the finished game stays queryable by its old ID. A configured seed is reused by each new lobby.
- The implicit route never selects an explicitly created game. The explicit `POST /v1/games`, `POST /v1/games/{game_id}/players`, and `POST /v1/games/{game_id}/start` endpoints remain available for direct control and tests.

### 6.9 Bot policy hook

`crates/bot` ships a `Policy` trait:

```rust
pub trait Policy {
    fn choose(&mut self, obs: &Observation) -> Option<GameAction>;
}
```

`Observation` carries the acting player's id, the public view, and a
client-computed list of candidate actions. The runner calls `policy.choose`
once per step and falls back to the simple sequential policy when it returns
`None`, so a policy that cannot decide keeps the game moving. The Burn-backed
`bot-ml1` builds on the same hook: it scores the candidate actions with a
trained model and falls back to the configured heuristic policy (`mid` by
default) when the model cannot decide.

In addition to `SimplePolicy`, a `MidPolicy` is provided (`crates/bot/src/bin/bot-mid`):
it fills empty post piles from Blitz and offloads Blitz cards to post piles before
dealing; in Automatic refill mode it also prefers Dutch plays that empty a post
pile (triggering a Blitz refill). A `PointyPolicy` (`crates/bot/src/bin/bot-pointy`,
`--pointy-threshold`, default 9) layers on `mid`: outside the endgame it plays
exactly `mid`, but once its Blitz pile is down to the threshold and every
opponent still has more Blitz cards, it never sheds a Blitz card — it farms
Wood/Post Dutch plays (hunting through the Wood pile as needed) until the
hunt runs out and the `mid` fallback resumes. All policies share the same
runner and lobby/start flow.

The runner repeats the start barrier and play loop round after round: when a
round ends it re-registers for the next barrier and plays again, exiting 0 only
when the game finishes (or after `--rounds N` completed rounds).

---

## 7. Monitoring and Replay

### 7.1 SSE envelope (shared by live and replay)

```text
event: snapshot
data: {"view": PublicGameView}

event: activity
id: 42
data: {"event": ActivityEvent, "view": PublicGameView}

event: end
data: {"steps": 1145}

event: error
data: {"code": "...", "message": "..."}
```

- `snapshot` carries no `id`, so a dropped connection never skips history.
- `activity.id` is the activity `seq` in live mode and the 1-based frame number in replay mode.
- Both modes send a 15-second SSE keep-alive comment.
- Every `activity` carries `view`: the latest public view in live mode (including historical ring
  events) and the frame's resulting view in replay mode.
- The stream is read-only and public.

### 7.2 Live SSE stream

```http
GET /v1/games/{game_id}/events
Accept: text/event-stream
```

On connect:

1. Subscribe to the broadcast channel before reading the snapshot and ring.
2. Send a `snapshot` event with the current public view.
3. Send ring events after the client's last id, then live events, deduplicating by `seq`.
4. On a lagged broadcast, send a fresh snapshot and continue.
5. Support `Last-Event-ID` and `?after=N` (manual reconnect); `Last-Event-ID` takes precedence.
6. Send a heartbeat comment every 15 seconds.

### 7.3 Replay catalog and SSE stream

Replay roots are configured via `--replay-root` / `DBZ_REPLAY_ROOT` (default `data/raw`).
A missing root yields empty listings and `replay_not_found` for direct replays.

Routes:

- `GET /v1/replays` — run list JSON (from `manifest.json`).
- `GET /v1/replays/{run}` — game list JSON for one run (index, file, size, best-effort steps/winner).
- `GET /v1/replays/{run}/{index}/events` — replay SSE stream.
- `GET /replay` — run browser page.
- `GET /replay/{run}` — game browser page.
- `GET /replay/{run}/{index}` — replay viewer page (same graphical viewer as live).

Replay mapping (materialized in `spawn_blocking`, 128 MiB file cap; unknown record kinds skipped):

| Record | Emitted frame |
|---|---|
| transition with `accepted: true` | `action` |
| transition with `accepted: false` | `action_rejected`, with `details.candidates` |
| transition whose `observation_after.phase` is `round_over` | `round_ended` with `blitzer` |
| `game_end` record | `game_ended` with winner names |

- Accepted/rejected summaries and details come from the shared formatter in
  `crates/server/src/activity.rs`, so replay matches live wording.
- `state_version` is `observation_after.state_version` for accepted frames and
  `observation_before.state_version` for rejected frames.
- Timestamps are synthetic emission time; collector records have no per-action timestamps.
- Every frame stores the public view it leaves behind, used for rendering and for resume.

Pacing and resume:

- Server-paced at 300 ms per frame by default. Accepted `?speed`: `0.5`, `1`, `2`.
- Send `snapshot` for the first recorded view (or the view of frame `N` when resuming with
  `after=N`), then one `activity` per frame at the paced interval, then `end` (`{"steps": N}`)
  and close.
- A request for `after >= N` returns `204 No Content` so `EventSource` stops reconnecting.
- Resume uses `Last-Event-ID` (automatic reconnect) and `?after=N` (manual reconnect for
  play/pause/speed changes).

### 7.4 HTML monitor and replay pages

One embedded `viewer.html` serves both `/monitor/{game_id}` and `/replay/{run}/{index}`; it infers
its mode from `location.pathname`. `/monitor` and `/monitor/` list active games (monitor index);
`/replay` and `/replay/{run}` browse runs/games.

The page is a graphical board built only from public data:

- Header: the static title "Dutch Blitz Game Monitor" (game, round, phase, and scores are shown
  in the scorecard, player panels, and status line instead). The scorecard highlights each
  completed round's blitzer cell and, once the game is Finished, the overall winner's Total cell.
- Body: graphical board (shared Dutch piles, per-player panels with post piles, blitz count and
  top, wood count and top, hand count), plus a scrolling activity list (newest at bottom,
  auto-scroll in live mode).
- Status: connecting/connected/disconnected/replay complete.
- Replay controls: play/pause, speed 0.5×/1×/2×, restart (hidden in live mode).
- Render summaries with `textContent`; never inject HTML from event data.

All pages and assets are embedded with `include_str!`; no Node, frontend framework, CDN, inline
script, or inline style. CSP is enforced.

### 7.5 Public-only visibility

Only public observations are used. No hidden card identities are read, stored, or sent over any
surface (replay JSON, replay SSE, live SSE, or viewer HTML). Replay candidates drop recorded
`card_id` and any hand/private fields. Hidden Blitz card ids never appear in serialized views.

---

## 8. Training Logs

**Status: implemented, opt-in (issue #2).** The server emits structured `tracing` JSON to stdout
always; additionally, when started with `--log-dir <dir>` (`DBZ_LOG_DIR`), it records every hosted
game in collector format (see §7.3) under that directory — one replay-catalog-readable run per
server process — with hidden-state snapshots in a per-game sidecar file. With no `--log-dir`
(the default) nothing is written and no directory is created. Self-play `trajectories.jsonl`
playback is still not implemented.

**Two-layer data flow (ticket 17, implemented):** `data/raw/<run>/*.jsonl` / `*.jsonl.zst` (ticket 18) is the archival,
lossless layer and `data/dataset/<id>/*.jsonl` is derived from it through `build-dataset`;
the contract, retention rationale, non-goal, and regeneration workflow are canonical in
`docs/ml.md` §4.2. Raw records are v0 (explicit views) or v1 (ticket 19: per-game header
seat map, `[seat, color, number]` card tuples, omitted duplicate `observation_after`),
auto-detected per file by every reader and decoded back to identical records; the run
manifest records `format_version`. The always-running fixture guard (`crates/ml/tests/rebuild_fixture.rs`)
and the full-corpus guard (`crates/ml/tests/rebuild_smoke.rs`, where `data/` exists) rebuild
through the production `build_dataset` path and byte-compare, so encoder or record-format
drift fails in tests rather than at load time.

### 8.1 File layout (implemented, opt-in)

```text
<log-dir>/server-<pid>-<start-ms>/
  manifest.json                      (rewritten as each game finishes)
  <seed>-<index>.jsonl.zst           collector transition/game_end records (v0, zstd level 10)
  <seed>-<index>.snapshots.jsonl.zst game_created/player_joined + hidden snapshots
```

One JSON object per line, zstd-compressed like collector output. The logger runs on a separate thread fed by a bounded `mpsc` channel with try-send, so the game loop never blocks on disk I/O and logging fails open on IO errors. In-progress game files (`.tmp` suffixes) are removed when the logger exits at graceful shutdown, so no temp files are left behind; finished games are renamed into place and recorded in the manifest, so a replay root pointed at `<log-dir>` immediately lists and streams them. Runs rotate after 1000 finished games to stay within catalog caps. When `--log-dir` is set without `--replay-root`, the replay root defaults to the log directory so logged games are served back in the monitor immediately; setting both to different directories warns at startup (the explicit replay root wins).

### 8.2 Record types

Implemented split (issue #2): `game_created`/`player_joined`/`round_start`/`round_end` (with full
hidden-state snapshots) go to the `.snapshots.jsonl` sidecar, while `action` (as collector
`transition`) and `game_end` go to the replayable main file — preserving its no-hidden-ids
invariant. The record sketches below describe content, not the final file split.

**`game_created`** — config, master seed, timestamps.

**`player_joined`** — player ID, name, seat, deck design.

**`round_start`** — full hidden-state snapshot for replay:

```json
{
  "type": "round_start",
  "seq": 1,
  "ts": "2026-11-20T12:34:56.789Z",
  "round": 1,
  "seeds": {
    "master": 12345,
    "round": 67890,
    "players": ["..."]
  },
  "full_state": { },
  "public_view": { }
}
```

**`action`** — one record per applied action:

```json
{
  "type": "action",
  "seq": 2,
  "ts": "2026-11-20T12:34:56.789Z",
  "round": 1,
  "state_version": 5,
  "player_id": "p1",
  "action_id": "client-uuid",
  "requested": { "type": "play_to_dutch" },
  "response": { "state_version": 5 },
  "observation_before": { },
  "observation_after": { }
}
```

`observation_before` and `observation_after` contain only public information. They never contain hidden hands, hidden Blitz cards, or hidden Wood cards. Effects such as Post fills/refills and Blitz reveals appear in `observation_after` because they become public.

Silently ignored rule-invalid actions are not logged. The training log therefore has no negative examples by default.

**`stall_rotated`** — public before/after, which players' Wood Piles rotated, and the new public tops.

**`round_end`** — scores, blitzer, full hidden-state snapshot, public view.

**`game_end`** — winners, final scores, full hidden-state snapshot, public view.

### 8.3 Replay

Server-logged games (§8.1) are in the collector format (§7.3), so the existing replay catalog and monitor replay already serve them when the replay root points at the log directory; the round-start snapshot plus action log reconstruction described below remains future work for the sidecar snapshots. Self-play `trajectories.jsonl` playback is not implemented.

A replay tool/test can:

1. Load a `round_start.full_state`.
2. Apply each `action.requested` in order using `core`.
3. Assert that the computed public view matches the logged `observation_after`.

The full hidden state at round start plus the deterministic action sequence is sufficient to reconstruct the entire round, including hidden orders. Round-end snapshots provide an additional integrity check.

---

## 9. Test Strategy

### 9.1 Layers

1. **Core unit tests** — rules, validation, scoring, transitions.
2. **Fixture/scenario tests** — exact game states and action sequences.
3. **Server integration tests** — in-process Axum app via `tower::ServiceExt::oneshot`; no real network for most tests.
4. **Concurrency tests** — start barrier, racing actions, per-player serialization, idempotency.
5. **Property/fuzz tests** — random legal and illegal action sequences; invariants hold; no panics.
6. **End-to-end test client test** — spawn server on an ephemeral port, run 4 clients, assert shared initial state.
7. **Replay test** — round-start snapshot plus action log reproduces public state.

### 9.2 Determinism

- All shuffling uses `ChaCha20Rng` seeded from `GameConfig.seed`.
- Per-round and per-player seeds are derived deterministically.
- Never use `thread_rng` in game logic.
- Log master and derived seeds.
- Same seed plus same action sequence must produce the same state and logs.

### 9.3 Fixture format

Pile arrays are bottom-to-top; last = top/visible/playable.

```json
{
  "schema_version": 1,
  "game_id": "test-game",
  "seed": 123,
  "round": 1,
  "phase": "in_progress",
  "target_score": 75,
  "players": [
    {
      "id": "p1",
      "name": "Alice",
      "seat": 0,
      "deck_design": "pump",
      "score": 0,
      "round_score": 0,
      "post_piles": [
        ["p1:blue:10", "p1:green:9"],
        ["p1:red:7"],
        ["p1:yellow:4"]
      ],
      "blitz": ["p1:blue:5"],
      "wood": ["p1:green:3", "p1:red:2"],
      "hand": ["p1:yellow:6"]
    }
  ],
  "dutch_piles": {
    "blue": [["p1:blue:1"]],
    "red": [],
    "yellow": [],
    "green": []
  }
}
```

A `TestGameBuilder` in `core` provides a concise Rust API and validates card conservation. A JSON loader supports scenario files and cross-language replay.

### 9.4 Scenario format

```json
{
  "fixture": { },
  "actions": [
    {
      "player": "p1",
      "action": {
        "type": "play_to_dutch",
        "source": { "pile": "post", "index": 0 },
        "card_id": "p1:green:9",
        "target_color": "green"
      }
    }
  ],
  "expected": {
    "phase": "round_over",
    "blitzer": "p1",
    "scores": { "p1": 1 }
  }
}
```

### 9.5 Key test matrix

**Setup**

- 2 players use 5 Post Piles; 3 and 4 players use 3.
- Top Blitz card is face up; hand counts are 25/27.
- Redeal when Post 0–2 plus Blitz top >30; loop terminates.
- Same seed produces identical deals; different seeds produce different deals.

**Dutch Piles**

- Empty pile accepts only a 1.
- Next number of the same color is accepted.
- Wrong color, wrong number, skip, and out-of-order are rejected.
- Pile locks at 10; a second 1 of the same color starts a second pile.
- Play from Post, Blitz, and Wood top.
- Race: two players target the only accepting pile for the same next card; exactly one applies; the loser gets an unchanged view. Two 1s of the same color are not a race: both apply and create two piles.

**Post Piles**

- Exactly one lower is required.
- Alternating gender is required.
- Only the top card can be moved.
- One-card moves only; sequences cannot be moved.
- Manual mode (default): an emptied Post Pile stays empty until its owner fills it from the Blitz top; Automatic mode refills it immediately when it empties, and only then.
- Multi-card Post play exposes the next card without refill.
- A fill (or Automatic refill) chain can empty Blitz and end the round.
- Target Post Pile must be non-empty and must not be the source pile, except a Manual-mode Blitz fill onto an empty Post.
- Only the player's own Post Piles can be used.

**Wood**

- Deal 3; final partial group of 1–2; last card on top.
- Deal is allowed with hand cards even if a play exists.
- Only the top card can be played to a Dutch or Post pile.
- Recycle preserves the Wood's top-to-bottom order; no shuffle.
- Recycle only when hand is empty and Wood is non-empty.
- Public view exposes only the Wood top.

**Scoring**

- +1 per own card in all Dutch Piles, including incomplete.
- −2 per remaining Blitz card.
- Cumulative scoring across rounds.
- Game ends at ≥75; highest total wins; ties are shared.
- Stall round: no blitzer; scores are still computed.

**Round/game flow**

- Start barrier releases all players together.
- Barrier every round.
- No actions after round end.
- Next round reshuffles, preserves scores and deck designs.

**Stall**

- No Dutch/Post play triggers rotation of each non-empty Wood Pile once.
- New public top is broadcast.
- Repeated stalls rotate again.
- Full cycle with no play terminates as a stall.
- Stall round is scored with no blitzer.

**Logging/monitoring**

- Round-start full snapshot includes hidden state.
- Action records include only public before/after.
- SSE snapshot plus activity; `Last-Event-ID` replay.
- Monitor HTML is served and updates.

### 9.6 Invariants

- Every card ID is unique.
- Each player owns exactly 40 cards across Post, Blitz, Wood, hand, and Dutch Piles.
- Each player always has the configured number of Post Piles; in Manual mode a pile may be empty during active play until its owner fills it from Blitz (in Automatic mode piles are refilled the moment they empty, so none persist empty).
- Each Dutch Pile is ordered 1..10 and locks at 10; multiple piles of the same color may coexist.
- Blitz and Wood counts never go negative.
- Hidden cards never appear in public views, activity events, or action logs.
- `state_version` is monotonic and unchanged by silent no-ops.
- No state mutation occurs after round end or game end.

---

## 10. Operations and Configuration

Suggested environment variables:

| Variable | Default | Purpose |
|---|---|---|
| `DBZ_BIND` | `127.0.0.1:8080` | HTTP bind address |
| `DBZ_LOG_DIR` | `logs` | JSONL log root |
| `DBZ_START_TIMEOUT_MS` | `30000` | Start barrier timeout |
| `DBZ_STALL_GRACE_MS` | `30000` | Delay before forced Wood rotation |
| `DBZ_PLAYERS` | `4` | Player count for the server-configured lobby |
| `DBZ_REPLAY_ROOT` | `data/raw` | Root directory for replay runs (`--replay-root`) |
| `DBZ_ACTIVITY_BUFFER` | `1024` | In-memory activity ring size |
| `DBZ_ACTION_CACHE` | `256` | Per-player idempotency cache size |
| `DBZ_REDEAL_MAX_ATTEMPTS` | `1000` | Safety cap for the redeal loop |

`DBZ_STALL_GRACE_MS` must exceed the slowest expected move-plus-pacing latency of the deployment, or forced rotations will fire between intentional moves: at ~30 APM a paced bot moves every ~2 seconds, and a deliberating human can take tens of seconds, which is why the default is a human-safe 30s. Lower values (around 1000ms) are for headless collectors and bots that explicitly opt into fast stall recovery; raising the value only delays deadlock recovery, never correctness.

Server logs use structured `tracing`. Training logs are separate JSONL files. Graceful shutdown stops accepting requests, drains the actor, flushes logs, and closes SSE streams.

---

## 11. Assumptions to Confirm

These are the remaining interpretations used by this design. They should be confirmed before the relevant milestone, especially before M4.

1. **Silent invalid action shape:** `200 OK` with `{ state_version, view }`, unchanged state, no reason, no training-log record, no monitor event. This is the agreed reading of "silent no-op with current pile status."
2. **Stall termination:** Implemented as the progress-based rule in section 5.8 (ticket 11): detection keys on accepted Dutch/Post plays and round starts, the cycle length is latched per progress epoch, and a full cycle of grace periods without progress — or a terminally empty board — ends the round as a stall. The earlier legality-based proposal (end only when no legal action of any kind exists) was dropped after it deadlocked against deal/recycle churn.
3. **Round-end full snapshot:** Training logs include a full hidden-state snapshot at round end as well as round start.
4. **In-memory games + bearer tokens:** No persistence, no account system; monitor endpoints are public and read-only.
5. **Deck design assignment:** Fixed by seat order: Pump, Carriage, Pail, Plow.
6. **Public view at round end:** Hidden cards are never revealed publicly, even at round end. Only the training snapshot has them.
7. **Test client:** Print-only; it joins, starts, polls, and prints. It does not act.
8. **Deal Wood:** Allowed anytime with hand cards, even if a play exists.
9. **Post refill:** Manual by default (ticket 40) — the owner fills an empty Post Pile from Blitz when they choose; Automatic server refill on emptying is an opt-out (`--post-refill automatic`).
10. **Stall rotation:** Server-forced; no player-facing `rotate_wood` action.
11. **Names:** Display-only and not required to be unique.
12. **Redeal scope:** Per player, not a shared redeal of every player's deck.
13. **Action idempotency:** Duplicate `action_id` returns the cached response; a different payload with the same ID is `409 action_id_conflict`.
