# Dutch Blitz Server

Server-authoritative REST API skeleton for Dutch Blitz.

Current status: **Tickets 01–04 — lobby, deterministic deal, start barrier, and print-only test client**.
Gameplay actions, monitoring, and later milestones remain deferred.

## Workspace layout

| Crate | Purpose |
|---|---|
| `crates/core` | Pure, validated game configuration; no HTTP, Tokio, or I/O |
| `crates/protocol` | JSON request/response DTOs shared by server and clients |
| `crates/server` | Axum HTTP server, in-memory registry, runtime configuration, tracing |
| `crates/test-client` | Print-only CLI client that creates or joins a game, starts it, and polls public state |

## Run

```sh
cargo run -p dutch-blitz-server
```

The server binds to `127.0.0.1:8080` by default. It logs structured JSON to stdout. Shut it down
with `Ctrl+C`.

## Configuration

Every setting can be supplied as a CLI flag or environment variable. CLI flags win.

| Setting | CLI flag | Environment variable | Default |
|---|---|---|---|
| HTTP bind address | `--bind` | `DBZ_BIND` | `127.0.0.1:8080` |
| JSONL log directory | `--log-dir` | `DBZ_LOG_DIR` | `logs` |
| Default RNG seed | `--seed` | `DBZ_SEED` | generated per game |
| Start barrier timeout | `--start-timeout-ms` | `DBZ_START_TIMEOUT_MS` | `30000` |
| Stall grace period | `--stall-grace-ms` | `DBZ_STALL_GRACE_MS` | `1000` |

`DBZ_LOG_DIR` is created on startup and reserved for future JSONL training logs. The directory is
gitignored.

Set `RUST_LOG` to change the structured log filter, for example:

```sh
RUST_LOG=dutch_blitz_server=debug cargo run -p dutch-blitz-server
```

## API

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/healthz` | Liveness check |
| `POST` | `/v1/games` | Create a game in memory |
| `GET` | `/v1/games/{game_id}` | Public waiting view |

### Create a game

```sh
curl -s -X POST http://127.0.0.1:8080/v1/games \
  -H 'content-type: application/json' \
  -d '{"player_count":4,"seed":12345}'
```

Response:

```json
{
  "game_id": "3b2412e8-6d65-4fe8-a6a3-42504188154c",
  "status": "waiting",
  "config": {
    "player_count": 4,
    "target_score": 75,
    "post_piles": 3,
    "redeal_threshold": 30
  }
}
```

`player_count` must be 2, 3, or 4. `seed` and `target_score` are optional. Two-player games derive
5 Post Piles; three- and four-player games derive 3. The redeal threshold is always 30.

### Inspect a game

```sh
curl -s http://127.0.0.1:8080/v1/games/3b2412e8-6d65-4fe8-a6a3-42504188154c
```

The public view has `phase: "waiting"`, empty Dutch Piles, no players, and no card objects. Seeds
are stored internally but never exposed in public views.

Errors use a stable envelope:

```json
{
  "error": {
    "code": "game_not_found",
    "message": "game ... was not found"
  }
}
```

Codes currently used are `invalid_request` (400) and `game_not_found` (404).

## Test client

Run the print-only client against a running server:

```sh
cargo run -p dutch-blitz-test-client -- --server http://127.0.0.1:8080 --create --name Alice --players 4
# In other terminals, join with the printed game id:
cargo run -p dutch-blitz-test-client -- --server http://127.0.0.1:8080 --join <game-id> --name Bob
```

The client never submits gameplay actions; it prints only public state.

## Checks

Run all acceptance checks:

```sh
./scripts/check.sh
```

Equivalent commands:

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Deferred

Actions, activity/SSE, the monitor page, training logs, and scoring are intentionally deferred to
later milestones. The print-only test client is implemented in `crates/test-client`.
