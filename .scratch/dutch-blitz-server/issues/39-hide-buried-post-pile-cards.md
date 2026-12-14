# 39: Hide buried Post Pile cards from the public view and logs

**What to build:** `build_view` currently serializes every card in every Post Pile. Buried Post
cards are hidden by the rules ("you immediately reveal a replacement", `RULES.MD:120`), so the public
view, the SSE stream, the monitor, replay, and every raw training log contain information no player
may see.

**Blocked by:** None. Lower priority than issue 38, which fixes the same leak on the bot side.

**Status:** wontfix

## Comments

- 2026-12-14: Cancelled as permanently deferred by owner decision. The bot-side leak was fixed in
  ticket 38; full Post Pile contents in the public view remain the documented intended behavior
  (DESIGN.md §5.5; bot-ml1 ticket 03). Bots must not use buried-card information (ticket 38), but the
  protocol/visibility change in this ticket will not be pursued.

## Why this needs a decision, not just a patch

This was previously resolved the other way and is documented as intended:

- `DESIGN.md` §5.5 lists "every player's Post Piles, with all cards" under public information and
  hides only hands, Blitz cards below the top, and Wood cards below the top.
- `.scratch/bot-ml1/issues/03-ingest-and-validate-game-snapshots.md` open question 5 explicitly
  concluded full Post Pile contents are "genuinely public" and retained for later use.
- `crates/ml/src/features/card_encoder.rs` encodes only Post tops and leaves buried cards at
  location class 0, so the **schema-v1 model inputs are already clean**. The leak is in the wire view
  and the logs, not in the autoencoder features.

So this ticket reverses a recorded decision. It needs a DESIGN §5.5 update and a rules check.

## Where

- `crates/server/src/game.rs:1773-1776` — `post_piles: pile.iter().map(public_card).collect()`.
- Public DTO: `crates/protocol/src/lib.rs` (`PlayerView.post_piles: Vec<Vec<PublicCard>>`).
- Consumers: monitor/replay viewer, `crates/server/src/replay.rs`, `crates/ml/src/dataset/policy.rs`
  (`observation_before` → `StateEncoder`).
- Validation: `crates/ml/src/features/validation.rs:300-320` checks pile count and that the last card
  is the exposed top; it deliberately excludes buried cards from the duplicate-visible check.

## Options

1. **Truncate the DTO** to `post_piles[i] = [top] | []` and keep full stacks only in hidden server
   state. Cleanest contract, but it is a breaking protocol change for every client, and own-pile
   depth must be preserved separately (issue 38's Post-move rule uses `len`).
2. **Keep the DTO shape, sanitize the broadcast/logging view**, and stop sending buried cards.
   Cheaper for clients, but the type still invites the mistake.
3. **Keep full stacks** and document the visibility. Status quo; does not fix the leak.

Recommend option 1 with a DESIGN §5.5 rewrite, a `PlayerView` field documenting "one card = the
exposed top only", and a separate `post_counts` for own-pile depth.

## Acceptance criteria

- [ ] Public views never serialize a buried Post card; a test builds a multi-card Post Pile and
      asserts only the top appears in the serialized view and in a collector log.
- [ ] Hidden server state still holds the full stack; refill/reveal behavior and rule legality are
      unchanged (`crates/server/src/game.rs:1061-1088`).
- [ ] The collector's debug hidden-id leak test covers buried Post cards, not only hidden Blitz ids.
- [ ] Own-pile depth stays available to the acting player (needed by issue 38).
- [ ] `DESIGN.md` §5.5 and the bot-ml1 ticket 03 decision are updated to match.
- [ ] Replay and monitor render a Post Pile as a single card without layout regressions.
- [ ] `crates/ml` schema v1 output is unchanged for existing fixtures (buried cards were already
      class 0).

## Comments

- Filed originally as issue 38. Renumbered and deferred when 38 was repurposed for the bot-side fix,
  which delivers most of the practical benefit without the protocol change.
