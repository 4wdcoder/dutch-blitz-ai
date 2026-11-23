# 36: Add the mid policy module

**What to build:** Duplicate `policy::simple` into `policy::mid` in `crates/bot/src/policy.rs` and make it a little more effective without adding search. `mid::choose` keeps simple's single scan but (a) prefers post plays that empty a pile and trigger a Blitz refill, (b) prefers post plays whose exposed card is Dutch-playable, (c) when no Dutch play exists, performs a `blitz -> post` or post-emptying `post -> post` move before dealing, since both shed a -2 Blitz card. Add `MidPolicy` implementing `Policy`. Leave `simple` and `candidates` untouched.

**Blocked by:** none (35 committed).

**Status:** ready-for-agent

- [ ] `pub mod mid` duplicates simple's scan with the ordering above.
- [ ] `MidPolicy` delegates to `mid::choose`.
- [ ] Unit tests: blitz Dutch play still first; post-empty play preferred over a non-empty post play; chaining post preferred over a plain post; `blitz -> post` offload chosen when no Dutch play; post-emptying `post -> post` chosen when no blitz move; falls back to `deal_wood`/`recycle_hand`/`None` like simple.
- [ ] `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` pass.