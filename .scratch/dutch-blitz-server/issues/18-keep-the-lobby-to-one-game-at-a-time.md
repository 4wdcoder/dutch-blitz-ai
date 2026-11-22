# 18: Keep the lobby to one game at a time

**What to build:** The implicit join route has clear lifecycle boundaries. While the open lobby still has room it accepts players. Once full it returns `game_full`; once the game has started, is between rounds, or is finished it returns `not_accepting_players`. The server never opens a second implicit lobby while one exists. When the current game finishes, the next join creates a fresh lobby with a new game ID, and the finished game remains queryable by its old ID. The implicit route only ever targets the server-created lobby and never places players into explicitly created games.

**Blocked by:** 17: Join the open lobby in one call.

**Status:** ready-for-agent

- [ ] Joining a full lobby returns `game_full` with the stable error envelope.
- [ ] Joining a lobby whose game is `in_progress` or `round_over` returns `not_accepting_players`. A finished game instead yields a fresh lobby on the implicit route; an explicit `POST /v1/games/{id}/players` to a finished game returns `not_accepting_players`.
- [ ] No second implicit lobby is created while the current one exists, whether waiting, ready, or in progress.
- [ ] After the current game finishes, the next `POST /v1/join` creates a new lobby with a new game ID.
- [ ] The finished game remains readable at `GET /v1/games/{old_id}`, and its `/me` and activity behavior is unchanged.
- [ ] An explicitly created waiting game is never selected by `POST /v1/join`.
- [ ] Explicit create / join-by-id / start still work while the implicit lobby is waiting, full, or in progress.
- [ ] Formatting, lint, and workspace tests pass.
