//! Compare a supervised policy artifact with a self-play fine-tuned one (ticket 14).
//!
//! This runs the ticket-13 harness unchanged for both checkpoints and both spec
//! gates, then reports deltas and an **advisory** promotion verdict. It never
//! copies, replaces, or deletes either artifact. The shipped baseline must be
//! promoted manually after a human reviews the report.
//!
//! ```text
//! cargo run -p dutch-blitz-bot --bin bench-compare -- \
//!   --supervised artifacts/policy-smoke-001 \
//!   --rl artifacts/policy-rl-smoke-001 \
//!   --games-simple 100 --games-mid 200 --out data/bench/compare
//! ```

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use dutch_blitz_bot::bench::{self, BenchSettings};
use dutch_blitz_bot::ml1::FallbackMode;
use dutch_blitz_ml::train::selfplay::RL_TRAJECTORIES_FILE;

#[derive(Debug, Parser)]
#[command(
    name = "bench-compare",
    about = "Compare supervised and self-play RL checkpoints on both spec gates"
)]
struct CompareCli {
    /// Supervised policy artifact directory.
    #[arg(long, value_name = "DIR")]
    supervised: PathBuf,

    /// Self-play fine-tuned policy artifact directory.
    #[arg(long, value_name = "DIR")]
    rl: PathBuf,

    /// Seeded games for gate 1 (versus simple).
    #[arg(long, default_value_t = 100)]
    games_simple: u32,

    /// Seeded games for gate 2 (versus mid).
    #[arg(long, default_value_t = 200)]
    games_mid: u32,

    /// Winning cumulative score for every game.
    #[arg(long, default_value_t = 75)]
    target_score: u32,

    /// Base seed; game `i` uses `seed + i`.
    #[arg(long, default_value_t = 42)]
    seed: u64,

    /// Fallback policy if a model is missing or cannot decide.
    #[arg(long, value_enum, default_value = "mid")]
    fallback: FallbackMode,

    /// Directory that receives comparison.json / comparison.md and per-run bench reports.
    #[arg(long, alias = "output", default_value = "data/bench/compare")]
    out: PathBuf,

    /// Abort a game after this many submitted actions.
    #[arg(long, default_value_t = BenchSettings::DEFAULT_MAX_STEPS_PER_GAME)]
    max_steps: u64,

    /// Abort a game after this many start barriers.
    #[arg(long, default_value_t = BenchSettings::DEFAULT_MAX_ROUNDS_PER_GAME)]
    max_rounds: u32,

    /// Abort a game after this many polls with no submitted action.
    #[arg(long, default_value_t = BenchSettings::DEFAULT_MAX_IDLE_POLLS)]
    max_idle_polls: u32,
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = CompareCli::parse();
    // Guard against pointing --rl at the source: comparing a file with itself
    // can only produce a meaningless verdict.
    let supervised = match std::fs::canonicalize(&cli.supervised) {
        Ok(path) => path,
        Err(error) => {
            eprintln!(
                "error: supervised artifact {}: {error}",
                cli.supervised.display()
            );
            return ExitCode::FAILURE;
        }
    };
    let rl = match std::fs::canonicalize(&cli.rl) {
        Ok(path) => path,
        Err(error) => {
            eprintln!("error: RL artifact {}: {error}", cli.rl.display());
            return ExitCode::FAILURE;
        }
    };
    if supervised == rl {
        eprintln!("error: --supervised and --rl resolve to the same directory");
        return ExitCode::FAILURE;
    }

    let limits = |settings: BenchSettings| {
        settings.with_limits(cli.max_steps, cli.max_rounds, cli.max_idle_polls)
    };
    let report = match bench::run_checkpoint_comparison(
        Some(&supervised),
        Some(&rl),
        limits(BenchSettings::new(
            cli.games_simple,
            cli.target_score,
            cli.seed,
        )),
        limits(BenchSettings::new(
            cli.games_mid,
            cli.target_score,
            cli.seed,
        )),
        cli.fallback,
    )
    .await
    {
        Ok(report) => report,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    };

    match bench::write_comparison_report(&cli.out, &report) {
        Ok((json, md)) => eprintln!("wrote {} and {}", json.display(), md.display()),
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    }
    eprint!("{}", bench::render_comparison_markdown(&report));
    if !rl.join(RL_TRAJECTORIES_FILE).is_file() {
        eprintln!(
            "warning: {} has no {}; it may not be a ticket-14 RL artifact",
            rl.display(),
            RL_TRAJECTORIES_FILE
        );
    }
    eprintln!("no artifact was replaced; promote manually if the verdict allows it");
    ExitCode::SUCCESS
}
