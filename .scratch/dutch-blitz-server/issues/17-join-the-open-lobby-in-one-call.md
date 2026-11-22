# 17: Join the open lobby in one call

**What to build:** A client can join a game without first creating one or knowing a game ID. `POST /v1/join` with `{ "name": "..." }` puts the caller into the server's single open lobby, creating that lobby on the first call. The server-level player count comes from `--players` / `DBZ_PLAYERS` (optional, default 4, must be 2–4 and is validated at startup). The lobby uses the server seed (`--seed`, or a generated seed) and the default target score of 75. The response carries the game ID alongside the existing join credentials. The resulting game is a normal registered game: public view, `/me`, start barrier, and actions all work against it. Filling the roster moves the phase to `ready`.

**Blocked by:** None (can start immediately).

**Status:** ready-for-agent

- [ ] `--players` / `DBZ_PLAYERS` is optional, defaults to 4, accepts 2–4, and an out-of-range value fails startup with a clear error.
- [ ] `POST /v1/join` with a name on an empty server creates exactly one lobby and returns `game_id`, `player_id`, `player_token`, `seat`, and `deck_design`.
- [ ] Later calls without a game ID join the same lobby with increasing seats and return the same `game_id`.
- [ ] The implicit lobby uses the configured server seed (or a generated one) and target score 75.
- [ ] The lobby is a normal registered game: public view, `GET /me`, the start barrier, and actions work against the returned `game_id`.
- [ ] The Nth join moves the game to `ready`; no deal happens until the start barrier releases.
- [ ] Explicit create, join-by-id, and start behavior is unchanged.
- [ ] Formatting, lint, and workspace tests pass.
