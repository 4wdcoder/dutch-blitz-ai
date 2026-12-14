//! Reproducible comparison of latent widths 8, 16, and 32.
//!
//! Generates a tiny deterministic compact dataset from a recorded seed, trains
//! three short autoencoder runs, evaluates each on the same test split, and
//! writes a Markdown results table. No simulator or raw game data is needed.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use clap::Parser;
use dutch_blitz_ml::dataset::loader::{
    binary_target_len, numeric_target_len, Batcher, Sample, Split,
};
use dutch_blitz_ml::dataset::split::GameSplit;
use dutch_blitz_ml::dataset::store::{write_jsonl, DatasetManifest};
use dutch_blitz_ml::features::card_encoder::{CARD_COUNT, LOCATION_CLASSES};
use dutch_blitz_ml::model::autoencoder::{cpu_device, LossWeights};
use dutch_blitz_ml::train::{
    evaluate_detailed, train_autoencoder, Artifact, RunManifest, TrainingConfig,
};

#[derive(Parser, Debug)]
#[command(
    name = "latent-comparison",
    about = "Train/evaluate latent widths 8, 16, 32 and write a Markdown results table"
)]
struct Cli {
    /// Output Markdown path.
    #[arg(
        short = 'o',
        long,
        default_value = "docs/bot-ml1/latent-dim-comparison.md"
    )]
    out: PathBuf,

    /// Fixed seed for dataset generation, weight init, and batch shuffling.
    #[arg(long, default_value_t = 42)]
    seed: u64,

    /// Training epochs per run.
    #[arg(long, default_value_t = 3)]
    epochs: usize,

    /// Samples per optimizer step.
    #[arg(long, alias = "batch_size", default_value_t = 32)]
    batch_size: usize,
}

/// Small linear congruential generator so the dataset is reproducible without
/// pulling in a separate RNG dependency in this binary.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
}

fn sample(index: usize, seed: u64) -> Sample {
    let mut rng = Lcg(index as u64 * 7_919 + seed);
    let card_classes = (0..CARD_COUNT)
        .map(|_| (rng.next() % LOCATION_CLASSES as u64) as u8)
        .collect();
    let numeric = (0..numeric_target_len())
        .map(|_| (rng.next() % 1_001) as f32 / 1_000.0)
        .collect();
    let mut binary = (0..binary_target_len())
        .map(|_| {
            if rng.next().is_multiple_of(2) {
                1.0
            } else {
                0.0
            }
        })
        .collect::<Vec<_>>();
    // Keep the compact record self-consistent: exactly one active phase slot.
    for value in binary.iter_mut().skip(132).take(5) {
        *value = 0.0;
    }
    binary[132 + (rng.next() % 5) as usize] = 1.0;
    Sample {
        game_id: format!("game-{}", index / 4),
        state_version: index as u64,
        round: (rng.next() % 11) as u32,
        card_classes,
        numeric,
        binary,
    }
}

fn write_dataset(
    dir: &Path,
    counts: (usize, usize, usize),
    seed: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    fs::create_dir_all(dir)?;
    let (train, val, test) = counts;
    let samples = |n: usize| (0..n).map(|i| sample(i, seed)).collect::<Vec<_>>();
    write_jsonl(&dir.join("train.jsonl"), &samples(train))?;
    write_jsonl(&dir.join("val.jsonl"), &samples(val))?;
    write_jsonl(&dir.join("test.jsonl"), &samples(test))?;
    let split = GameSplit {
        train: (0..train).map(|i| format!("g{i}")).collect(),
        val: (0..val).map(|i| format!("v{i}")).collect(),
        test: (0..test).map(|i| format!("t{i}")).collect(),
    };
    let manifest = DatasetManifest::new(
        "latent-comparison-synthetic".to_owned(),
        seed,
        vec!["data/raw/g0.jsonl".to_owned()],
        &split,
        train,
        val,
        test,
        0,
        BTreeMap::new(),
        0,
        0,
    );
    fs::write(
        dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest)?,
    )?;
    Ok(())
}

fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::TempDir::new()?;
    let dataset = tmp.path().join("dataset");
    let counts = (256usize, 64usize, 64usize);
    write_dataset(&dataset, counts, cli.seed)?;

    let mut rows = Vec::new();
    let mut manifests = Vec::new();
    for latent_dim in [8usize, 16, 32] {
        let out = tmp.path().join(format!("z{latent_dim}"));
        let config = TrainingConfig {
            dataset: dataset.clone(),
            out: out.clone(),
            epochs: cli.epochs,
            batch_size: cli.batch_size,
            learning_rate: 0.02,
            latent_dim,
            seed: cli.seed,
            patience: Some(0),
        };
        train_autoencoder(&config)?;
        let artifact = Artifact::load(&out)?;
        let batcher = Batcher::from_dir(&dataset, Split::Test, cli.batch_size, cli.seed)?;
        let metrics = evaluate_detailed(
            &artifact.model,
            &batcher,
            &cpu_device(),
            &LossWeights::default(),
            0,
        )?;
        let record = metrics.overall;
        rows.push(format!(
            "| {latent_dim} | {:.4} | {:.4} | {:.4} | {:.4} | {:.4} | {:.4} | {:.4} | {} |",
            record.total,
            record.card,
            record.binary,
            record.numeric,
            record.card_top1_accuracy,
            record.binary_accuracy,
            record.numeric_mae,
            record.samples,
        ));
        let manifest: RunManifest =
            dutch_blitz_ml::train::read_manifest(&out.join("manifest.json"))?;
        manifests.push((latent_dim, manifest.best_validation.total));
    }

    let best = manifests
        .iter()
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(dim, loss)| format!("z={dim} (validation total {loss:.4})"))
        .unwrap_or_default();

    let markdown = render_markdown(cli.seed, cli.epochs, cli.batch_size, counts, &rows, &best);

    if let Some(parent) = cli.out.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&cli.out, markdown)?;
    eprintln!("wrote {}", cli.out.display());
    Ok(())
}

/// Render the reproducible results table. The recorded command line includes
/// every flag that affects the dataset, weights, and batch order.
fn render_markdown(
    seed: u64,
    epochs: usize,
    batch_size: usize,
    counts: (usize, usize, usize),
    rows: &[String],
    best: &str,
) -> String {
    format!(
        "# Latent dimension comparison (bot-ml1)\n\n\
         Generated by `cargo run -q -p dutch-blitz-ml --bin latent-comparison -- \
         --out docs/bot-ml1/latent-dim-comparison.md --seed {seed} --epochs {epochs} \
         --batch-size {batch_size}`.\n\n\
         - Seed: **{seed}** (dataset generation, weight init, and batch shuffling).\n\
         - Dataset: deterministic synthetic compact shards written at runtime with \
         seed {seed}: {} train / {} val / {} test records, rounds 0–10, \
         {} cards × {} location classes, 137 binary + 88 numeric features.\n\
         - Architecture: `3745 → 256 → 64 → z → 64 → 256 → 3745`, Adam lr 0.02, \
         {epochs} epochs, batch size {batch_size}, no early stopping.\n\
         - Losses are reconstruction metrics only; lower is better, accuracy/MAE \
         are diagnostic. These are not strategic-strength results.\n\n\
         | Latent dim | Total loss | Card loss | Binary loss | Numeric loss | Card top-1 | Binary acc | Numeric MAE | Test samples |\n\
         |---:|---:|---:|---:|---:|---:|---:|---:|---:|\n\
         {}\n\n\
         Lowest best-validation total: **{best}**. On this tiny synthetic dataset the \
         differences are small; the table is a reproducibility smoke check, not a \
         model-selection result. Re-run with the recorded seed to reproduce exactly.\n",
        counts.0,
        counts.1,
        counts.2,
        CARD_COUNT,
        LOCATION_CLASSES,
        rows.join("\n"),
    )
}

fn main() {
    if let Err(err) = run(Cli::parse()) {
        eprintln!("latent-comparison failed: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dutch_blitz_ml::dataset::store::read_jsonl;

    #[test]
    fn seed_controls_dataset_generation_and_doc_header() {
        let a = tempfile::TempDir::new().unwrap();
        let b = tempfile::TempDir::new().unwrap();
        let counts = (8usize, 4usize, 4usize);
        write_dataset(a.path(), counts, 42).unwrap();
        write_dataset(b.path(), counts, 43).unwrap();

        let a_test = read_jsonl(&a.path().join("test.jsonl")).unwrap();
        let b_test = read_jsonl(&b.path().join("test.jsonl")).unwrap();
        assert_ne!(
            a_test, b_test,
            "different seeds must generate different data"
        );

        let a_manifest: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(a.path().join("manifest.json")).unwrap())
                .unwrap();
        let b_manifest: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(b.path().join("manifest.json")).unwrap())
                .unwrap();
        assert_eq!(a_manifest["split_seed"], 42);
        assert_eq!(b_manifest["split_seed"], 43);

        let rows = vec!["| 8 | 1.0 | 2.0 | 3.0 | 4.0 | 5.0 | 6.0 | 7.0 | 8 |".to_owned()];
        let doc = render_markdown(43, 3, 32, counts, &rows, "z=8 (x)");
        assert!(doc.contains("Seed: **43**"));
        assert!(doc.contains("seed 43"));
        assert!(doc.contains("--seed 43 --epochs 3 --batch-size 32"));
        assert!(doc.contains(&rows[0]));
    }
}
