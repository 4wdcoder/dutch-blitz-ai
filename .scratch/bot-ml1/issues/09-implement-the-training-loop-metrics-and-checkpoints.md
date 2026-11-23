# 09: Implement the training loop, metrics, and checkpoints

**What to build:** A `train-autoencoder` binary that trains the ticket 08 model on the ticket
07 loader with Adam, records per-epoch and per-group metrics, and writes Burn checkpoints.

**Blocked by:** 08: Implement the Burn autoencoder and composite loss.

**Status:** ready-for-agent

- [ ] CLI accepts dataset directory, output run directory, epochs, batch size, learning rate,
      latent dimension, seed, and optional early-stopping patience.
- [ ] Defaults are 50 epochs, batch size 128, Adam at 0.001, latent dimension 16, seed 42;
      all are overridable.
- [ ] Each epoch shuffles training data, runs forward/backward/optimizer steps, then measures
      validation loss without updating weights or collecting gradients.
- [ ] `metrics.jsonl` records epoch, train and validation total/card/binary/numeric losses,
      learning rate, duration, and sample counts.
- [ ] The run directory contains the last checkpoint, the best-validation checkpoint, the
      resolved config, the dataset id, and the feature schema version.
- [ ] A checkpoint can be reloaded and reproduces the same validation loss.
- [ ] A two-epoch smoke test runs on a tiny dataset and leaves inspectable artifacts; a full
      50-epoch run over at least 10,000 samples completes on CPU.
- [ ] Formatting, lint, and workspace tests pass.
