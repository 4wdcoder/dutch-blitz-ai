# 27: Add the template bot with a model policy hook

**What to build:** A `Policy` trait in `crates/bot` with `fn choose(&mut self, obs: &Observation) -> Option<GameAction>`, where `Observation` carries the player ID, the public view, and the client-computed candidate actions. `bot-template` constructs a `NoopPolicy` that returns `None`; the runner falls back to the simple policy so the game keeps moving. The model call site is a single clearly marked function that a future implementation replaces, with a comment showing the intended inference call.

**Blocked by:** 25: Implement the simple sequential bot policy.

**Status:** ready-for-agent

- [ ] `Policy` trait and `Observation`/`Candidate` types live in `crates/bot::policy`.
- [ ] `NoopPolicy` implements `Policy` and returns `None` for every observation.
- [ ] `bot-template` uses `NoopPolicy` and otherwise behaves identically to `bot-simple`.
- [ ] The runner calls `policy.choose(obs)` once per step and falls back to `simple::choose` on `None`.
- [ ] A unit test constructs a custom `Policy` that returns a canned action and asserts it is submitted.
- [ ] Formatting, lint, and workspace tests pass.
