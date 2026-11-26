# 01: Extract shared activity descriptions and SSE payload types

**What to build:** Move action summary/detail construction out of the game actor into a pure, reusable formatter, and add the serializable payload types that both live and replay SSE streams will send.

**Blocked by:** None (can start immediately).

**Status:** ready-for-demo

- [x] A new `crates/server/src/activity.rs` exposes `describe_action(action, before, after, player_name) -> (String, serde_json::Value)`.
- [x] It covers all four action variants: `play_to_dutch`, `move_to_post`, `deal_wood`, and `recycle_hand`.
- [x] The played card is derived from `before` by looking up `card_id` in the action's source (`blitz_top`, the indexed post pile top, or `wood_top`), with a clear fallback when it is absent.
- [x] `deal_wood` derives its count from the hand or wood delta; `recycle_hand` derives its count from `before.wood_count`.
- [x] Existing live summaries and details keep their current wording and fields; `game.rs` calls the shared formatter instead of duplicating it.
- [x] A new `crates/server/src/sse.rs` defines `SnapshotPayload { view }`, `ActivityPayload { event, view }`, `EndPayload { steps }`, and `ErrorPayload { code, message }`, all `Serialize`.
- [x] Unit tests cover each action variant, card lookup from blitz/post/wood, the missing-card fallback, and rejected-summary wording.
- [x] Formatting, lint, and workspace tests pass.

## Review findings

Aggregated from three parallel reviews (Rusty code quality + spec conformance, codebase-design architecture, requirement fitness). Disposition is recorded per finding.

- **R1 — Medium, fixed by implementation follow-up.** `ActivityHint` widened the shared formatter's interface for one live adapter, and replay would emit `refilled: false` where live emitted `true`. The value is derivable from the public blitz-count delta. Disposition: remove the hint, derive `refilled` inside `describe_action`, keep `describe_action` and `describe_rejected_action` as the only public seam.
- **R2 — Medium, deferred.** `details` remains an untyped `serde_json::Value`; ticket 02 must append `candidates` by convention. Disposition: defer a typed `ActivityDetails` struct; it would change the public `ActivityEvent` shape and is not required by this ticket. Note for ticket 02: keep candidate injection in the replay adapter only.
- **R3 — Low, superseded by R11.** `describe_action` keeps the mandated name-based four-argument signature, but names are not guaranteed unique. Disposition: live call sites use the internal id-based entry point; the public wrapper remains for the ticket-mandated seam and replay.
- **R4 — Low, deferred.** `sse.rs` imports `ActivityEvent` from `game.rs`, inverting contract ownership. Disposition: defer; no cycle today and moving the type would touch public re-exports.
- **R5 — Non-blocking, resolved by spec edit.** `ActivityPayload.view` is mandatory while the spec allowed ring events to omit it. Disposition: amended `spec.md` so every `activity` event carries `view`; no payload change needed.
- **R6 — Non-blocking, fixed by implementation follow-up.** Live-path regression coverage covered only `deal_wood`; add end-to-end assertions for `play_to_dutch` (including post-refill), `move_to_post`, and `recycle_hand`.
- **R7 — Non-blocking, fixed by implementation follow-up.** Missing-card fallback tested only for `play_to_dutch`; add `move_to_post` fallback and rejected-detail assertions for the other variants.
- **R8 — Nit, fixed by implementation follow-up.** Stale `// source_str set later` comment remains at `game.rs:1033`; delete it.
- **R9 — Nit, fixed by implementation follow-up.** One `sse.rs` test bundles four payload assertions; split into one test per payload type.
- **R10 — Info, deferred.** `finalize_action_tail` and the main play path still duplicate event/record/cache tail handling. Disposition: out of scope for this ticket; revisit when SSE producers are added.
- **R11 — High, fixed by implementation follow-up.** Name-based player lookup is not safe: the protocol explicitly allows duplicate display names, so live summaries/details can read the wrong player's card or count. Disposition: add an internal player-id-based entry point for live call sites; keep the four-argument `describe_action` as the ticket-mandated wrapper. Add a same-name regression test.
- **R12 — Medium, fixed by implementation follow-up.** Rejected `deal_wood` derives its count from a before/after delta, but rejected transitions leave the view unchanged, producing "attempted to deal 0 cards". Disposition: derive from `before.hand_count.min(3)` on the rejected path and add a `before == after` test.
- **R13 — Non-blocking, resolved by spec edit.** Requirement-fitness review repeated the `view` conflict. Disposition: already resolved by the `spec.md` amendment recorded in R5; no payload change.
- **F1 — Low, carried into ticket 02.** The id-based entry point covers accepted actions only; `describe_rejected_action` is name-based, while collector records carry `player_id`. Disposition: add a crate-visible id-based rejected wrapper in ticket 02's frame builder work and include a duplicate-name fixture case; no second fix round for ticket 01.
- **F2 — Info, deferred.** The two crate-visible entry points take the same `&str` shape and differ only in name-vs-id semantics. Disposition: future typed-identifier refinement; not required now.

## Delivery

- Commit: `48b683466beb4f1bcc86b9b577625fec8cb5649e` — `Implement ticket 01: extract activity descriptions and SSE payloads`.
- Demo summary (accepted): shared action formatter and SSE payload contract delivered; live wording and fields preserved, including Post-source refill and duplicate display names; rejected replay summaries fixed for unchanged views; `refilled` derived from public views; all formatter, payload, and live-path regression tests plus fmt/clippy/workspace tests passing. Three review passes completed with no remaining blocking findings. Manual demo not applicable (internal refactor).
