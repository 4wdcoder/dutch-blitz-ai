# 21: Simplify the test client to one-call join

**What to build:** The print-only client becomes a single-command-per-player tool. It takes `--name` (plus `--server` and `--poll-ms`), generates a `join_id`, calls `POST /v1/join`, prints the game ID and player credentials, then runs the existing retry-until-ready start barrier and polls the public view. The old `--create`, `--join`, `--players`, `--target-score`, and `--seed` flags are removed.

**Blocked by:** 17: Join the open lobby in one call; 18: Keep the lobby to one game at a time; 19: Make lobby joins retry-safe.

**Status:** ready-for-agent

- [ ] The client runs with only `--name` against a fresh server and joins the open lobby.
- [ ] It prints the game ID and player ID so the first player can share the ID.
- [ ] It generates and sends a `join_id` so a retried join is safe.
- [ ] It calls the start barrier, retrying `start_not_ready` until the roster fills, then prints the released view.
- [ ] `--create`, `--join`, `--players`, `--target-score`, and `--seed` are gone, and stale usages fail with a clear error.
- [ ] Two clients launched with different names start a 2-player game when the server runs with `--players 2`.
- [ ] Formatting, lint, and workspace tests pass.
