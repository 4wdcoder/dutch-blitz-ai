# 23: Add the bot crate with lobby join, start barrier, and poll loop

**What to build:** A new `crates/bot` crate with shared CLI, an HTTP client, and a runner used by both bot binaries. It joins the server-configured lobby (`POST /v1/join`) with a generated or supplied `join_id`, prints the joined credentials, calls the blocking start barrier (retrying `start_not_ready`), and then polls the public view until the phase becomes `round_over` or `finished`, printing final scores and exiting 0. It submits no gameplay actions yet; the loop is the scaffold later tickets fill in.

**Blocked by:** 22: Document the lobby join flow.

**Status:** ready-for-agent

- [ ] `crates/bot` exists as a workspace member with a library plus `bot-simple` and `bot-template` binaries (the template binary may be a thin stub for now).
- [ ] Shared CLI flags: `--server`, `--name` (required), `--join-id` (optional), `--poll-ms` (default 250).
- [ ] Lobby join retries transport errors up to 5 times reusing the same `join_id` and prints `game_id`, `player_id`, `seat`, and `deck_design`.
- [ ] Start barrier retries `409 start_not_ready` every 500 ms and prints the release timestamp and state version.
- [ ] Poll loop exits 0 on `round_over` or `finished` after printing cumulative scores.
- [ ] Transport failures during polling are retried with backoff; a persistent failure exits non-zero with a clear message.
- [ ] Formatting, lint, and workspace tests pass.
