use clap::Parser;
use dutch_blitz_ml::dataset::{build_dataset, BuildDatasetConfig};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(
    name = "build-dataset",
    about = "Build compact training datasets from collector JSONL"
)]
struct Cli {
    /// Input files or directories (positional).
    #[arg(value_name = "INPUT")]
    inputs: Vec<PathBuf>,

    /// Input files or directories.
    #[arg(
        short = 'i',
        long = "input",
        alias = "inputs",
        alias = "input-dir",
        alias = "input-dirs",
        alias = "raw",
        alias = "raw-input"
    )]
    input: Vec<PathBuf>,

    /// Output directory.
    #[arg(
        short = 'o',
        long = "out",
        alias = "output",
        alias = "output-dir",
        alias = "outdir"
    )]
    out: PathBuf,

    /// Split seed.
    #[arg(
        long = "seed",
        alias = "split-seed",
        alias = "split_seed",
        default_value_t = 42
    )]
    seed: u64,

    /// Optional dataset id.
    #[arg(
        long = "dataset-id",
        alias = "dataset_id",
        alias = "datasetid",
        alias = "id"
    )]
    dataset_id: Option<String>,
}

fn main() {
    let cli = Cli::parse();
    let mut inputs = cli.inputs;
    inputs.extend(cli.input);
    if inputs.is_empty() {
        eprintln!("at least one input file or directory is required");
        std::process::exit(2);
    }

    let config = BuildDatasetConfig {
        inputs,
        output: cli.out,
        seed: cli.seed,
        dataset_id: cli.dataset_id,
    };

    match build_dataset(config) {
        Ok(report) => {
            eprintln!(
                "dataset {}: {} games (train {} / val {} / test {}), {} samples (train {} / val {} / test {}), excluded {}, skipped games {}, duplicates {}",
                report.dataset_id,
                report.game_count,
                report.train_games,
                report.val_games,
                report.test_games,
                report.total_samples,
                report.train_samples,
                report.val_samples,
                report.test_samples,
                report.excluded_records,
                report.skipped_games,
                report.duplicate_records
            );
        }
        Err(err) => {
            eprintln!("build-dataset failed: {err}");
            std::process::exit(1);
        }
    }
}
