# 22: Document the lobby join flow

**What to build:** The README and DESIGN.md describe the new flow end to end: the `--players` / `DBZ_PLAYERS` setting, `POST /v1/join`, the returned game ID, the one-lobby-at-a-time lifecycle, retry safety with `join_id`, the new `join_id_conflict` error, and the simplified client command. Docs make clear that the explicit create / join-by-id / start endpoints still exist, and that a configured `--seed` is reused by each new lobby.

**Blocked by:** 17: Join the open lobby in one call; 18: Keep the lobby to one game at a time; 19: Make lobby joins retry-safe; 20: Serialize concurrent first joins; 21: Simplify the test client to one-call join.

**Status:** ready-for-agent

- [ ] README config table documents `--players` / `DBZ_PLAYERS` and the default of 4.
- [ ] README API table and walkthrough document `POST /v1/join` and the `{ name, join_id? }` request.
- [ ] README explains one lobby at a time, rejection behavior, and the new-lobby-after-finish rule.
- [ ] `join_id_conflict` is listed with the stable error codes.
- [ ] README test-client section shows the one-command-per-player usage.
- [ ] DESIGN.md describes the server-configured lobby lifecycle and that explicit endpoints remain.
- [ ] Docs note that a configured seed is reused by each new lobby.
- [ ] Formatting, lint, and workspace tests pass.
