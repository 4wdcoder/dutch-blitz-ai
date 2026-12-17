# Dutch Blitz AI

My wife brought home a new card game to play with the family durring the holidays. It was fun enough, but the developer in me said, "You could build an AI model to play this." The evil developer in me also added, "You should code it in something you've never used before, something difficult, like Rust!"  I love a good challenge, as well as learning a new language so here we are.

Yes, this game engine was built in Rust using Opencode and various AI models. The underlying concept, layout, and design is mine, but I am still pouring through the code by hand to understand what these agents did and why. It's a journey.

The 10,000 foot overview, is that I created a server that could host a game and manage the state, and then some bot players which could then connect in and play each other. I added in some monitoring so I could follow the gameplay, and then built a training model to learn how to play. Pretty simple...

The basics are all there, and there's still work to do.

**TO DO:**
- Sorry about the garbage below in the README. I'll clean out the AI slop for a proper and clean readme.
- Do some optimization of the JSON game state. It feels heavy, and the game logs are big.
- Review all this new Rust code for more optimizations.
- I don't like the testing around the fixed random number seeds. It works, but I can do much better.
- Finish training the model. I got it up and running, and life entered back into my equation.
- Add a human client to allow me to play against these bots.

And also, it's a fun game, I suggest you play it to understand the dynamics before watching this thunderdome-style.
[Show some love and buy the game HERE!](https://dutchblitz.com)

## Getting Started

So the easiest way to understand what this codebase does is to just run it from the shell. You start a server, then a few client bots, and watch them play against each other. Once you have the figured out, you can train the player model and add that into the bot mix.

To keep all the consoles under control, I use Tmux, as I like having everything in a simple window with panes.

![Console Run](docs/images/ConsoleGameplay.png "Console with gameplay")

Here are the five command lines you can run to play a game.

```bash
cargo run -p dutch-blitz-server --

cargo run -p dutch-blitz-bot --bin bot-mid -- --server http://127.0.0.1:8080 --name Middie --apm 120 --jitter-pct 20

cargo run -p dutch-blitz-bot --bin bot-pointy -- --server http://127.0.0.1:8080 --name Pointy --apm 120 --jitter-pct 20

cargo run -p dutch-blitz-bot --bin bot-simple -- --server http://127.0.0.1:8080 --name Simpson --apm 120 --jitter-pct 20

cargo run -p dutch-blitz-bot --bin bot-random -- --server http://127.0.0.1:8080 --name Randy --apm 120 --jitter-pct 20
```

When the last client joins, the game starts automatically, paced according to your actions per minute parameter, just to keep it readable. You can follow along in the console windows, but the web monitor just makes it easier on the eyes.

### The monitor

Once the server is running and you have at least one client joined, you can connect the web monitor. This can be found at the following URL:

<http://127.0.0.1:8080/monitor/>

From there you can pick the lobby, and attach to a game. As the clients join you will be able to see them, and the gameplay that follows. The display is pretty basic, as I didn't feel like wasting tokens on photorealistic cards, but it gets the point across visually.

![Web Gameplay Monitor](docs/images/monitor.png "Web page for monitoring the gameplay")

## Workspace layout

| Crate | Purpose |
|---|---|
| `crates/core` | Pure rules engine and validated configuration; no HTTP, Tokio, or I/O |
| `crates/protocol` | JSON request/response DTOs shared by server and clients |
| `crates/server` | Axum HTTP server, in-memory registry, runtime configuration, tracing |
| `crates/test-client` | Print-only CLI client that joins the server-configured lobby, starts it, and polls public state |
| `crates/bot` | Automated bot clients (`bot-simple`, `bot-mid`, `bot-pointy`, `bot-ml1`) for training and play-testing |
| `crates/ml` | Burn feature encoders, datasets, autoencoder/policy training, evaluation, and artifacts for `bot-ml1` |

## The Server

The server is basically a REST API for Dutch Blitz, supporting 2–4 players, which manages the game
state to support multiple concurrent players.

### Run

```sh
cargo run -p dutch-blitz-server
# or point at a replay root:
cargo run -p dutch-blitz-server -- --replay-root crates/server/tests/fixtures/replays
```

The server binds to `127.0.0.1:8080` by default. It logs structured JSON to stdout. Shut it down
with `Ctrl+C` (graceful shutdown). `--replay-root` / `DBZ_REPLAY_ROOT` defaults to `data/raw`.

### Configuration

Every setting can be supplied as a CLI flag or environment variable. CLI flags win.

| Setting | CLI flag | Environment variable | Default |
|---|---|---|---|
| HTTP bind address | `--bind` | `DBZ_BIND` | `127.0.0.1:8080` |
| JSONL log directory | `--log-dir` | `DBZ_LOG_DIR` | `logs` |
| Default RNG seed | `--seed` | `DBZ_SEED` | generated per game |
| Start barrier timeout | `--start-timeout-ms` | `DBZ_START_TIMEOUT_MS` | `30000` |
| Stall grace period | `--stall-grace-ms` | `DBZ_STALL_GRACE_MS` | `30000` |
| Lobby player count | `--players` | `DBZ_PLAYERS` | `4` |
| Replay root | `--replay-root` | `DBZ_REPLAY_ROOT` | `data/raw` |

`DBZ_LOG_DIR` is created on startup and reserved for future JSONL training logs; no files are
written yet. The replay root is not created on startup: a missing root yields empty listings and
`replay_not_found` for direct replays. Set `RUST_LOG` to change the structured log filter, e.g.
`RUST_LOG=dutch_blitz_server=debug`.

`--players` (2–4) configures the server's single open lobby. A configured `--seed` is reused by
every new lobby created after a game finishes.

The stall grace must exceed the slowest expected move-plus-pacing latency of the deployment
(paced bots move roughly every 2 seconds; deliberating humans can take tens of seconds), so the
30s default is human-safe. Shorter values suit headless collectors that opt into fast stall
recovery explicitly.

### API overview

Base path `/v1`. Player endpoints require `Authorization: Bearer <token>`.

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/healthz` | Liveness check |
| `POST` | `/v1/join` | Join the server-configured lobby (no game ID) |
| `POST` | `/v1/games` | Create a game |
| `POST` | `/v1/games/{game_id}/players` | Join a game |
| `GET` | `/v1/games/{game_id}/me` | Player's view plus `you` |
| `POST` | `/v1/games/{game_id}/start` | Blocking start barrier |
| `POST` | `/v1/games/{game_id}/actions` | Submit one action |
| `GET` | `/v1/games` | List active (non-finished) games (monitor index) |
| `GET` | `/v1/games/{game_id}` | Public game view |
| `GET` | `/v1/games/{game_id}/activity` | Activity JSON (`after`/`limit`) |
| `GET` | `/v1/games/{game_id}/events` | Live SSE activity stream |
| `GET` | `/v1/replays` | List replay runs |
| `GET` | `/v1/replays/{run}` | List games in a replay run |
| `GET` | `/v1/replays/{run}/{index}/events` | Replay SSE activity stream (`?speed=`, `?after=`) |
| `GET` | `/monitor` | Monitor index page |
| `GET` | `/monitor/` | Monitor index page |
| `GET` | `/monitor/{game_id}` | Live HTML monitor page |
| `GET` | `/replay` | Replay run browser page |
| `GET` | `/replay/{run}` | Replay game browser page |
| `GET` | `/replay/{run}/{index}` | Replay HTML viewer page |
| `GET` | `/static/{asset}` | Embedded CSS/JS |

## Create and join clients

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

## Lobby join (server-configured)

For simpler client code, the server can own the lobby. Start the server with `--players N`
(default 4) and have every client call:

```sh
curl -s -X POST http://127.0.0.1:8080/v1/join \
  -H 'content-type: application/json' \
  -d '{"name":"Alice"}'

# With an optional retry key:
curl -s -X POST http://127.0.0.1:8080/v1/join \
  -H 'content-type: application/json' \
  -d '{"name":"Alice","join_id":"client-key"}'
```

The first caller creates the lobby and every caller receives the same `game_id` plus their
`player_id`, `player_token`, `seat`, and `deck_design`. An optional `join_id` makes the request
retry-safe: repeating it with the same name returns the original credentials without consuming
another seat. Reusing a `join_id` with a different name returns `409 join_id_conflict`.

One lobby exists at a time. While it still has room it accepts players; once full it returns
`game_full`; once started or between rounds it returns `not_accepting_players`. When the game
finishes, the next join creates a fresh lobby with a new game ID, while the finished game stays
queryable by its old ID. The implicit route never selects an explicitly created game.

The explicit `POST /v1/games`, `POST /v1/games/{game_id}/players`, and
`POST /v1/games/{game_id}/start` endpoints remain available for direct control.

## Start

Every joined player calls `POST /v1/games/{game_id}/start` with their bearer token. All calls block
until the last player calls, then release together with a shared state version and timestamp. The
same barrier starts each new round.

## Actions

`POST /v1/games/{game_id}/actions` with `{ "action_id": "<uuid>", "action": { ... } }`.

Supported action types:
- `play_to_dutch`: `{ "type":"play_to_dutch", "source":{"pile":"blitz"} | {"pile":"post","index":0} | {"pile":"wood"}, "card_id":"...", "target_color":"blue" }` (`target_color` names the color; a 1 starts a new Dutch Pile of that color, even if one already exists, and any other card extends the first same-color pile whose top is one lower)
- `move_to_post`: `{ "type":"move_to_post", "source":{...}, "card_id":"...", "target_post":0 }`
- `deal_wood`: `{ "type":"deal_wood" }`
- `recycle_hand`: `{ "type":"recycle_hand" }`

A rule-invalid action returns `200 OK` with an unchanged `state_version` (silent no-op). Reusing an
`action_id` with the same payload returns the cached response; a different payload returns
`409 action_id_conflict`.

## Monitoring

- `GET /v1/games/{game_id}/activity?after=0&limit=100` returns public activity events (in-memory ring).
- `GET /v1/games/{game_id}/events` is a live SSE stream. On connect it sends a `snapshot` event with
  the current public view, then `activity` events. It supports `Last-Event-ID` and `?after=N` replay
  from the in-memory ring, and sends a 15-second keep-alive comment.
- `GET /monitor` (and `/monitor/`) lists active games; `GET /monitor/{game_id}` serves the HTML
  monitor page, which shows a graphical board built only from public data.
- SSE envelope: `snapshot` (`{"view": PublicGameView}`), `activity` (`{"event": ActivityEvent,
  "view": PublicGameView}` with `id` = activity seq, or the 1-based frame number in replay mode),
  `end` (replay only), `error` (`{"code", "message"}`).
- Hidden card identities never appear in activity events or views.

## Training logs

Structured JSON is emitted to stdout via `tracing` (round_start, round_end, game_end, plus
http request logs). In-memory activity event kinds are: action, stall_rotated, round_stalled,
round_ended, game_ended. `DBZ_LOG_DIR` is created on startup and reserved for
future JSONL file logging; no files are written yet. Public observations contain only public data;
full hidden state appears only at round boundaries.

## Replay

Replay mode plays back a collector JSONL game from `data/raw/<run>/<seed>-<index>.jsonl[.zst]`, where the
seed comes from the run's `manifest.json`. Game files may use either raw record format —
v0 explicit records or v1 (header seat map, compact card tuples, omitted duplicate
`observation_after`; ticket 19) — auto-detected per file and decoded to identical frames.
It uses the same SSE envelope as live mode.

- `GET /v1/replays` lists runs (from `manifest.json`); `GET /v1/replays/{run}` lists games with
  index, file size, and best-effort final step count and winner. Listing steps/winner come
  from the manifest `game_summaries` when present (ticket 18; legacy plain runs fall back to
  a bounded file-tail read), and replay size limits (`MAX_REPLAY_BYTES`) apply to
  decompressed bytes.
- `GET /v1/replays/{run}/{index}/events` streams paced activity: `snapshot` for the first recorded
  view (or frame `N` when resuming with `?after=N`), then one `activity` per frame at 300 ms by
  default, then `end` (`{"steps": N}`) and close. Accepted speeds: `?speed=0.5`, `?speed=1`,
  `?speed=2`.
- Resume via `Last-Event-ID` (automatic reconnect) or `?after=N` (manual reconnect for play/pause/
  speed changes). A request with `after >= N` returns `204 No Content` so `EventSource` stops.
- Every recorded transition is shown, including rejected attempts, which are marked and carry their
  candidate list in `details`. Frame mapping: accepted transition -> `action`; rejected ->
  `action_rejected` with `details.candidates`; transition whose `observation_after.phase` is
  `round_over` -> `round_ended` with `blitzer`; `game_end` record -> `game_ended` with winner names.
- Timestamps are synthetic emission time. `state_version` is `observation_after.state_version` for
  accepted frames and `observation_before.state_version` for rejected frames.
- `GET /replay` browses runs, `/replay/{run}` browses games, `/replay/{run}/{index}` opens the
  viewer. The viewer is the same graphical page as `/monitor/{game_id}`, built only from public
  data; replay controls (play/pause, speed, restart) are shown in replay mode.
- Replay never exposes hidden card data. Traversal attempts on run/index return `invalid_replay_ref`
  (400); a missing run returns `replay_not_found` (404); malformed JSONL returns `replay_invalid`
  (422).

## Stable error codes

`game_not_found`, `route_not_found`, `method_not_allowed`, `game_full`, `not_accepting_players`,
`not_a_player`, `invalid_request`, `start_not_ready`, `start_timeout`, `already_started`,
`round_over`, `game_finished`, `action_id_conflict`, `join_id_conflict`, `internal`,
`replay_not_found` (404), `invalid_replay_ref` (400), `replay_invalid` (422).

## Test client

```sh
# One command per player; the server must run with --players N.
cargo run -p dutch-blitz-test-client -- --server http://127.0.0.1:8080 --name Alice
```

The client joins the server-configured lobby in one call, prints the game ID and player
ID, calls the start barrier (retrying until the roster fills), and then polls and
prints public state. It never submits gameplay actions. The old `--create`, `--join`,
`--players`, `--target-score`, and `--seed` flags are no longer supported.

## Bots

Five automated clients live in `crates/bot` and reuse the same lobby/start flow as
the test client. Start the server with a matching `--players` count (e.g. 2 humans
plus 2 bots means `--players 4`).

```sh
# Simple sequential bot (plays the first legal Dutch play, deals/recycles, then
# moves to a post pile as a last resort).
cargo run -p dutch-blitz-bot --bin bot-simple -- \
  --server http://127.0.0.1:8080 --name Simpson --apm 30 --jitter-pct 50

# Mid-heuristic bot: fills empty post piles from Blitz and offloads Blitz
# cards to post piles before dealing (in Automatic refill mode it also
# prefers Dutch plays that empty a post pile, triggering a Blitz refill).
cargo run -p dutch-blitz-bot --bin bot-mid -- \
  --server http://127.0.0.1:8080 --name Middie --apm 30 --jitter-pct 50

# Pointy bot: the mid bot plus endgame farming — once it gets ahead of the
# other bots in terms of Blitch cards,
# it plays Wood/Post cards to the Dutch piles instead of shedding Blitz cards.
# This means once it get ahead of you, it goes for more points over the win.
cargo run -p dutch-blitz-bot --bin bot-pointy -- \
  --server http://127.0.0.1:8080 --name Pointy --apm 30 --pointy-threshold 5

# Random bot: This bot takes the available plays and randomly selects between them.
# It does weight the randomness more toward the higher value plays to make it viable.
cargo run -p dutch-blitz-bot --bin bot-random -- \
  --server http://127.0.0.1:8080 --name Randy --apm 30
```

Shared flags: `--server`, `--name` (required), `--join-id`, `--poll-ms` (default
250), `--apm` (default 30, 0 = as fast as possible), `--jitter-pct` (default 50),
`--seed` (deterministic jitter), `--rounds` (default 0 = play until the game finishes),
`--verbosity` (default normal). `bot-pointy` additionally accepts
`--pointy-threshold <1..=9>` (default 9).

In `debug` mode each step prints the current board, the chosen action, the resulting board, and a
one-line server summary (`SERVER: applied state_version=N` / `SERVER: no-op state_version=N` / `SERVER: error <code>`, with expected lifecycle states rendered as `SERVER: round_over` and `SERVER: game_finished`). `--verbosity {quiet,normal,debug}` (default `normal`)
controls output: `quiet` prints only the combined action/server line, `normal` adds the
`DUTCH:` line and the bot's own state, `debug` prints full before/after boards.
Bots play round after round: when a round ends they print the round and cumulative scores,
then re-register for the next start barrier. They exit 0 when the game finishes (`finished`),
or after `--rounds N` completed rounds when it is set. Use the same `--rounds` value on
every bot in a game. `--rounds` defaults to 0, which means play until the game finishes.

The simple policy scans accessible cards in the order Blitz top, Post Piles 0..N,
Wood top. When no Dutch play exists it fills an empty Post Pile from Blitz
(if any), deals wood (if the hand is non-empty), recycles the hand (if wood
remains), and only as a last resort moves a card to a Post Pile when that
exposes a card playable to a Dutch Pile.

The mid policy adds blitz offloads (shedding a Blitz card onto a post pile before
dealing) and, in the server's Automatic refill mode, a post-empty preference
(preferring Dutch plays that empty a post pile to trigger a Blitz refill, and
chaining plays whose exposed card is itself playable). Under the default
Manual refill mode — where refilling an empty Post is the player's own move —
both bots fill empty Posts from Blitz promptly.

## Checks

```sh
./scripts/check.sh
# equivalent:
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

### Dataset audit

The Rust checks above are data-independent. To verify a collected dataset
against feature schema v1 — including an independent re-derivation of every
encoded feature from the raw game views — use the Python audit tool:

```sh
python3 tools/audit_dataset.py \
  --raw data/raw/smoke-001 \
  --dataset data/dataset/smoke-001 \
  --rerun data/dataset/smoke-001-rerun   # optional determinism check
```

See [tools/README.md](tools/README.md) for the full procedure, pass criteria,
and expected non-failures.

## ML bot (bot-ml1)

`bot-ml1` loads a trained policy artifact and scores every legal action with a Burn model;
it is experimental and has not passed the benchmark win gates. Start the server with a
matching `--players` count, then:

```sh
cargo run -p dutch-blitz-bot --bin bot-ml1 -- \
  --server http://127.0.0.1:8080 --name Alice \
  --model-dir artifacts/policy-smoke-001 --fallback mid
```

`--model-dir` must contain a policy artifact (`manifest.json` + `best.bpk`). Without a valid
artifact the bot fails at startup unless `--fallback {mid|simple|none}` is passed explicitly;
runtime inference failures use the same fallback. Trained artifacts are not checked in.

See [docs/ml.md](docs/ml.md) for the complete pipeline (collect → audit → build dataset →
train autoencoder → evaluate → train policy → benchmark, plus optional self-play RL),
feature schema v1, the artifact contract, model card, recorded results (including negative
ones), and the training-curve interpretation guide.
