# web-monitor-replay — live monitor and ML training-log replay

**Status:** ready-for-agent

## Goal

Add an embedded web viewer to `dutch-blitz-server` that shows a game as a paced activity
feed. Live mode attaches to a running server game; replay mode plays back a collector
JSONL game from `data/raw/<run>/<seed>-<index>.jsonl`. Both modes use the same SSE event
shapes and the same viewer page.

Scope is the original monitor scope: header, scores, and a scrolling activity list. No
board visualization and no re-simulation of recorded games.

## Decisions

- Pages and assets live in `crates/server` and are embedded with `include_str!`. No Node,
  no frontend framework, no CDN, no inline script or style.
- One `viewer.html` serves both `/monitor/{game_id}` and `/replay/{run}/{index}`. The page
  infers its mode from `location.pathname`.
- Live and replay share one SSE envelope: `snapshot`, `activity`, `end` (replay only),
  `error`.
- Replay `{index}` is the collector's 0-based `game_index`. The seed comes from the run's
  `manifest.json`; the file is `<seed>-<index>.jsonl`.
- Replay is server-paced at 300 ms per frame by default. `?speed=0.5`, `?speed=1`, and
  `?speed=2` are the only accepted speed values.
- Resume uses `Last-Event-ID` (automatic reconnect) and `?after=N` (manual reconnect for
  play/pause/speed changes, because a new `EventSource` cannot set headers itself).
- Every recorded transition is shown, including rejected attempts, which are marked and
  carry their candidate list in `details`.
- Only public observations are used. No hidden card identities are read, stored, or sent.
- Routes are read-only and unauthenticated, bound to loopback by default, and confined to
  the configured replay root with canonicalized path checks.
- Out of scope: self-play `trajectories.jsonl` playback, server-side `logs/{game_id}/`
  JSONL logging, auth, board rendering, cross-machine deployment.

## Routes

| Method | Path | Purpose |
|---|---|---|
| `GET` | `/monitor/{game_id}` | Live viewer page |
| `GET` | `/replay` | Run browser |
| `GET` | `/replay/{run}` | Game browser for one run |
| `GET` | `/replay/{run}/{index}` | Replay viewer page |
| `GET` | `/v1/games/{game_id}/events` | Live SSE stream |
| `GET` | `/v1/replays` | Run list JSON |
| `GET` | `/v1/replays/{run}` | Game list JSON for one run |
| `GET` | `/v1/replays/{run}/{index}/events` | Replay SSE stream |
| `GET` | `/static/{asset}` | Embedded CSS/JS |

## SSE contract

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
- `activity.id` is the activity `seq` in live mode and the 1-based frame number in replay
  mode.
- Live: subscribe to the broadcast channel before reading the snapshot and ring, send
  snapshot, then ring events after the client's last id, then live events, deduplicating by
  `seq`. On a lagged broadcast, send a fresh snapshot and continue.
- Replay: send `snapshot` for the first recorded view (or the view of frame `N` when
  resuming with `after=N`), then one `activity` per frame at the paced interval, then
  `end` and close. A request for `after >= N` returns `204 No Content` so `EventSource`
  stops reconnecting.
- Both modes send a 15-second SSE keep-alive comment.
- Every `activity` event carries `view`: the latest public view in live mode (including
  historical ring events) and the frame's resulting view in replay mode. The viewer updates
  the header from it.

## Replay mapping

The replay parser materializes `ReplayData { snapshot, frames, game_end }` in
`spawn_blocking`, with a 128 MiB file cap. Unknown record kinds are skipped.

| Record | Emitted frame |
|---|---|
| transition with `accepted: true` | `action` |
| transition with `accepted: false` | `action_rejected`, with `details.candidates` |
| transition whose `observation_after.phase` is `round_over` | `round_ended` with `blitzer` |
| `game_end` record | `game_ended` with winner names |

- Accepted summaries and details come from the shared formatter in
  `crates/server/src/activity.rs`, so replay matches live wording.
- `state_version` is `observation_after.state_version` for accepted frames and
  `observation_before.state_version` for rejected frames.
- Timestamps are synthetic emission time; collector records have no per-action timestamps.
- Every frame stores the public view it leaves behind, used for the header and for resume.

## Shared activity descriptions

Extract the summary/details construction currently inline in `game.rs` into:

```rust
pub fn describe_action(
    action: &GameAction,
    before: &PublicGameView,
    after: &PublicGameView,
    player_name: &str,
) -> (String, serde_json::Value)
```

- Derives the played card from `before` using the action's `source` and `card_id`.
- `deal_wood` count comes from the hand or wood delta; `recycle_hand` count comes from
  `before.wood_count`.
- Live keeps exact behavior; replay derives the same values from recorded views.
- Rejected summaries use "X attempted … (rejected)".

## Pages

- Header: game or run identifier, round, phase, per-player scores. _(Superseded by ticket 09: the header is now the static "Dutch Blitz Game Monitor" title; the SSE "updates the header" line above is likewise stale.)_
- Body: scrolling activity list, newest at the bottom, auto-scroll in live mode.
- Status: connecting/connected/disconnected/replay complete.
- Replay controls: play/pause, speed 0.5×/1×/2×, restart. Hidden in live mode.
- Browse: `/replay` lists runs from `manifest.json`; `/replay/{run}` lists games with
  index, file size, and best-effort final step count and winner (tail read, at most 64 KiB
  per file). Missing tail data is omitted.
- Render summaries with `textContent`; never inject HTML from event data.

## Configuration and errors

- `--replay-root` / `DBZ_REPLAY_ROOT`, default `data/raw`.
- Keep `ServerConfig::from_parts` unchanged; add a `with_replay_root` builder.
- New stable error codes: `replay_not_found` (404), `invalid_replay_ref` (400),
  `replay_invalid` (422).
- Start-up does not fail when the replay root is missing; listings are empty and direct
  replays return `replay_not_found`.

## Testing

- Unit: path resolution and traversal, manifest parsing, frame mapping, shared formatter.
- Integration: listings, live SSE (snapshot, action, resume), replay SSE (pacing, resume,
  `end`, `204`), HTML routes, CSP, static assets.
- A committed replay fixture (one small run with accepted, rejected, round-end, and
  game-end records) keeps the suite fast.
- Leak test: no hidden card ids or hidden fields in replay JSON, SSE, or pages.
- Manual check: `cargo run -p dutch-blitz-server -- --replay-root data/raw`, then open
  `http://127.0.0.1:8080/replay/smoke-001/0`.

## Definition of done

- Both viewer modes work from one page and one SSE contract.
- Replay of `data/raw/smoke-001/0` is readable at 300 ms per action and resumes correctly.
- Live monitor shows new activity as actions are submitted.
- No hidden information leaks and no path escapes the replay root.
- README and DESIGN describe the routes, SSE contract, and replay source.
- Formatting, lint, and workspace tests pass.
