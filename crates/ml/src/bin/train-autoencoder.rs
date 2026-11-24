use clap::Parser;
use dutch_blitz_ml::train::{train_autoencoder, TrainingConfig};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(
    name = "train-autoencoder",
    about = "Train the schema-v1 Burn autoencoder on compact dataset shards"
)]
struct Cli {
    /// Dataset directory containing train.jsonl, val.jsonl, and manifest.json.
    #[arg(long, value_name = "DIR")]
    dataset: PathBuf,

    /// Output run directory for checkpoints, metrics, and manifests.
    #[arg(
        short = 'o',
        long,
        value_name = "DIR",
        alias = "output",
        alias = "output-dir",
        alias = "outdir"
    )]
    out: PathBuf,

    /// Number of training epochs.
    #[arg(long, default_value_t = 50)]
    epochs: usize,

    /// Samples per optimizer step.
    #[arg(long, alias = "batch_size", default_value_t = 128)]
    batch_size: usize,

    /// Adam learning rate.
    #[arg(long, alias = "lr", default_value_t = 0.001)]
    learning_rate: f32,

    /// Latent vector width.
    #[arg(long, alias = "latent", default_value_t = 16)]
    latent_dim: usize,

    /// Seed for weight init and per-epoch shuffling.
    #[arg(long, default_value_t = 42)]
    seed: u64,

    /// Stop after this many non-improving epochs (0 disables early stopping).
    #[arg(long)]
    patience: Option<usize>,
}

fn main() {
    let cli = Cli::parse();
    let config = TrainingConfig {
        dataset: cli.dataset,
        out: cli.out,
        epochs: cli.epochs,
        batch_size: cli.batch_size,
        learning_rate: cli.learning_rate,
        latent_dim: cli.latent_dim,
        seed: cli.seed,
        patience: cli.patience,
    };

    match train_autoencoder(&config) {
        Ok(report) => {
            eprintln!(
                "dataset {} run {:}: {} epochs, best epoch {} (val total {:.6}), last val {:.6}",
                report.dataset_id,
                report.run_dir.display(),
                report.epochs_completed,
                report.best_epoch,
                report.best_val_total,
                report.last_validation.total
            );
        }
        Err(err) => {
            eprintln!("train-autoencoder failed: {err}");
            std::process::exit(1);
        }
    }
}
