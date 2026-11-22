# 20: Serialize concurrent first joins

**What to build:** Several clients calling `POST /v1/join` at the same time on an empty server must all end up in one lobby. The check-for-open-lobby, create, and add-player steps are atomic, so exactly one lobby is created, seats are distinct, and the roster never exceeds the configured player count. A join racing the final seat either gets the last seat or `game_full`, never an over-full roster.

**Blocked by:** 17: Join the open lobby in one call.

**Status:** ready-for-agent

- [ ] N concurrent first joins produce exactly one game ID and N distinct seats.
- [ ] Concurrent joins against a lobby with one seat left yield exactly one success and `game_full` for the rest.
- [ ] No concurrent interleaving can create two implicit lobbies or exceed the configured player count.
- [ ] Concurrency tests exercise the implicit join route and pass deterministically.
- [ ] Formatting, lint, and workspace tests pass.
