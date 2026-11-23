# 01: Add the ML crate and bot-ml1 scaffold

**What to build:** Add a `dutch-blitz-ml` workspace crate that will own feature extraction,
datasets, Burn models, and training tools. Bump the workspace MSRV to 1.95, add Burn 0.22
with the CPU-relevant features, and add a `bot-ml1` binary to `crates/bot` that uses the
existing runner and a new `Ml1Policy`. The policy delegates to the mid policy for now; model
loading arrives in ticket 12.

**Blocked by:** None.

**Status:** ready-for-agent

- [ ] `crates/ml` is a workspace member with `features`, `dataset`, `model`, and `train`
      library modules and no dependency on `dutch-blitz-bot` or `dutch-blitz-server`.
- [ ] `[workspace.package] rust-version = "1.95"` and a workspace `burn = "0.22"` entry with
      `ndarray`, `autodiff`, `train`, `store`, and `flex` enabled.
- [ ] `crates/ml` depends on `dutch-blitz-protocol`, `serde`, `serde_json`, `thiserror`, and
      `rand 0.9`; no unused dependencies.
- [ ] `crates/bot` depends on `dutch-blitz-ml` and defines a `bot-ml1` binary using the
      shared `Cli` plus a `--model-dir` option.
- [ ] `Ml1Policy` implements `Policy`, accepts a model directory, and currently returns
      `mid::choose(obs)`.
- [ ] A test or small smoke binary builds an `NdArray` tensor, runs a forward/backward pass,
      and asserts the gradient is finite, proving the Burn/backend combination works.
- [ ] `cargo fmt --check`, `cargo clippy --all-targets`, and `cargo test` pass.

## Comments

- Rusty-reviewer: Burn smoke test fixed (`Tensor<2>` annotation, `require_grad`). Workspace MSRV bumped to 1.95. Low: `rand` version alignment deferred.
