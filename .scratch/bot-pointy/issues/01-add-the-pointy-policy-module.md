# 01: Add the pointy policy module

**What to build:** Add `pub mod pointy` and a `PointyPolicy` implementing
`Policy` in `crates/bot/src/policy.rs`, per `.scratch/bot-pointy/spec.md`.
Outside the endgame condition pointy is exactly `mid::choose`. In the
endgame (`1 <= blitz_count <= N` and at least one opponent, with **every**
opponent strictly above my `blitz_count`) it never sheds a Blitz card, in
this order: (1) Wood → Dutch; (2) Post → Dutch by index, mode-aware via
`view.post_refill` (ticket 40): in Manual mode (default) any pile length
farms, since emptying leaves the pile empty without touching Blitz; in
Automatic mode only piles of length > 1 farm, since a single-card play
triggers a Blitz refill and counts as shedding. Filling an empty Post
from Blitz is itself a shedding action and is never part of the farm set;
(3) hunt — `DealWood` if hand non-empty, else `RecycleHand` if Wood
non-empty; (4) fall back to `mid::choose` unchanged. `PointyPolicy` carries the threshold: `try_new(u8)` rejecting
values outside 1..=9, `Default` = 5 (`DEFAULT_THRESHOLD`/`MIN`/`MAX`
constants). The pure entry point mirrors mid's shape for tests:
`pointy::choose(obs, threshold)`. Leave `simple`, `mid`, `candidates`, the
runner, `NoopPolicy`, and `bot-template` untouched (ticket 02 removes those).

**Blocked by:** dutch-blitz-server 40: Make Post refill a player decision, manual by default (`view.post_refill`, Manual default).

**Status:** ready-for-agent

- [ ] `pub mod pointy` with `choose(obs, threshold)` implementing the order above; endgame gate (inclusive `blitz_count <= N`, every opponent strictly greater, at least one opponent) is a named, testable helper.
- [ ] `PointyPolicy` delegates to `pointy::choose`; `try_new` rejects 0 and >9, accepts 1 and 9, `Default` is 5.
- [ ] Unit test: above threshold (`blitz_count = N + 1`) pointy matches mid even when all opponents are higher.
- [ ] Unit test: at `blitz_count == N` with all opponents strictly higher, pointy mode is active.
- [ ] Unit test: tied-lowest opponent (`==` mine) or any opponent below me turns pointy mode off and the action matches mid.
- [ ] Unit test: single-player view (no opponents) falls back to mid.
- [ ] Unit test: Wood → Dutch beats a playable Blitz → Dutch, and beats a playable single-card (emptying) Post.
- [ ] Unit test (Manual mode): a single-card Post → Dutch is farmable and beats Blitz → Dutch when no Wood play exists; Wood still beats it.
- [ ] Unit test (Automatic mode): a length>1 Post → Dutch beats Blitz → Dutch, and a playable single-card Post at a lower index is *not* farmed (no mid empty-first preference in farm mode; the hunt outranks it).
- [ ] Unit test: no farmed card playable but Blitz shedding available — hand non-empty yields `DealWood`, hand empty/Wood non-empty yields `RecycleHand` (never shed, never `None` while hunt exists).
- [ ] Unit test: hunt exhausted (hand and Wood empty) falls back to mid — e.g. Blitz → Dutch is played; in Automatic mode a lone single-card Post play is reached only via this fallback, in Manual mode via the farm step.
- [ ] Unit test: threshold parameter changes the gate on the same view (e.g. `blitz_count = 2` is mid at `N = 1`, pointy at `N = 5`).
- [ ] Unit test: in farm mode the chosen action is invariant to swapping buried Post card identities (issue 38 invariant; decisions use tops/lengths/counts only).
- [ ] `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` pass.
