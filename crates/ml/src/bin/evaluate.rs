use std::path::PathBuf;

use clap::Parser;
use dutch_blitz_ml::dataset::loader::{Batcher, Split};
use dutch_blitz_ml::model::autoencoder::{cpu_device, LossWeights};
use dutch_blitz_ml::train::{
    evaluate_detailed, export_latents, read_manifest, summarize, write_eval_json, write_latent_csv,
    write_manifest_json, Artifact, EvalRecord, EVAL_FILE, LATENT_FILE, MANIFEST_FILE,
};

#[derive(Parser, Debug)]
#[command(
    name = "evaluate",
    about = "Evaluate a trained autoencoder on the test split and export artifacts"
)]
struct Cli {
    /// Existing ticket-09/10 run directory containing manifest.json and best.bpk.
    #[arg(
        short = 'r',
        long,
        value_name = "DIR",
        alias = "run",
        alias = "artifact-dir"
    )]
    run_dir: PathBuf,

    /// Dataset directory containing test.jsonl and manifest.json.
    ///
    /// Defaults to the dataset recorded in the run manifest.
    #[arg(short = 'd', long, value_name = "DIR")]
    dataset: Option<PathBuf>,

    /// Batch-order seed (defaults to the seed recorded in the run manifest).
    #[arg(long)]
    seed: Option<u64>,

    /// Samples per evaluation batch.
    #[arg(long, alias = "batch_size", default_value_t = 256)]
    batch_size: usize,

    /// Checkpoint filename inside the run directory.
    #[arg(long, default_value = "best.bpk")]
    checkpoint: String,
}

fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    let manifest_path = cli.run_dir.join(MANIFEST_FILE);
    let manifest = read_manifest(&manifest_path)?;
    let dataset = cli
        .dataset
        .clone()
        .unwrap_or_else(|| manifest.config.dataset.clone());
    if dataset.as_os_str().is_empty() {
        return Err("--dataset is required (the manifest has no recorded dataset)".into());
    }
    let seed = cli.seed.unwrap_or(manifest.config.seed);

    let artifact =
        Artifact::load_with_dataset_and_checkpoint(&cli.run_dir, &dataset, &cli.checkpoint)?;
    let batcher = Batcher::from_dir(&dataset, Split::Test, cli.batch_size, seed)?;
    if batcher.is_empty() {
        return Err(format!("test split is empty in {}", dataset.display()).into());
    }

    let device = cpu_device();
    let metrics = evaluate_detailed(
        &artifact.model,
        &batcher,
        &device,
        &LossWeights::default(),
        0,
    )?;
    let latents = export_latents(&artifact.model, &batcher, &device)?;
    let record = EvalRecord::new(&artifact, &artifact.checkpoint, metrics.clone());

    write_eval_json(&cli.run_dir.join(EVAL_FILE), &record)?;
    write_latent_csv(&cli.run_dir.join(LATENT_FILE), &latents)?;

    let mut manifest = artifact.manifest;
    manifest.test_metrics = Some(summarize(&metrics));
    write_manifest_json(&manifest_path, &manifest)?;

    eprintln!(
        "evaluated {} test samples from {} (run {}): total {:.6}, card {:.6}, binary {:.6}, numeric {:.6}, card top-1 {:.4}, binary acc {:.4}, numeric MAE {:.6}",
        metrics.overall.samples,
        dataset.display(),
        cli.run_dir.display(),
        metrics.overall.total,
        metrics.overall.card,
        metrics.overall.binary,
        metrics.overall.numeric,
        metrics.overall.card_top1_accuracy,
        metrics.overall.binary_accuracy,
        metrics.overall.numeric_mae,
    );
    Ok(())
}

fn main() {
    if let Err(err) = run(Cli::parse()) {
        eprintln!("evaluate failed: {err}");
        std::process::exit(1);
    }
}
