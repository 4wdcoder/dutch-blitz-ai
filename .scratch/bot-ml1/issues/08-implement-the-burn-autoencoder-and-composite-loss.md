# 08: Implement the Burn autoencoder and composite loss

**What to build:** A fully connected Burn autoencoder for schema v1 with separately callable
`encode`, `decode`, and `forward` operations, plus the composite reconstruction loss split by
feature group.

**Blocked by:** 05: Encode player, Dutch, and context features; 07: Add the compact dataset
loader and batcher.

**Status:** done

- [x] `AutoencoderConfig` validates input dimension, latent dimension, and hidden sizes; the
      default is 256 → 64 → 16 → 64 → 256 with ReLU activations.
- [x] `encode` returns the latent tensor, `decode` accepts a latent tensor, and `forward`
      returns the reconstructed dense vector.
- [x] The output is split by schema offsets into card logits shaped `[batch, 160, 22]`,
      binary logits, and numeric outputs.
- [x] The loss combines categorical cross-entropy over each card's location, binary
      cross-entropy with logits over indicator features, and mean squared error over numeric
      features; group weights default to equal and the breakdown is returned.
- [x] The CPU autodiff device is `Device::flex().autodiff()` (Burn 0.22 deprecates
      `Device::ndarray()` / NdArray); no GPU backend is configured.
- [x] Tests cover forward/encode/decode shapes, finite loss, non-zero gradients, and a tiny
      synthetic overfit run where the loss decreases.
- [x] The encoder can be called and tested independently of the decoder.

## Comments

### Implementation notes

- Implemented everything in `crates/ml/src/model/autoencoder.rs`; no changes to the simulator,
  dataset builder, ticket-07 loader, or the feature schema were required.
- Public API: `AutoencoderConfig` (+ `AutoencoderConfigError`), `Autoencoder`, `Encoder`,
  `Decoder`, `OutputGroups` / `split_output` / `group_widths`, `LossWeights`, `LossBreakdown` /
  `composite_loss`, and `cpu_device` / `autodiff_cpu_device` (+ the `CpuAutodiffDevice` alias).
- Default architecture: `3745 → 256 → 64 → 16 (latent) → 64 → 256 → 3745`. ReLU follows each
  hidden layer; the latent projection and output layer are linear. `hidden_sizes` is the full
  mirror-symmetric sequence with its centre equal to `latent_dim`; `new`/`validate`
  enforce positivity, odd length, centre match, and symmetry. Config is `Clone` + serde
  serializable (not `Copy`, because hidden sizes are a `Vec<usize>`).
- `encode(x: [B, 3745]) -> [B, 16]`, `decode(z: [B, 16]) -> [B, 3745]`, and `forward` composes
  them. `Encoder` and `Decoder` are public modules with their own `forward`, so the encoder is
  independently constructible and testable.
- `split_output` yields `card_logits: [B, 160, 22]`, `binary_logits: [B, 137]`, and
  `numeric: [B, 88]`. Widths come from `CARD_COUNT * LOCATION_CLASSES`, `CARD_DIM`,
  `FeatureSchema::V1_INPUT_DIM`, and the `noncard_is_binary()` mask; binary/numeric columns are
  selected by absolute dense-vector offsets, so no magic group sizes appear in the logic.
- `composite_loss` uses Burn's `CrossEntropyLoss` (logits) on the flattened `[B*160, 22]`
  card logits, `BinaryCrossEntropyLossConfig::with_logits(true)` on binary targets, and
  `MseLoss` with mean reduction on numeric targets. Each group is a mean over its own elements;
  `LossWeights` defaults to 1.0/1.0/1.0 and `LossBreakdown` returns `total`, `card`, `binary`,
  and `numeric` as tensors plus `*_scalar()` helpers.
- Backend note: Burn 0.22.1 no longer has an `Autodiff<NdArray>` backend *type* — the backend is
  selected through `Device` (tensors are no longer generic over it). Also `Device::ndarray()`
  is deprecated in 0.22. The CPU-with-autodiff equivalent is therefore `cpu_device() =
  Device::flex().autodiff()` (pure Rust, no GPU), matching the existing smoke test. The
  `CpuAutodiffDevice` alias names that device type for callers that want a named type.
- Tests added in-module: config defaults/validation/serde, encode/decode/forward shapes,
  encoder-only usage, schema-derived output shapes, finite loss + weight application,
  non-zero parameter gradients (via a `ModuleVisitor` gradient probe), and a 30-step Adam
  synthetic overfit demonstrating decreasing loss.
- Verification: `cargo fmt --all --check`, `cargo clippy -p dutch-blitz-ml --all-targets --
  -D warnings`, and `cargo test -p dutch-blitz-ml` all pass (52 tests).

### Rusty-reviewer follow-ups

- Removed every `expect()` on configuration validation: `AutoencoderConfig::init`,
  `Encoder::new`, `Decoder::new`, and `Autoencoder::new` now return
  `Result<_, AutoencoderConfigError>` with `# Errors` docs, so library callers cannot panic on
  invalid configurations. The redundant `try_init` / `try_new` aliases were consolidated away;
  use `Autoencoder::new(&config, &device)?` or `config.init(&device)?`.
- Renamed the misleading `CpuBackend` type alias to `CpuAutodiffDevice` and re-documented it as
  the `Device` returned by `cpu_device() = Device::flex().autodiff()`. The ticket checklist line
  now states the actual backend instead of the deprecated `NdArray`/`Autodiff` wording.
- Added a test asserting all four constructors reject the same invalid config.
