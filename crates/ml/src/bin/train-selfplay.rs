//! Experimental self-play fine-tuning of a supervised policy (ticket 14).
//!
//! ```text
//! cargo run -p dutch-blitz-ml --bin train-selfplay -- \
//!   --source-artifact artifacts/policy-smoke-001 \
//!   --out artifacts/policy-rl-smoke-001 \
//!   --games 2 --updates 1 --target-score 5 --seed 7
//! ```
//!
//! The source artifact is read-only: `--out` must be a different, fresh
//! directory. Promotion to the shipped baseline is a manual step.

use std::path::PathBuf;

use clap::Parser;
use dutch_blitz_ml::train::selfplay::{train_selfplay, RewardConfig, SelfPlayConfig, ShapingMode};

/// Generous default stalls caps mirror the ticket-13 benchmark; all are CLI-overridable.
const DEFAULT_MAX_STEPS: u64 = 100_000;
const DEFAULT_MAX_ROUNDS: u32 = 1_000;
const DEFAULT_MAX_IDLE_POLLS: u32 = 2_000;

#[derive(Parser, Debug)]
#[command(
    name = "train-selfplay",
    about = "Fine-tune a supervised policy with experimental self-play policy gradient"
)]
struct Cli {
    /// Supervised policy artifact to start from (never overwritten).
    #[arg(long, value_name = "DIR", alias = "source", alias = "model-dir")]
    source_artifact: PathBuf,

    /// New output artifact directory; must not exist or be empty.
    #[arg(short = 'o', long, value_name = "DIR", alias = "output")]
    out: PathBuf,

    /// Number of self-play games played before the update pass.
    #[arg(long, default_value_t = 4)]
    games: u32,

    /// Adam update passes over the recorded decisions.
    #[arg(long, default_value_t = 1)]
    updates: usize,

    /// Decisions per optimizer step.
    #[arg(long, default_value_t = 32)]
    batch_size: usize,

    /// Adam learning rate.
    #[arg(long, alias = "lr", default_value_t = 1e-4)]
    learning_rate: f32,

    /// Softmax sampling temperature (higher = more random).
    #[arg(long, default_value_t = 1.0)]
    temperature: f32,

    /// Seed for deals, action sampling, and shuffling.
    #[arg(long, default_value_t = 42)]
    seed: u64,

    /// Winning cumulative score for every game.
    #[arg(long, default_value_t = 75)]
    target_score: u32,

    /// Also train the state encoder (default: keep it frozen).
    #[arg(long)]
    train_encoder: bool,

    /// Abort a game after this many submitted actions.
    #[arg(long, default_value_t = DEFAULT_MAX_STEPS)]
    max_steps: u64,

    /// Abort a game after this many start barriers.
    #[arg(long, default_value_t = DEFAULT_MAX_ROUNDS)]
    max_rounds: u32,

    /// Abort a game after this many polls with no submitted action.
    #[arg(long, default_value_t = DEFAULT_MAX_IDLE_POLLS)]
    max_idle_polls: u32,

    /// Optional shaping source: off, round_score, dutch_progress (default: off).
    #[arg(long, value_enum, default_value = "off")]
    shaping: ShapingMode,

    /// Shaping multiplier; the shaping term is clamped to [-1, 1].
    #[arg(long, default_value_t = 0.01)]
    shaping_weight: f32,

    /// Reward for a sole win.
    #[arg(long, default_value_t = 1.0)]
    reward_win: f32,

    /// Reward for a shared win.
    #[arg(long, default_value_t = 0.25)]
    reward_tie: f32,

    /// Reward for a loss or unfinished game.
    #[arg(long, default_value_t = -1.0)]
    reward_loss: f32,
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let config = SelfPlayConfig {
        source_artifact: cli.source_artifact,
        out: cli.out,
        games: cli.games,
        updates: cli.updates,
        batch_size: cli.batch_size,
        learning_rate: cli.learning_rate,
        temperature: cli.temperature,
        seed: cli.seed,
        target_score: cli.target_score,
        freeze_encoder: !cli.train_encoder,
        max_steps_per_game: cli.max_steps,
        max_rounds_per_game: cli.max_rounds,
        max_idle_polls: cli.max_idle_polls,
        reward: RewardConfig {
            win: cli.reward_win,
            tie: cli.reward_tie,
            loss: cli.reward_loss,
            shaping: cli.shaping,
            shaping_weight: cli.shaping_weight,
        },
    };

    match train_selfplay(&config).await {
        Ok(report) => {
            eprintln!(
                "{}: {} games, {} decisions, {} optimizer steps, baseline {:.6}, final loss {:.6}, source {} -> new artifact {}",
                report.algorithm,
                report.metrics.games,
                report.metrics.decisions,
                report.metrics.steps,
                report.metrics.baseline,
                report.metrics.final_loss,
                report.source_dir.display(),
                report.out_dir.display()
            );
            eprintln!("promotion is manual; the shipped baseline was not changed");
        }
        Err(error) => {
            eprintln!("train-selfplay failed: {error}");
            std::process::exit(1);
        }
    }
}
