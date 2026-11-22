# Dutch Blitz Server

Server-authoritative REST API for Dutch Blitz (2–4 players).

Current status: **Tickets 01–16 — round/game flow, in-memory activity, stdout tracing, and replay helpers.**
Deferred: SSE stream, HTML monitor page, JSONL file logging, heartbeat/reconnect, four-player load test, property/fuzz tests.

## Workspace layout

| Crate | Purpose |
|---|---|
| `crates/core` | Pure rules engine and validated configuration; no HTTP, Tokio, or I/O |
| `crates/protocol` | JSON request/response DTOs shared by server and clients |
| `crates/server` | Axum HTTP server, in-memory registry, runtime configuration, tracing |
| `crates/test-client` | Print-only CLI client that creates or joins a game, starts it, and polls public state |

## Run

```sh
cargo run -p dutch-blitz-server
```

The server binds to `127.0.0.1:8080` by default. It logs structured JSON to stdout. Shut it down
with `Ctrl+C` (graceful shutdown).

## Configuration

Every setting can be supplied as a CLI flag or environment variable. CLI flags win.

| Setting | CLI flag | Environment variable | Default |
|---|---|---|---|
| HTTP bind address | `--bind` | `DBZ_BIND` | `127.0.0.1:8080` |
| JSONL log directory | `--log-dir` | `DBZ_LOG_DIR` | `logs` |
| Default RNG seed | `--seed` | `DBZ_SEED` | generated per game |
| Start barrier timeout | `--start-timeout-ms` | `DBZ_START_TIMEOUT_MS` | `30000` |
| Stall grace period | `--stall-grace-ms` | `DBZ_STALL_GRACE_MS` | `1000` |

`DBZ_LOG_DIR` is created on startup and reserved for future JSONL training logs; no files are
written yet. Set `RUST_LOG` to change the structured log filter, e.g.
`RUST_LOG=dutch_blitz_server=debug`.

## API overview

Base path `/v1`. Player endpoints require `Authorization: Bearer <token>`.

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/healthz` | Liveness check |
| `POST` | `/v1/games` | Create a game |
| `GET` | `/v1/games/{game_id}` | Public game view |
| `POST` | `/v1/games/{game_id}/players` | Join a game |
| `GET` | `/v1/games/{game_id}/me` | Player's view plus `you` |
| `POST` | `/v1/games/{game_id}/start` | Blocking start barrier |
| `POST` | `/v1/games/{game_id}/actions` | Submit one action |
| `GET` | `/v1/games/{game_id}/activity` | Activity JSON (`after`/`limit`) |
| `GET` | `/v1/games/{game_id}/events` | SSE activity stream (not yet implemented) |
| `GET` | `/monitor/{game_id}` | HTML activity page (not yet implemented) |

## Create and join

```sh
# Create
curl -s -X POST http://127.0.0.1:8080/v1/games \
  -H 'content-type: application/json' \
  -d '{"player_count":4,"seed":12345}'
# Join (repeat per player)
curl -s -X POST http://127.0.0.1:8080/v1/games/<game_id>/players \
  -H 'content-type: application/json' \
  -d '{"name":"Alice"}'
```

`player_count` must be 2, 3, or 4. `seed` and `target_score` (default 75) are optional.

## Start

Every joined player calls `POST /v1/games/{game_id}/start` with their bearer token. All calls block
until the last player calls, then release together with a shared state version and timestamp. The
same barrier starts each new round.

## Actions

`POST /v1/games/{game_id}/actions` with `{ "action_id": "<uuid>", "action": { ... } }`.

Supported action types:
- `play_to_dutch`: `{ "type":"play_to_dutch", "source":{"pile":"blitz"} | {"pile":"post","index":0} | {"pile":"wood"}, "card_id":"...", "target_color":"blue" }`
- `move_to_post`: `{ "type":"move_to_post", "source":{...}, "card_id":"...", "target_post":0 }`
- `deal_wood`: `{ "type":"deal_wood" }`
- `recycle_hand`: `{ "type":"recycle_hand" }`

A rule-invalid action returns `200 OK` with an unchanged `state_version` (silent no-op). Reusing an
`action_id` with the same payload returns the cached response; a different payload returns
`409 action_id_conflict`.

## Monitoring

- `GET /v1/games/{game_id}/activity?after=0&limit=100` returns public activity events (in-memory ring).
- SSE stream (`/v1/games/{game_id}/events`), `Last-Event-ID` replay, heartbeat, and the
  HTML monitor page (`/monitor/{game_id}`) are not yet implemented.

## Training logs

Structured JSON is emitted to stdout via `tracing` (round_start, round_end, game_end, plus
http request logs). In-memory activity event kinds are: action, stall_rotated, round_stalled,
round_ended, game_ended. `DBZ_LOG_DIR` is created on startup and reserved for
future JSONL file logging; no files are written yet. Public observations contain only public data;
full hidden state appears only at round boundaries.

## Replay

A replay loads a `round_start` hidden snapshot and applies the logged actions in order, asserting
that the computed public view matches each logged `observation_after`. Mismatches fail with a
diagnostic. Replay never exposes hidden card data.

## Stable error codes

`game_not_found`, `route_not_found`, `method_not_allowed`, `game_full`, `not_accepting_players`,
`not_a_player`, `invalid_request`, `start_not_ready`, `start_timeout`, `already_started`,
`round_over`, `game_finished`, `action_id_conflict`, `internal`.

## Silent no-op behavior

A rule-invalid action during active play returns `200 OK` with `{ state_version, view }` and an
unchanged `state_version`. No reason, training-log record, or monitor event is emitted.

## Test client

```sh
cargo run -p dutch-blitz-test-client -- --server http://127.0.0.1:8080 --create --name Alice --players 4
```

The client never submits gameplay actions; it prints only public state.

## Checks

```sh
./scripts/check.sh
# equivalent:
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
