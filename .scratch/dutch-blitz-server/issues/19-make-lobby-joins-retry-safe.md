# 19: Make lobby joins retry-safe

**What to build:** A join request may carry an optional client-generated `join_id`. Repeating the same `join_id` with the same name returns the original credentials and does not add a seat or change state. Reusing a `join_id` with a different name returns `409 join_id_conflict`. Retries after a dropped response are therefore safe, and the new error code is stable.

**Blocked by:** 17: Join the open lobby in one call.

**Status:** ready-for-agent

- [ ] `POST /v1/join` accepts an optional `join_id`.
- [ ] Same `join_id` + same name returns the original `game_id`, `player_id`, `player_token`, `seat`, and `deck_design` without consuming a seat or changing `state_version`.
- [ ] Same `join_id` + different name returns `409 join_id_conflict` with the stable error envelope.
- [ ] Requests without `join_id` keep the existing behavior.
- [ ] `join_id` records are scoped to the lobby/game they were created in, so a new lobby never replays credentials from a finished game.
- [ ] Formatting, lint, and workspace tests pass.
