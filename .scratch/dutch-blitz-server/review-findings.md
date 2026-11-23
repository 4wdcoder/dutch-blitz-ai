## Addressed in ticket 16 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T16-ST-1 | Standards (nit) | Misplaced rustdoc on `ActivityQuery`. (`handlers.rs`) | Moved the doc comment above the struct. |
| T16-SP-1 | Spec (high) | README advertised unimplemented monitoring endpoints. | Implemented `GET /activity` handler+route; marked SSE/monitor as not implemented. |
| T16-SP-2 | Spec (high) | README claimed JSONL files written. | Documented stdout-only and reserved log dir. |
| T16-SP-3 | Spec (medium) | `round_stalled` missing from record types; stdout vs activity kinds conflated. | Added `round_stalled`; separated stdout tracing vs activity kinds. |
| T16-SP-4 | Spec (medium) | Status line overstated implementation. | Qualified status line. |
| T16-SP-5 | Spec (low) | Action example omitted `index` for post source. | Fixed example. |
| T16-SP-6 | Spec (nit) | README missing trailing newline. | Added. |

## Addressed in cleanup pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T7-ST-4 | Standards (nit) | Dutch-pile acceptance validation duplicated between the Blitz and Post arms. (`game.rs`) | Extracted `dutch_accepts(dutch, top) -> bool` helper; used in Blitz/Post/Wood arms and `has_legal_play`. |
| T9-ST-3 | Standards (low) | DealWood duplicates the activity/log/cache finalization block. (`game.rs`) | Extracted shared `finalize_action_tail` helper used by DealWood and RecycleHand. |
| T6-ST-6 | Standards (nit) | `ActionError::Internal` defined and mapped but never produced. (`game.rs`, `handlers.rs`) | Removed dead variant and handlers match arm. |
| ST-7 | Standards (nit) | Narrowing cast `started.elapsed().as_millis() as u64` (u128→u64). (`app.rs`) | Used `u64::try_from(...).unwrap_or(u64::MAX)`. |
| ST-8 | Standards (nit) | Request log records `uri().path()` only. (`app.rs`) | Added `query` field to request log. |
| T6-ST-7 | Standards (nit) | README status line still says "Tickets 01–04". (`README.md`) | Verified status line now reads "Tickets 01–16". |
| T14-ST-7 | Standards (nit) | `load_hidden_state` clones hidden snapshot. (`game.rs`) | Moved hidden into state instead of cloning. |
| T4-NIT-1 | Standards (nit) | test-client `Cargo.toml` missing trailing newline. | Added trailing newline. |
| T4-ST-7 | Standards (nice-to-have) | ureq `json` feature enabled but never used. (`Cargo.toml`) | Dropped `features = ["json"]`. |

## Addressed in ticket 36 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T36-ST-1 | Rust (low) | Needless clone of first post play. | Used `into_iter().next()`. |
| T36-ST-2 | Rust (nit) | Inconsistent overflow handling. | Unified on `checked_add` in mid; reverted simple to original. |
| T36-SP-1 | Spec (high) | `last_resort_move` ran before deal/recycle. | Moved after deal/recycle. |
| T36-SP-2 | Spec (medium) | Missing tests. | Added chaining, post-emptying offload, recycle, MidPolicy tests. |
| T36-SP-3 | Spec (low) | Weak post-emptying test. | Made both posts playable. |
| T36 (re-review) ST-1 | Rust (low) | Missing rustdoc on `dutch_play`. | Added doc comments. |
| T36 (re-review) SP-1 | Spec (medium) | Offload loop ran with empty Blitz pile. | Guarded with `blitz_top.is_some()`. |

## Addressed in ticket 37 review pass

No findings.

## Addressed in ticket 34 re-review

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T34-ST-1 (follow-up) | Rust (low) | Missing test coverage for compact describe_action. | Added PlayToDutch/MoveToPost cases with uppercase card initial. |
| T34-ST-2 (follow-up) | Rust (nit) | Two-line imports. | Collapsed to single use. |
| T34-ST-3 (follow-up) | Rust (nit) | Debug-derived lowercasing of target_color. | Match on CardColor. |
| T34-SP-2 (follow-up) | Spec (low) | README said every step prints full boards. | Qualified as debug-mode. |

## Addressed in ticket 34 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T34-ST-1 / T34-SP-1 | Rust (medium) / Spec (medium) | `describe_action` lowercased the whole string, breaking `R-8`. | Lowercase only target_color; card initial stays uppercase. |
| T34-ST-2 | Rust (nit) | Fully-qualified `crate::cli::Verbosity`. | Imported `Verbosity` at module level. |
| T34-SP-2 | Spec (low) | README still referenced `--quiet`. | Removed stale line; documents `--verbosity`. |

## Addressed in ticket 35 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T35-SP-1 | Spec (medium) | Missing comma in player line (`round {} score`). | Format string now `round {}, score {}`. |
| T35-SP-2 | Spec (low) | No field-order assertion in unit test. | Added `Alice (you): round 1, score 10 (+3)` assertion. |

## Addressed in ticket 33 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T33-ST-1 / T33-SP-2 | Rust (medium) / Spec (low) | Duplicated HTTP error-code parsing in `render::server_outcome_string`. | Routed through `crate::api::error_code`. |
| T33-ST-2 | Rust (low) | `runner::play_round` parsed the 409 body by hand. | Used `api::error_code`. |
| T33-ST-3 | Rust (nit) | Chained `==`/`||` for lifecycle codes. | Used `matches!`. |
| T33-SP-1 | Spec (medium) | Missing `game_finished` and non-lifecycle 409 test coverage. | Added both cases. |
| T33-SP-3 | Spec (nit) | README already correct. | No change. |

## Addressed in ticket 32 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T32-ST-1 | Rust (nit) | Fully-qualified `dutch_blitz_protocol::PlayerScoreView`. (`render.rs`, `test-client`) | Imported `PlayerScoreView` and used unqualified name. |
| T32-SP-1 | Spec (medium) | Board `WINNERS:` still printed raw UUIDs. (`render.rs`) | Mapped winners through `view.player_name`. |

## Addressed in ticket 31 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T31-ST-1 | Rust (medium) | Stale doc comment on `start_game`. (`api.rs`) | Rewrote doc comment to describe single-attempt contract. |
| T31-ST-2 | Rust (medium) | One-round test pipe deadlock risk. (`integration.rs`) | Redirected child stdout/stderr to temp files like the two-round test. |
| T31-ST-3 | Rust (low) | Test client initial start loop did not retry `start_timeout`. (`test-client`) | Added `start_timeout` to the retry condition. |
| T31-ST-5 | Rust (nit) | Avoidable clones in 409 path. (`runner.rs`) | Parse body directly and reuse prior view. |
| T31-ST-4 | Rust (nit) | `play_round` too many arguments. (`runner.rs`) | Deferred (nit). |

## Addressed in ticket 30 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T30-SP-1 | Spec (medium) | Stale milestone wording. (`MILESTONES.md`) | Updated line 208 and removed "duplicate 1" from line 239. |

## Addressed in ticket 29 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T29-SP-1 | Spec (medium) | Complete-pile skip not tested. (`concurrency`) | Added `complete_pile_is_skipped_when_extending` test. |

## Addressed in ticket 28 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T28-ST-1 | Standards (medium) | Conditional round_over assertion. (`integration`) | Made game id and slot required before asserting phase. |
| T28-ST-2 | Standards (low) | Output not captured on timeout. (`integration`) | Collect both children's output on every failure path. |
| T28-SP-1 | Spec (high) | round_over only partially asserted. (`integration`) | Required lookup + phase assertion. |
| T28-SP-2 | Spec (low) | Output capture incomplete. (`integration`) | Capture on timeout and early-exit. |
| T28-SP-3 | Spec (medium) | README status/workspace stale. (`README`) | Updated status line and added `crates/bot` row. |
| T28-SP-4 | Spec (high) | Documented bot commands used `\\\\`. (`README`) | Single backslash continuation. |

## Addressed in ticket 27 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T27-ST-1 | Standards (medium) | `candidates()` ignored phase. (`policy`) | Return empty unless `InProgress`. |
| T27-ST-2 | Standards (low) | `candidates()` undocumented. (`policy`) | Added rustdoc. |
| T27-ST-3 | Standards (low) | `_obs` param name. (`policy`) | Renamed to `obs`. |
| T27-ST-4 | Standards (nit) | Missing derives on policy structs. (`policy`) | Added `Debug/Clone/Copy`. |
| T27-SP-2 | Spec (medium) | NoopPolicy delegation vs "returns None". (`policy`) | Documented delegation; added default-hook test. |
| T27-SP-3 | Spec (low) | No candidate-list tests. (`policy`) | Added candidate branch tests. |

## Deferred from ticket 27 review

| ID | Severity | Finding | Location | Suggested fix | Suggested pickup |
| --- | --- | --- | --- | --- | --- |
| T27-SP-1 | medium | Custom-policy submission not asserted. | `policy`/`runner` | Integration test driving a canned policy through `run`. | Ticket 28. |

## Addressed in ticket 26 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T26-ST-1 | Standards (medium) | `jitter_pct as i32` wrap/panic. (`pacing`) | Use `i64` for jitter range. |
| T26-ST-2 | Standards (low) | Multi-line statement failing fmt. (`pacing`) | Collapsed to one line. |
| T26-ST-3 | Standards (low) | Lossy `as` casts. (`pacing`) | Integer arithmetic + `try_from`. |
| T26-ST-4 | Standards (low) | Missing edge-case tests. (`pacing`) | Added zero-jitter/high-APM/large-jitter tests. |

## Addressed in ticket 25 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T25-ST-1 | Standards (medium) | Gender as free function. (`policy`) | Added `CardColor::gender()` in protocol; removed helper. |
| T25-ST-2 | Standards (low) | Stale lib doc. (`lib`) | Updated doc comment. |
| T25-ST-3 | Standards (nit) | Speculative `impl Policy for ()`. (`policy`) | Removed. |
| T25-SP-1 | Spec (high) | Dead `moved_playable` + unverified exposure. (`policy`) | Dropped moved_playable; exposure only from beneath card. |
| T25-SP-2 | Spec (medium) | Local bool gender vs `Color::gender()`. (`policy`) | Uses `CardColor::gender()`. |
| T25-SP-3 | Spec (low) | No-op not immediately recomputed. (`runner`) | Skip sleep + backoff on no-op. |
| T25-SP-4 | Spec (low) | Non-409 HTTP errors not counted. (`runner`) | All submit errors now increment/threshold. |

## Addressed in ticket 24 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T24-ST-1 | Standards (medium) | `writeln!().unwrap()` in library code. (`render`) | Replaced with `let _ = writeln!(...)`. |
| T24-ST-2 | Standards (low) | `server_outcome` bypassed `server_line`. (`render`) | Now builds summary and prints via `server_line`. |
| T24-ST-3 | Standards (nit) | Wildcard arm mislabeled parse errors. (`render`) | Explicit match on `Http`/`Transport`/`Parse`. |
| T24-ST-4 | Standards (low) | Only `board_string` tested. (`render`) | Added step/outcome tests. |
| T24-SP-1 | Spec (low) | `--quiet` inert. (`cli`/`runner`) | Wired into runner poll print; fuller use in ticket 25. |
| T24-SP-2 | Spec (nit) | Round score omitted from player line. (`render`) | Appended `(round={})`. |
| T24-SP-3 | Spec (low) | No step ordering/quiet tests. (`render`) | Added `step_ordering_and_quiet`. |

## Addressed in ticket 23 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T23-ST-1 | Standards (low) | `into_string().unwrap_or_default()` discarded read failures. (`api`) | Propagate as `ClientError::Transport`. |
| T23-ST-2 | Standards (low) | No retry/poll tests. (`api`/`runner`) | Added `round_ended` unit test; retry-counter tests deferred. |
| T23-ST-3 | Standards (nit) | Public helpers lacked rustdoc. (`api`) | Added doc comments. |
| T23-ST-4 | Standards (nit) | `std::process::exit(1)` instead of `ExitCode`. (bins) | Return `ExitCode`. |
| T23-SP-1 | Spec (low) | No `action_url` helper. (`api`) | Added `action_url`. |
| T23-SP-2 | Spec (nit) | 50 ms poll floor vs 100 ms elsewhere. (`runner`) | Aligned to 100 ms. |

## Deferred from ticket 23 review

| ID | Severity | Finding | Location | Suggested fix | Suggested pickup |
| --- | --- | --- | --- | --- | --- |
| T23-ST-2b | low | Retry-counter and transport-failure exit behavior untested. | `api`/`runner` | Add mock-based tests or a trait seam. | Tickets 24–28. |

## Addressed in ticket 22 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T22-SP-1 | Spec (medium) | `join_id_conflict` missing from DESIGN.md §6.5 stable codes. (`DESIGN.md`) | Added to the list. |
| T22-SP-2 | Spec (low) | Test client workspace description stale. (`README.md`) | Updated to "joins the server-configured lobby...". |
| T22-SP-3 | Spec (low) | "prints game ID and player credentials" overstated output. (`README.md`) | Reworded to "player ID". |
| T22-SP-4 | Spec (nit) | Lobby walkthrough omitted `join_id` example. (`README.md`) | Added second curl example. |

## Addressed in ticket 21 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T21-ST-1 | Standards (medium) | Ad-hoc JSON request body instead of `JoinLobbyRequest`. (`test-client`) | Switched to the shared DTO. |
| T21-ST-2 | Standards (medium) | No tests for removed flags. (`test-client`) | Added `rejects_removed_flags`. |
| T21-ST-3 | Standards (low) | Join retry not actually performed. (`test-client`) | Added bounded retry loop on transport errors. |
| T21-ST-4 | Standards (nit) | Inline magic numbers. (`test-client`) | Introduced named constants. |
| T21-SP-4 | Spec (low) | `join_id` not surfaced. (`test-client`) | Printed `join_id` for retry/crash recovery. |

## Deferred from ticket 21 review

| ID | Severity | Finding | Location | Suggested fix | Suggested pickup |
| --- | --- | --- | --- | --- | --- |
| T21-SP-1 | medium | No end-to-end two-client coverage. | `test-client` | Add ignored smoke test or document manual. | Ticket 22 / later. |
| T21-SP-2 | medium | `join_id` not accept override for crash recovery. | `test-client` | Add `--join-id` flag. | Later. |
| T21-SP-3 | medium | `print_join` omits `player_token` and untested. | `test-client` | Add fields + unit test. | Later. |
| T21-ST-5 | nit | `ClientError` hand-rolled instead of thiserror. | `test-client` | Derive thiserror. | Deferred cleanup. |

## Addressed in ticket 20 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T20-ST-1 | Standards (high) | Unused `mut` in test binding broke clippy. (`join_start.rs`) | Removed `mut`. |
| T20-SP-1 | Spec (medium) | Clippy lint gate red. (`join_start.rs`) | Fixed via T20-ST-1. |
| T20-SP-2 | Spec (medium) | No explicit-vs-implicit race test. (`join_start.rs`) | Added `lobby_concurrent_explicit_vs_implicit_final_seat`. |
| T20-SP-3 | Spec (low) | Final-seat test did not check roster size. (`join_start.rs`) | Added roster size assertion. |
| T20-SP-4 | Spec (low) | No-`join_id` concurrent path untested. (`join_start.rs`) | Added `lobby_concurrent_first_joins_no_join_id`. |

## Addressed in ticket 19 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T19-ST-1 | Standards (nit) | Needless clones when caching a join outcome. (`handlers.rs`) | Took `join_id` via `take()` and moved `name` into the store call. |
| T19-SP-1 | Spec (medium) | Idempotent retry test omitted `deck_design` and `state_version` checks. (`join_start.rs`) | Added `deck_design` equality and before/after `state_version` assertion. |
| T19-SP-2 | Spec (low) | Conflict test did not verify side effects. (`join_start.rs`) | Added player-count and `state_version` unchanged assertions. |
| T19-SP-3 | Spec (low) | No test for `join_id` scoping across lobbies. (`join_start.rs`) | Added `lobby_join_id_not_replayed_after_finish`. |

## Addressed in ticket 18 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T18-ST-1 | Standards (medium) | `finish_for_testing` shipped in every build. (`game.rs`) | Gated with `#[cfg(debug_assertions)]`. |
| T18-ST-2 | Standards (medium) | `finish_for_testing` did not bump `state_version`. (`game.rs`) | Added `state.state_version += 1` before `build_view`. |
| T18-ST-3 | Standards (medium) | Test coverage gaps for lifecycle edge cases. (`join_start.rs`) | Added full→game_full, explicit-flow, finished→new-lobby (with phase/`/me`/activity), started→not_accepting_players tests. |
| T18-SP-1 | Spec (medium) | Conflicting acceptance wording (finished returns not_accepting vs creates new lobby). (`issue 18`) | Clarified ticket: finished → new lobby on implicit route; explicit join by id on finished → not_accepting_players. |
| T18-SP-2 | Spec (medium) | `finish_for_testing` did not model a real finished game. (`game.rs`) | Bumped version and rebuilt view; documented as minimal transition helper. |
| T18-SP-3 | Spec (low) | Finished test only checked 200. (`join_start.rs`) | Extended with phase/`/me`/activity assertions. |

## Addressed in ticket 17 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T17-ST-1 | Standards (low) | Redundant validation and discarded binding in `create_implicit_lobby`. (`handlers.rs`) | Collapsed to a single `GameConfig::new` with `default_seed().unwrap_or_else(generated_seed)`. |
| T17-ST-2 | Standards (medium) | No tests for `POST /v1/join`. (`join_start.rs`) | Added `lobby_join_creates_one_game_for_two_players`. |
| T17-ST-3 | Standards (nit) | Misplaced `use std::sync::Arc` in protocol. (`protocol/src/lib.rs`) | Moved to the top import block. |
| T17-SP-1 | Spec (high) | Lobby reuse created a second lobby instead of returning `game_full`/`not_accepting_players`. (`handlers.rs`) | Reuse only while `Waiting`; finished games yield a fresh lobby; other phases fall through to the join, which maps the error. |
| T17-SP-2 | Spec (medium) | Retry loop created orphan lobbies and hid the full-case error. (`handlers.rs`) | Removed the loop; single pass propagates the mapped `JoinError`. |
| T17-SP-3 | Spec (nit) | Internal ticket reference in a public doc comment. (`handlers.rs`) | Replaced with a behaviour description. |

## Deferred from ticket 16 review

| ID | Severity | Finding | Location | Suggested fix | Suggested pickup |
| --- | --- | --- | --- | --- | --- |
| T16-SP-7 | medium | `round_started` activity kind documented but never emitted. | `README.md` | Removed from list. | n/a |

# Review findings — ticket 01 (Rusty-reviewer pass 1)

Two-axis review of ticket 01's code against `DESIGN.md` and the ticket. Verdict was **no blocking findings**; the user approved a subset for immediate fixes and deferred the rest to this backlog.

## Addressed in this pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| ST-1 | Standards (should-fix) | Lock acquisition used `expect(...)` in `crates/server/src/registry.rs` (create/get); a poisoned lock would panic mid-request instead of returning the `500 internal` envelope. | Recovered via `unwrap_or_else(\|p\| p.into_inner())` with a comment; stored data is inserted whole so it stays consistent. |
| ST-2 | Standards (should-fix) | `get_game` deep-cloned the view out of its `Arc` (`crates/server/src/handlers.rs`). | Handler now returns `Json<Arc<PublicGameView>>`; added serde `rc` feature in `crates/server/Cargo.toml`. |
| SP-1 | Spec (nice-to-have) | Unrouted 404/405 returned Axum's empty-bodied responses, bypassing the documented error envelope (`README.md:90`, `DESIGN.md:231`). | Added `.fallback` → `route_not_found` envelope, a 405 envelope middleware (Axum does not route method mismatches to the fallback), two API tests, and both codes in the `DESIGN.md` stable-codes list. |

## Addressed in ticket 07 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T7-ST-1 | Standards (nice-to-have) | Dead `source_is_blitz` variable retained with a `let _ = source_is_blitz;` suppression. (`game.rs`) | Removed the declaration, the Blitz-arm assignment, and the suppression; mutation path keys off `source_post_index`. |
| T7-ST-2 | Standards (nice-to-have) | `pile.last().cloned().unwrap()` at the Post validation top and `player_state.blitz.pop().unwrap()` in the refill path could panic on a violated invariant. (`game.rs`) | Replaced with `if let Some(...)` so a violated invariant degrades to a no-op instead of panicking. |
| T7-ST-3 | Standards (nit) | Wood arm left `source_str` at its initial value, mislabeling any future Wood play. (`game.rs`) | `source_str` is now derived from the source variant via a match, with `"wood"` for `ActionSource::Wood`. |
| T7-SP-1 | Spec (nit) | Activity event for a Post-source play did not record whether a Blitz refill occurred. (`game.rs`) | Added `let mut refilled = false;`, set it `true` in the refill branch, and conditionally include a boolean `"refilled"` field in the activity details when the source was a Post Pile. |

## Addressed in ticket 15 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T15-ST-1 | Standards (high) | `config_from_args` swallowed clap help/version handling in main. (`main.rs`) | `main` now uses `Cli::try_parse()` and `error.exit()` for clap errors. |
| T15-ST-3 | Standards (low) | `config_from_args` doc omitted `CommandLine` variant. (`lib.rs`) | Documented both `ZeroDuration` and `CommandLine`. |
| T15-ST-4 | Standards (low) | No test for `CommandLine` variant. (`config.rs`) | Added `config_rejects_unknown_flag`. |
| T15-SP-4 | Spec (medium) | `GET /me` not routed. (`app.rs`, `handlers.rs`) | Added `get_me` handler and route returning `{ you, view }`. |

## Deferred from ticket 15 review

| ID | Severity | Finding | Location | Suggested fix | Suggested pickup |
| --- | --- | --- | --- | --- | --- |
| T15-ST-2 | medium | Stall tasks not tracked/cancelled during shutdown. | `crates/server/src/game.rs` | Track join handles / cancellation token. | Cleanup / shutdown hardening. |
| T15-SP-1 | high | Idempotency retries for deal_wood/recycle_hand untested. | `crates/server/tests/` | Add integration tests. | Ticket 16 / test pass. |
| T15-SP-2 | medium | Dropped start caller state recovery untested. | `crates/server/tests/` | Add test. | Ticket 16 / test pass. |
| T15-SP-3 | medium | Graceful shutdown flush/close unverified. | `crates/server/src/main.rs` | Add smoke test or implement hooks. | Ticket 16 / test pass. |

## Addressed in ticket 14 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T14-ST-1 | Standards (medium) | Stale buffers/cache not cleared on load. (`game.rs`) | `load_hidden_state` clears activity, action_records, action_cache, activity_seq, registered. |
| T14-ST-2 | Standards (medium) | Roster hardcoded Pump deck design and player-id names. (`game.rs`) | Deck design derived via `DeckDesign::for_seat`; names remain id (snapshot has no names). |
| T14-ST-3 | Standards (medium) | Invalid player ids silently filtered. (`game.rs`) | `load_hidden_state` now returns `Result` and errors on invalid UUID. |
| T14-ST-4 | Standards (medium) | Replay inherited side effects (activity, logs, broadcasts, stall). (`game.rs`) | Added `replaying` flag; side effects and stall scheduling suppressed during replay. |
| T14-ST-5 | Standards (low) | `replay_verify` zip-before-length and terse diagnostic. (`game.rs`) | Length checked first; mismatch message names index. |
| T14-ST-6 | Standards (low) | `registered` not cleared on load. (`game.rs`) | Cleared in `load_hidden_state`. |
| T14-SP-4 | Spec (medium) | Replay exposed hidden data via side effects. (`game.rs`) | Side effects suppressed via `replaying` flag. |
| T14-SP-6 | Spec (medium) | Idempotency cache not cleared on load. (`game.rs`) | `action_cache` cleared. |

## Deferred from ticket 14 review

| ID | Severity | Finding | Location | Suggested fix | Suggested pickup |
| --- | --- | --- | --- | --- | --- |

| T14-ST-8 | low | No unit tests for replay methods. | `crates/server/src/game.rs` | Add replay-focused tests. | Ticket 16 / test pass. |
| T14-SP-1 | high | state_version and started_at reset to 0/None, mismatching logged views. | `crates/server/src/game.rs` | Carry metadata in snapshot or params. | Ticket 14 follow-up. |
| T14-SP-2 | high | Roster metadata (names/deck designs) not faithful. | `crates/server/src/game.rs` | Reconstruct from round-start public view. | Ticket 14 follow-up. |
| T14-SP-3 | medium | Mismatch diagnostic lacks field-level details. | `crates/server/src/game.rs` | Include differing fields/values. | Ticket 14 follow-up. |
| T14-SP-5 | high | Cumulative scores reset to 0, breaking multi-round replay. | `crates/server/src/game.rs` | Initialize from round-start snapshot. | Ticket 14 follow-up. |
| T14-SP-7 | low | No replay tests. | `crates/server/tests/` | Add tests. | Ticket 16 / test pass. |

## Addressed in ticket 13 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T13-ST-1 | Standards (medium) | Winner filter indexed `cumulative_scores` directly. (`game.rs`) | Used `.get(...).copied().unwrap_or(0)`. |
| T13-ST-3 | Standards (nit) | Non-finishing round-end left stale winners. (`game.rs`) | Clear `state.winners` in the `else` branch. |
| T13-SP-1 | Spec (medium) | Winner qualification was implicit. (`game.rs`) | Explicitly filter qualified players (cumulative ≥ target) before taking the max. |

## Deferred from ticket 13 review

| ID | Severity | Finding | Location | Suggested fix | Suggested pickup |
| --- | --- | --- | --- | --- | --- |
| T13-ST-2 | medium | No test coverage for game-finish, winners, ties, rejection, hidden safety. | `crates/server/tests/` | Add integration tests reaching target score, shared ties, finished-phase rejection, hidden-card absence. | Ticket 16 / test pass. |
| T13-SP-2 | medium | Same as T13-ST-2. | `crates/server/tests/` | Same. | Ticket 16 / test pass. |

## Addressed in ticket 12 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T12-ST-1 | Standards (low) | `score_round` doc copy-pasted a legal-play description. (`game.rs`) | Replaced with a description of `score_round`. |
| T12-ST-2 | Standards (low) | `round_end` logs swallowed serialization errors. (`game.rs`) | Used `unwrap_or_else` with `tracing::warn!` for hidden/public serialization. |
| T12-ST-4 | Standards (nit) | `score_round` silently skipped accumulation on length mismatch. (`game.rs`) | Index directly. |
| T12-SP-1 | Spec (medium) | Normal round end did not emit a `round_ended` activity event. (`game.rs`) | Push and broadcast a `round_ended` event with the blitzer. |
| T12-SP-2 | Spec (low) | `round_end` log recorded only round scores. (`game.rs`) | Log both `round_scores` and `cumulative_scores`. |

## Deferred from ticket 12 review

| ID | Severity | Finding | Location | Suggested fix | Suggested pickup |
| --- | --- | --- | --- | --- | --- |
| T12-ST-3 | medium | No test coverage for scoring/multi-round behavior. | `crates/server/tests/` | Add tests for scoring formula, cumulative preservation, reset, barrier, stalled scoring, hidden safety. | Ticket 16 / test pass. |
| T12-SP-3 | nit | Game finish deferred to ticket 13; round-end sets `RoundOver` unconditionally. | `crates/server/src/game.rs` | Replace with target-score check. | Ticket 13. |

## Addressed in ticket 11 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T11-ST-2 | Standards (low) | Public stall APIs lacked doc comments. (`game.rs`) | Added `///` docs to `new_with_stall_grace`, `set_self_ref`, `try_rotate`, and `stall_grace`. |
| T11-ST-3 | Standards (nit) | `has_legal_play` carried an unused `_post_piles` parameter. (`game.rs`) | Dropped the parameter and updated all call sites. |
| T11-SP-1 | Spec (high) | Stall termination did not emit `round_stalled`. (`game.rs`) | Both termination branches now push and broadcast a `round_stalled` activity event. |
| T11-SP-2 | Spec (medium) | `!rotated` termination branch did not bump `state_version`. (`game.rs`) | Increment `state.state_version` before rebuilding the view. |
| T11-SP-3 | Spec (medium) | `stall_rotated` details incomplete. (`game.rs`) | Details now include rotated player ids and new wood tops. |
| T11-SP-4 | Spec (low) | Round-start scheduling duplicated `maybe_schedule_stall`. (`game.rs`) | Replaced inline spawn with `self.maybe_schedule_stall(epoch, has_legal)`. |

## Deferred from ticket 11 review

| ID | Severity | Finding | Location | Suggested fix | Suggested pickup |
| --- | --- | --- | --- | --- | --- |
| T11-ST-1 | medium | No test coverage for stall detection, timing, cancellation, rotation, termination. | `crates/server/tests/` | Add unit/integration tests using `GameSlot::new_with_stall_grace` with a tiny grace and `set_self_ref`. | Ticket 16 / test pass. |

## Addressed in ticket 10 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T10-ST-1 | Standards (medium) | Recycle cloned the entire Wood Pile then cleared it instead of moving storage. (`game.rs`) | Replaced with `std::mem::take(&mut player_state.wood)`. |

## Deferred from ticket 10 review

| ID | Severity | Finding | Location | Suggested fix | Suggested pickup |
| --- | --- | --- | --- | --- | --- |
| T10-ST-2 | medium | No test coverage for recycle behaviour. | `crates/server/tests/actions.rs` | Add integration tests for legality, order preservation, subsequent deals, hidden-info safety, idempotency. | Ticket 16 / test pass. |
| T10-SP-1 | high | M4 acceptance criteria for recycle remain unverified without tests. | `crates/server/tests/actions.rs` | Same as above. | Ticket 16 / test pass. |

## Addressed in ticket 09 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T9-ST-1 | Standards (nit) | DealWood activity details omitted the `source` field. (`game.rs`) | Added `"source": "hand"` to the DealWood details JSON. |

## Deferred from ticket 09 review

| ID | Severity | Finding | Location | Suggested fix | Suggested pickup |
| --- | --- | --- | --- | --- | --- |
| T9-ST-2 | medium | No test coverage for DealWood / Wood-source play and move. | `crates/server/tests/actions.rs` | Add integration tests for deal count, top ordering, empty-hand no-op, Wood-to-Dutch/Post reveal, hidden-card safety, retry. | Ticket 16 / test pass. |
## Addressed in ticket 08 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T8-ST-1 | Standards (medium) | `target_pile.last().cloned().unwrap()` could panic on a violated invariant. (`game.rs`) | Replaced with `if let Some(target_top)` wrapping the validation. |
| T8-ST-2 | Standards (low) | `move_target_post.unwrap_or(0)` relied on an implicit invariant in the summary. (`game.rs`) | Changed to `unwrap_or_default()`. |
| T8-ST-3 | Standards (nit) | `target_post` was inserted into activity details twice. (`game.rs`) | Removed the duplicate insertion; kept a single conditional field. |

## Deferred from ticket 08 review

| ID | Severity | Finding | Location | Suggested fix | Suggested pickup |
| --- | --- | --- | --- | --- | --- |
| T8-ST-4 | medium | No `move_to_post` test coverage (validation, refill, round-end, hidden-info). | `crates/server/tests/actions.rs` | Add integration tests analogous to `play_to_dutch` cases. | Ticket 16 / test pass. |
| T8-ST-5 | nice-to-have | `end_round` helper not extracted; duplicated round-end guard. | `crates/server/src/game.rs` | Extract `end_round(state, player_id)` when scoring lands. | Ticket 12. |
| T8-ST-6 | nice-to-have | Wood source arm is effectively dead code until ticket 09. | `crates/server/src/game.rs` | Keep forward-compatible. | Ticket 09. |

## Addressed in ticket 06 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T6-ST-2 | Standards (should-fix) | Idempotency cache compared deserialized `GameAction` values instead of canonical payload JSON. (`game.rs`) | Added `payload_json: String` to `CachedAction`; canonical JSON computed via `serde_json::to_string`, stored, and compared as strings. Mismatch returns `ActionError::ActionIdConflict`. |
| T6-ST-3 | Standards (should-fix) | `expect` used on request paths (`played_card.expect`, `DeckDesign::for_seat(...).expect`). (`game.rs`) | Replaced `played_card.expect` with a `match` returning a no-op; `DeckDesign::for_seat` now uses `unwrap_or(DeckDesign::Pump)`. |
| T6-SP-4 | Spec (should-fix) | No-op plays produce no activity event/record was not asserted. (`concurrency.rs`) | `invalid_play_is_a_silent_noop_and_records_no_activity` asserts `slot.activity()` and `slot.action_records()` unchanged. |
| T6-SP-6 | Spec (nice-to-have) | Race outcome for the loser only partially covered. (`concurrency.rs`) | `concurrent_plays_for_the_same_dutch_card_apply_exactly_once` now also asserts the loser's blitz top is unchanged. |
| T6-ST-1 | Standards (nice-to-have) | `cache_noop` accepted and discarded `before_view`/`before_version`. (`game.rs`) | Removed both parameters and updated all five call sites; recomputed payload JSON inside `cache_noop`. |

## Deferred from ticket 06 review

| ID | Severity | Finding | Location | Suggested fix | Suggested pickup |
| --- | --- | --- | --- | --- | --- |

| T6-ST-4 | nice-to-have | Per-game `std::sync::RwLock` held across async handlers can stall Tokio workers. | `crates/server/src/game.rs` | Migrate to `tokio::sync::RwLock` or the per-game actor. | Ticket 16 / actor migration. |
| T6-ST-5 | nit | Ring-buffer capacities hardcoded (1024/256) instead of `DBZ_ACTIVITY_BUFFER`/`DBZ_ACTION_CACHE`. | `crates/server/src/game.rs` | Wire through `ServerConfig` with zero-rejection validation, or document fixed defaults. | Ticket 16. |


| T6-SP-1 | should-fix (deferred) | "At most one in-flight action per player" not enforced via a per-player semaphore. | `registry.rs`, `game.rs` | Add per-`(game,player)` async mutex, or document that the per-game lock satisfies it. | Ticket 16. (Per-game lock already serializes within a game.) |
| T6-SP-3 | nice-to-have | Empty-Blitz race and both-invalid race not covered. | `crates/server/tests/concurrency.rs` | Add tests for two players racing to empty Blitz and for two invalid plays racing. | Ticket 06 / 16. |
| T6-SP-5 | nice-to-have | Race outcome for the loser only partially covered (blitz top now asserted). | `crates/server/tests/concurrency.rs` | Already addressed for blitz top; further coverage optional. | Ticket 16. |
| T6-SP-7 | nit | `ActionSource::Post`/`Wood` and other `GameAction` variants declared but unimplemented. | `protocol/src/lib.rs`, `game.rs` | Implement in tickets 07/09. | Tickets 07, 09. |

## Addressed in ticket 05 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T5-ST-1 | Standards (should-fix) | Unchecked indexing into `hidden.dutch_piles` on the request path could panic. (`game.rs`) | Switched to `.get()`/`.get_mut()` with a fallback; a missing pile makes the play a silent no-op. |
| T5-SP-1 | Spec (should-fix) | Blitzer identity was dropped on a Blitz-empty round end (`blitzer: None` in `build_view`). (`game.rs`) | Added `blitzer: Option<Uuid>` to `GameState`, set it when Blitz empties, and populate `PublicGameView.blitzer` from it. |

## Deferred from ticket 05 review

| ID | Severity | Finding | Location | Suggested fix | Suggested pickup |
| --- | --- | --- | --- | --- | --- |
| T5-ST-2 | nice-to-have | `cache_noop` accepts and discards `before_view`/`before_version`. | `crates/server/src/game.rs` | Remove the two params and update call sites, or use them to record the unchanged observation. | Ticket 06 / cleanup. |
| T5-ST-3 | nice-to-have | Ring-buffer sizes (activity 1024, action cache 256) are hardcoded instead of `DBZ_ACTIVITY_BUFFER`/`DBZ_ACTION_CACHE`. | `crates/server/src/game.rs` | Wire through `ServerConfig` with zero-rejection validation, or document fixed defaults. | Ticket 16. |
| T5-ST-4 | nit | `ActionError::Internal` is defined and mapped but never produced. | `crates/server/src/game.rs`, `handlers.rs` | Remove the dead arm or keep for future use. | Cleanup. |
| T5-ST-5 | nit | README status line still says "Tickets 01–04". | `README.md` | Update to reflect ticket 05. | Ticket 16 / docs. |
| T5-SP-2 | nice-to-have | Configurable buffer sizes from DESIGN.md §10 not implemented. | `crates/server/src/game.rs` | Same as T5-ST-3. | Ticket 16. |
| T5-SP-3 | nice-to-have | No conflicting-payload 409 test; silent-no-op test checks only state_version, not absence of activity/record. | `crates/server/tests/actions.rs` | Add a conflict case and assert `slot.activity()`/`action_records()` unchanged after an invalid play. | Ticket 06 / 16. |
| T5-SP-4 | nit | `ActionSource::Post`/`Wood` and other `GameAction` variants declared but unimplemented (intentional for ticket 05 scope). | `crates/protocol/src/lib.rs`, `game.rs` | Implement in tickets 07/09. | Tickets 07, 09. |

## Addressed in ticket 04 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T4-ST-1 | Standards (should-fix) | Start-barrier retry matched the raw response body by substring instead of the documented error envelope. (`main.rs`) | Retry now parses `ErrorResponse` and retries only when `error.code == "start_not_ready"` (and status 409). |
| T4-ST-2 | Standards (should-fix) | `rejects_missing_name` tested a stray positional instead of a missing `--name`. (`main.rs`) | Test args changed to `["dutch-blitz-test-client", "--create", "--players", "4"]`. |
| T4-ST-3 | Standards (should-fix) | HTTP requests used ureq's default timeout, shorter than the server's 30s barrier timeout. (`main.rs`) | Added `.timeout(Duration::from_secs(60))` to all three request builders. |

## Deferred from ticket 04 review

| ID | Severity | Finding | Location | Suggested fix | Suggested pickup |
| --- | --- | --- | --- | --- | --- |
| T4-ST-4 | nice-to-have | `cli.name` cloned in both create/join branches though `cli` is consumed afterward. | `crates/test-client/src/main.rs` | Move `cli.name` directly into `JoinGameRequest { name: cli.name }`. | Any edit to `main`. |
| T4-ST-5 | nice-to-have | `ClientError` hand-implemented instead of using workspace `thiserror`. | `crates/test-client/src/main.rs` | Add `thiserror = { workspace = true }` and derive. | Ticket 16 / cleanup. |
| T4-ST-6 | nice-to-have | Only arg parsing and URL helpers tested; no HTTP or hidden-info coverage. | `crates/test-client/src/main.rs` | Add error-code extraction unit test and a server smoke test. | Ticket 16. |

| T4-SP-2 | nice-to-have | No automated check for "four clients release together with the same initial state." | `crates/test-client/src/main.rs` | Add an end-to-end test spawning a server + four clients. | Ticket 16. |

| T4-NIT-2 | nit | URL helpers re-run `normalize_server` on already-normalized input. | `crates/test-client/src/main.rs` | Skip re-normalization (optional). | Any edit. |

## Addressed in ticket 03 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T3-ST-1 | Standards (nice-to-have) | Dead `let _ = state;` after a rejected redeal. (`core/src/lib.rs`) | Deleted the line. |
| T3-ST-4 | Standards (nice-to-have) | `unwrap_or_default()` on `serde_json::to_string` swallowed serialization errors in the round-start log. (`game.rs`) | Replaced with `unwrap_or_else` emitting `tracing::warn!` for both `hidden_state` and `public_view`. |
| T3-ST-5 | Standards (nice-to-have) | Unchecked indexing into `hidden.dutch_piles` could panic on a request path. (`game.rs`) | Switched to `.get(i)`/`.first()` with an empty-slice fallback. |
| T3-SP-3 | Spec (nice-to-have) | Hidden-safety test did not assert hidden Blitz IDs absent from the serialized view. (`join_start.rs`) | Added a `#[cfg(debug_assertions)]` `hidden_blitz_card_ids` accessor on `GameSlot` and asserted each hidden ID is absent from the serialized view. |

## Addressed in ticket 02 review pass

| ID | Axis | Finding | Resolution |
| --- | --- | --- | --- |
| T2-ST-1 | Standards (should-fix) | Barrier watch channel never reset to `Pending` after release; reuse would return stale view/timestamp. (`game.rs`) | Reset `start_tx` to `StartSignal::Pending` when `registered` is empty (first registration of a barrier) and when the roster completes in `join`. Added `player_id` to `StartOutcome` to avoid an extra read lock. |
| T2-ST-3 | Standards (nice-to-have) | `start_game` deep-cloned the whole `PublicGameView` per released caller. (`handlers.rs`) | `StartGameResponse.view` is now `Arc<PublicGameView>` (serde `rc` enabled in protocol); the `Arc` is moved out without cloning. |
| T2-ST-4 | Standards (nice-to-have) | `start_game` took an extra read lock via `player_id_for_token` to compute `you`. (`handlers.rs`) | `StartOutcome.player_id` populated in `GameSlot::start` for both release and wait paths; handler uses `outcome.player_id`. |

## Deferred from ticket 02 review

| ID | Severity | Finding | Location | Suggested fix | Suggested pickup |
| --- | --- | --- | --- | --- | --- |
| T2-ST-2 | nice-to-have | `join` uses `.expect("seat is below the configured player count")` to map seat→deck. | `crates/server/src/game.rs` (`join`) | Replace with `DeckDesign::for_seat(seat).unwrap_or(DeckDesign::Pump)` or a `const DESIGNS: [DeckDesign; 4]` lookup. | Any edit to `join`. |
| T2-ST-5 | nice-to-have | Game state guarded by `std::sync::RwLock` touched from async handlers; can stall Tokio runtime threads under contention. | `crates/server/src/game.rs` | Migrate to `tokio::sync::RwLock` (or the planned per-game actor), keeping critical sections await-free. | Ticket 16 / actor migration. |
| T2-SP-2 | nice-to-have | `StartSignal` omits the `Failed { reason }` variant from the DESIGN.md §4.4 sketch. | `crates/server/src/game.rs` | Add `Failed { reason }` with handling in `wait_for_release`, or document the intentional omission. | When failure propagation is implemented. |
| T2-SP-3 | nice-to-have | HTTP-level coverage for `StartError::Finished` → `game_finished` exists only as a unit test. | `crates/server/tests/join_start.rs` | Add a router-level test. | Ticket 06 / 16. |
| T2-SP-4 | nice-to-have | Missing router-level cases for a non-Bearer auth scheme and joining after a game is finished. | `crates/server/tests/join_start.rs` | Extend the existing token/join tests. | Ticket 06 / 16. |

## Deferred findings (pick up in future work)

### Standards axis

| ID | Severity | Finding | Location | Suggested fix | Suggested pickup |
| --- | --- | --- | --- | --- | --- |
| ST-3 | nice-to-have | `config_from_args` is `pub` but calls `Cli::parse_from`, which prints and `std::process::exit`s on `--help`/bad args — surprising and fatal for a library entry point (e.g. a test). | `crates/server/src/lib.rs:65` | `Cli::try_parse_from(args)` mapped to a new `ConfigError` variant; let `main` handle clap's exit/print behavior. Extend the `# Errors` doc. | Ticket 15 (config/shutdown hardening). |
| ST-4 | nice-to-have | Config validated twice; the first `GameConfig` is discarded, the re-extracted accessors just repeat the request fields, and the second `map_err` is unreachable. | `crates/server/src/handlers.rs` (`create_game`) | One `GameConfig::new` call after seed resolution. | Next edit to `create_game` (any ticket touching game creation). |
| ST-5 | nice-to-have | API test gaps: (a) 5-player and `target_score: 0` rejections assert only status, never `error.code == "invalid_request"`; (b) seed precedence never tested with both a request seed *and* `DBZ_SEED` present; (c) no test for missing `player_count` or wrong `content-type`; (d) `/healthz` content-type unasserted; (e) 4-player `config.post_piles == 3` unasserted at API level. | `crates/server/tests/api.rs` | Add the assertions/tests listed above. | Tickets 06 and 16 (error/protocol and property test passes). |
| ST-6 | nit | `ApiError` is not a `std::error::Error`; only implements `IntoResponse`, so it can't compose with `?`/logging later (`thiserror` already a dependency). | `crates/server/src/error.rs` | Derive `thiserror::Error` with a `#[error("{code}: {message}")]` display. | Ticket 05+ (when handler errors start composing). |

| ST-9 | nit | Workspace lint config is minimal (`unsafe_code = "deny"` only); `scripts/check.sh` compensates with `-D warnings` but editors/CI don't see it. | `Cargo.toml` | Add a `[workspace.lints.clippy]` section. | Ticket 16. |

### Spec axis

| ID | Severity | Finding | Location | Suggested fix | Suggested pickup |
| --- | --- | --- | --- | --- | --- |
| SP-2 | nice-to-have | The `target_score = 0` rejection is implemented and tested but has **no spec source** — no zero/positivity constraint in `DESIGN.md`, `SERVER_REQUIREMENTS.MD`, or `RULES.MD`. | `crates/core/src/lib.rs`, `DESIGN.md` §6.2 | Add to `DESIGN.md` §6.2: "`target_score` must be greater than zero; `0` returns `400 invalid_request`." | Next `DESIGN.md` edit, or ticket 16 (docs). |
| SP-3 | nice-to-have | Structured logging is code-verified only (no test asserts emitted events), and the startup path (log-dir creation, bind, graceful shutdown) has zero automated coverage. | `crates/server/src/main.rs` | Add a smoke test that boots the binary on an ephemeral port; optionally assert one log line. | Ticket 15 (graceful shutdown) / ticket 16 (MILESTONES layer-6 smoke test). Covered manually by M0 user verification for now. |
| SP-4 | nit | `started_at` is an unvalidated `String` while `DESIGN.md` fixes RFC 3339 / UTC `Z`; always `null` today. | `crates/protocol/src/lib.rs` (`PublicGameView`) | Document "RFC 3339 / UTC `Z`" in the field doc, or adopt a `time`-crate serde type when first populated. | Ticket 03 (first time the field is populated). |
| SP-5 | nice-to-have | Seed precedence (request → `DBZ_SEED` → generated) is an implementation decision stated nowhere in the design. | `crates/server/src/handlers.rs` (`resolve_seed`) | One sentence in `DESIGN.md` §6.2 or `README.md`: "A request seed wins over `DBZ_SEED`; otherwise the server generates one." | Next `DESIGN.md`/`README` edit, or ticket 16 (docs). |
