# 40: Make Post refill a player decision, manual by default

**What to build:** Emptying a Post Pile no longer touches the Blitz Pile
automatically. Add `PostRefill { Automatic, Manual }` to
`dutch_blitz_core::GameConfig`: `GameConfig::new` defaults to **Manual**,
with a `with_post_refill(...)` builder for the Automatic opt-out. In Manual
mode the server leaves an emptied Post Pile empty in both paths that refill
today — `PlayToDutch` from a Post (`crates/server/src/game.rs` Post-source
branch) and a `MoveToPost` from a Post that empties its source — and the
player fills it explicitly via the existing `MoveToPost` action with
`source: Blitz` onto the empty pile (the only source allowed onto an empty
target; Wood/Post → empty stays invalid). Filling with the last Blitz card
ends the round exactly as a refill does today. Expose the mode as
`post_refill` on `PublicGameView` (snake_case; `waiting()` = Manual;
`build_view` from the slot config) so bots/ML can branch before playing a
single-card Post. Plumb a server-wide `--post-refill manual|automatic`
(default manual) through `ServerConfig` into both game-creation paths
(implicit lobby and explicit create), applied via the builder over the
`GameConfig::new` default. Bots catch up: `candidates()` gains
Blitz → empty-Post fill candidates, `simple`/`mid` fill empty Posts from
Blitz promptly in normal play (after existing Dutch plays — their new
Blitz-shedding step, replacing the refill side-effect mid's empty-first
ordering relied on), and mid's post-emptying offload plus `last_resort_move`
single-card rule are re-audited for the no-cycle guarantee now that empty
piles persist. Automatic mode keeps today's behaviour byte-for-byte behind
the builder. Note: the separate `bot-pointy` feature's farm set becomes
mode-aware under this ticket (in Manual, single-card Post plays join the
farm set; fills are the Blitz-shedding action pointy delays). This is an
intentional deviation from `RULES.MD`'s "immediately reveal a replacement";
record it as such rather than changing the rules silently.

**Blocked by:** none.

**Status:** ready-for-agent

Core and protocol:

- [x] `PostRefill` enum in `crates/core`; `GameConfig::new` defaults to Manual; `with_post_refill(Automatic)` opts out; accessor + unit tests (default is Manual).
- [x] `PublicGameView.post_refill` serialized snake_case; `waiting()` reports Manual; `build_view` reports the slot's configured mode; all struct literals across the workspace updated.
- [x] `ServerConfig` gains `--post-refill` (default `manual`), applied in both create paths in `handlers.rs`; CLI parsing tests updated.

Server (Manual mode):

- [x] `PlayToDutch` from a single-card Post leaves the pile empty; `blitz_count` unchanged; the round does not end.
- [x] Post → Post move emptying its source leaves the source empty; no refill.
- [x] `MoveToPost` Blitz → empty Post is valid (fills from the Blitz top, round-advancing); Wood → empty and Post → empty remain invalid silent no-ops (state version unchanged).
- [x] Filling with the last Blitz card ends the round with the filler as blitzer, the played card resting in the Post Pile; activity/training-log wording no longer claims `refilled: true` in Manual mode.
- [x] Automatic mode (builder opt-out) refills in both paths exactly as today; existing refill-asserting server tests pin Automatic explicitly.

Bots and ML:

- [x] `candidates()` includes Blitz → empty-Post fill moves when a Post is empty (and only then); `simple::choose` fills an empty Post after its Dutch plays and before dealing; `mid::choose` fills promptly as part of its offload step. Existing integration games (`two_simple_bots_*`, `mid_and_simple_bots_complete_a_round`) complete rounds under the Manual default without deadlock.
- [x] Mid's empty-first Post ordering, post-emptying Post → Post offload, and `last_resort_move` are re-audited under Manual semantics (emptying no longer sheds a Blitz card): either justified in comments with the Σlen² no-cycle argument extended to empty piles, or changed; unit tests cover the new rules and the buried-card invariance tests still pass.
- [x] ML state/candidate encoders compile and handle empty Post Piles and Blitz → empty candidates (absent target top); ML tests updated/pass.
- [x] Bench and collector pick up Manual via the `GameConfig::new` default; run a small bench smoke series under Manual and record the outcome in this ticket's Comments. Trained `bot-ml1` artifacts and the existing win gates are **not** re-baselined here — they were measured under Automatic; note any gate drift as a follow-up rather than silently editing gate thresholds.

Docs:

- [x] `RULES.MD` "Replacing Empty Post Piles" / "Refilling the Post Piles" rewritten for player-decision refill (Manual default, Automatic as server option).
- [x] `DESIGN.md`: §2 decision-table Post-refill row, §2.1 deviation list (replace deviation 3), action-application steps, and the "every Post Pile is non-empty" invariant updated (empty target legal only for a Blitz fill).
- [x] `README.md` mid-bot description no longer claims emptying a Post triggers a refill under the default rules.
- [x] `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` pass.

## Comments

- Cross-feature impact: `.scratch/bot-pointy/spec.md` was written under Automatic assumptions (single-card Post plays excluded from pointy's farm set). Pointy ticket 01 now depends on this ticket and switches to a mode-aware farm set reading `view.post_refill`.
- Delivery: implemented as specified. `PostRefill` lives in `dutch-blitz-core` (Manual default in `GameConfig::new`, `with_post_refill` builder) and is re-exported by the protocol crate for `PublicGameView.post_refill`; `--post-refill` plumbed through `ServerConfig` into both create paths. Server refill sites are Automatic-only; Blitz → empty Post is the sole empty-target move in Manual. `simple`/`mid` fill promptly (mid's empty-first ordering is Automatic-only; the Σlen² no-cycle argument was re-audited and holds with empty piles since this helper never targets one and fills consume Blitz cards).
- Self-play note: mirroring fill candidates into `legal_actions` was load-bearing — without it, `train_selfplay` in the receipt-comparison test looped Deal/Recycle forever under Manual (seats could empty Posts but never fill them); with fills mirrored the sampled policy fills and games complete.
- Bench smoke (Manual default, fallback-mid focus, `--games 2 --target-score 3 --seed 7 --allow-fail`): primary avg score -12.000 vs opponent 4.000, calibration (mid) -12.500 vs -1.333; gate1 FAIL as expected at this sample size with no trained model. No gate thresholds or artifacts were changed; win-gate numbers from Automatic-era runs remain stale and need re-baselining before trust (follow-up).
- Verification: `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` (48 test-target result lines, exit 0) all pass.
