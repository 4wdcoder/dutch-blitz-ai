# 33: Render expected lifecycle states as states, not errors

**What to build:** `SERVER error round_over` becomes `SERVER: round_over`, and the same for `game_finished`. These are expected lifecycle states, not failures. Every other error code keeps the `SERVER: error <code>` form. The `SERVER` keyword gains a colon on all summary forms. Reuse the `error_code` helper added in ticket 31.

**Blocked by:** 31: Bots continue into the next round.

**Status:** ready-for-agent

- [ ] `render::server_outcome_string` renders `round_over` and `game_finished` as `SERVER: <code>` with no `error`.
- [ ] All other HTTP/parse/transport failures keep `SERVER: error <code>`.
- [ ] Applied/no-op lines become `SERVER: applied ...` / `SERVER: no-op ...`.
- [ ] Unit tests cover `round_over`, `game_finished`, a non-lifecycle 409 code, and `parse_error`.
- [ ] README's server-summary sentence lists the expected-state form.
- [ ] `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` pass.