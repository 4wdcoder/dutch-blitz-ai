# bot-pointy — endgame point-farming variant of bot-mid

**Status:** ready-for-agent

## Goal

Replace the `bot-template` binary with `bot-pointy`: a bot that plays exactly
like `bot-mid` (`policy::mid`), except in the endgame, when it is close to
emptying its own Blitz pile but every opponent still has more Blitz cards.
Then it stops shedding Blitz cards and instead farms points by playing
Wood/Post cards to the Dutch piles (hunting through the Wood pile if needed),
delaying the end of the round while it is safe to do so. Whether the round
ends with the bot at `-2` per remaining Blitz card or blitzed-out at 0, each
farmed card is worth +1 with no Blitz penalty risk while every opponent is
still strictly behind it.

## Decisions

- `bot-template` is replaced, not kept: binary, `NoopPolicy`, and
  `model_decision` are deleted; `bot-pointy` takes their place.
- Outside the endgame condition below, pointy is byte-for-byte `mid`
  (`mid::choose`), including its Blitz-first Dutch order, empty-first Post
  ordering, Blitz offloads before dealing, and last-resort move.
- Endgame condition (all must hold, from the public view only):
  - game is `InProgress` and the acting player is found;
  - `1 <= my blitz_count <= N` (threshold inclusive);
  - there is at least one opponent, and **every** opponent's `blitz_count`
    is strictly greater than mine. A tie for lowest, or any opponent at or
    below my count, turns pointy mode off and plain `mid` resumes.
- While the condition holds, pointy **never sheds a Blitz card**. In order:
  1. Wood → Dutch, if the Wood top is Dutch-playable.
  2. Post → Dutch in index order. Which piles count as farming depends on
     the server's refill mode (`view.post_refill`, dutch-blitz-server
     ticket 40; Manual is the new default): in Automatic mode only piles
     of length > 1, because the server refill sheds a Blitz card; in
     Manual mode any length, because emptying a pile leaves it empty and
     does not touch Blitz. Either way pointy never *fills* a Post from
     Blitz here — filling is a Blitz-shedding action, reached only via
     the fallback below. (This is the "don't fill the post from the
     blitz" rule: Wood and Post plays come first, ahead of any fill.)
  3. Hunt for a farmed card: `DealWood` if `hand_count > 0`, else
     `RecycleHand` if `wood_count > 0`. This deliberately outranks every
     Blitz-shedding action, and returns `Some` action rather than `None`
     so the runner's simple-policy fallback cannot shed Blitz instead.
  4. Fallback: plain `mid::choose`. Only here may Blitz be shed in the
     endgame — Blitz → Dutch, Blitz → Post offloads, Post fills from
     Blitz (Manual mode) or emptying Post plays (Automatic refill), and
     the last-resort move all become available again, in mid's order.
- The threshold `N` defaults to **5** and is settable to any value in
  **1..=9** on the `bot-pointy` binary only (no shared-`Cli` flag, no bench
  support). Values outside 1..=9 are rejected, not clamped.
- Buried Post cards are never read (issue 38 invariant): farming decisions
  use only Post tops/lengths, the Wood top, pile counts, and public
  `blitz_count`s.

## Non-goals

- Keeping `bot-template`, `NoopPolicy`, or the `model_decision` hook.
- Bench-harness support (`OpponentKind`/`PolicyLabel`, N sweeps) — the flag
  is binary-only for now; a follow-up ticket can add bench seating.
- Changing `simple`, `mid`, `candidates`, the runner, or its
  fallback-to-simple-on-`None` behaviour.
- Idling/waiting in the endgame: pointy always submits the hunt or fallback
  action instead of returning `None` while a move exists.
- Reading buried Post cards to plan farm chains.

## Tickets

- `issues/01-add-the-pointy-policy-module.md` — `policy::pointy` +
  `PointyPolicy` (threshold-validating constructor, default 5) + unit tests.
  Blocked by dutch-blitz-server ticket 40 (manual post refill default +
  `view.post_refill`), which makes the farm set mode-aware.
- `issues/02-replace-bot-template-with-bot-pointy.md` — `bot-pointy` binary
  with `--pointy-threshold`, template/Noop removal, docs, integration test.
  Blocked by 01.

## Examples

- Me at 3 Blitz, opponents at 5/7/9, Wood top playable, Blitz top playable:
  pointy plays Wood → Dutch (mid would play Blitz → Dutch).
- Me at 3, opponents at 5/7/9, only a single-card Post is Dutch-playable,
  hand non-empty: in Manual mode pointy plays the Post (no refill, no
  shed); in Automatic mode it deals Wood to hunt instead (playing the
  Post would refill from Blitz), falling back to mid only once the hunt
  is exhausted.
- Me at 3, one opponent also at 3: condition fails, pointy == mid exactly.
- Me at 6 with `N = 5`: pointy == mid exactly, regardless of opponents.
