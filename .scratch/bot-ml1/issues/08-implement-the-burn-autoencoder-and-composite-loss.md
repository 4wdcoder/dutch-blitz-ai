# 08: Implement the Burn autoencoder and composite loss

**What to build:** A fully connected Burn autoencoder for schema v1 with separately callable
`encode`, `decode`, and `forward` operations, plus the composite reconstruction loss split by
feature group.

**Blocked by:** 05: Encode player, Dutch, and context features; 07: Add the compact dataset
loader and batcher.

**Status:** ready-for-agent

- [ ] `AutoencoderConfig` validates input dimension, latent dimension, and hidden sizes; the
      default is 256 → 64 → 16 → 64 → 256 with ReLU activations.
- [ ] `encode` returns the latent tensor, `decode` accepts a latent tensor, and `forward`
      returns the reconstructed dense vector.
- [ ] The output is split by schema offsets into card logits shaped `[batch, 160, 22]`,
      binary logits, and numeric outputs.
- [ ] The loss combines categorical cross-entropy over each card's location, binary
      cross-entropy with logits over indicator features, and mean squared error over numeric
      features; group weights default to equal and the breakdown is returned.
- [ ] A CPU backend alias uses `NdArray` with `Autodiff`; no GPU backend is configured.
- [ ] Tests cover forward/encode/decode shapes, finite loss, non-zero gradients, and a tiny
      synthetic overfit run where the loss decreases.
- [ ] The encoder can be called and tested independently of the decoder.
