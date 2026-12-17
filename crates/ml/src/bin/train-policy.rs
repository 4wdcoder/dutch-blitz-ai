use clap::Parser;
use dutch_blitz_ml::dataset::policy::TeacherSelection;
use dutch_blitz_ml::train::{train_policy, PolicyTrainConfig};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(
    name = "train-policy",
    about = "Train the supervised candidate-scoring policy from raw collector JSONL"
)]
struct Cli {
    /// Directory of raw collector `*.jsonl` files.
    #[arg(long, value_name = "DIR")]
    raw: PathBuf,

    /// Autoencoder dataset directory holding `manifest.json` with game splits.
    #[arg(long, value_name = "DIR")]
    dataset: PathBuf,

    /// Ticket-10 autoencoder artifact reused as the base encoder.
    #[arg(long, value_name = "DIR", alias = "base", alias = "base-artifact")]
    base_encoder: PathBuf,

    /// Output run directory for checkpoints, metrics, and the policy manifest.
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
    #[arg(long, default_value_t = 10)]
    epochs: usize,

    /// Number of decisions per optimizer step.
    #[arg(long, alias = "batch_size", default_value_t = 32)]
    batch_size: usize,

    /// Adam learning rate.
    #[arg(long, alias = "lr", default_value_t = 0.001)]
    learning_rate: f32,

    /// Seed for deterministic per-epoch shuffling.
    #[arg(long, default_value_t = 42)]
    seed: u64,

    /// Scoring-head hidden widths, comma-separated (default: 64).
    #[arg(
        long,
        alias = "head_hidden",
        default_value = "64",
        value_delimiter = ','
    )]
    head_hidden: Vec<usize>,

    /// Freeze the base encoder and train only the scoring head.
    #[arg(long)]
    freeze_encoder: bool,

    /// Stop after this many non-improving epochs (0 disables early stopping).
    #[arg(long)]
    patience: Option<usize>,

    /// Teacher seat policies whose recorded decisions become training samples.
    #[arg(
        long,
        default_value_t = TeacherSelection::Mixed,
        value_parser = clap::value_parser!(TeacherSelection)
    )]
    teacher: TeacherSelection,
}

fn main() {
    let cli = Cli::parse();
    let config = PolicyTrainConfig {
        raw: cli.raw,
        dataset: cli.dataset,
        base_encoder: cli.base_encoder,
        out: cli.out,
        epochs: cli.epochs,
        batch_size: cli.batch_size,
        learning_rate: cli.learning_rate,
        seed: cli.seed,
        head_hidden: cli.head_hidden,
        freeze_encoder: cli.freeze_encoder,
        patience: cli.patience,
        teacher: cli.teacher,
    };

    match train_policy(&config) {
        Ok(report) => {
            eprintln!(
                "dataset {} run {:}: {} decisions ({} train / {} val), {} epochs, best epoch {} (val NLL {:.6}), last val NLL {:.6}",
                report.dataset_id,
                report.run_dir.display(),
                report.train_samples + report.val_samples,
                report.train_samples,
                report.val_samples,
                report.epochs_completed,
                report.best_epoch,
                report.best_val_nll,
                report.last_val_nll
            );
        }
        Err(err) => {
            eprintln!("train-policy failed: {err}");
            std::process::exit(1);
        }
    }
}
