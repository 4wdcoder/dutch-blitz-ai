# 11: Train the candidate-scoring policy

**What to build:** A supervised candidate-scoring policy. Each decision becomes a state
encoding plus one encoding per legal candidate action; the model scores every candidate and
is trained with listwise cross-entropy toward the action recorded from a mid-bot seat.

**Blocked by:** 06: Build the training dataset and game-level splits; 10: Evaluate
reconstruction, export latents, and persist artifacts.

**Status:** ready-for-agent

- [ ] A fixed-dimension candidate encoder covers action type, source type and index, card
      colour, card number, and target colour or target post, with explicit fields for
      card-less actions such as deal and recycle.
- [ ] Training samples come from raw collector records whose acting policy is `mid` (or the
      simple fallback when mid returned `None`), and only decisions whose chosen action is in
      the recorded candidate list are kept.
- [ ] The policy reuses the ticket 10 state encoder, optionally frozen, concatenates the
      latent representation with candidate features, and emits one logit per candidate.
- [ ] Loss is softmax cross-entropy over the candidate list; padding or empty candidate
      lists are rejected rather than scored.
- [ ] Splits are by game and match the autoencoder dataset splits; the same game never
      appears in train and validation.
- [ ] Metrics include top-1 accuracy, negative log-likelihood, per-action-type accuracy, and
      a random-choice baseline.
- [ ] A `train-policy` binary writes a policy artifact with its base-encoder reference,
      schema version, training config, and metrics.
- [ ] Tests cover deterministic candidate encoding, candidate-count variation, a short
      training smoke test, and artifact save/load.
