//! Seeded in-process benchmark of `bot-ml1` against `simple` or `mid` bots.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use dutch_blitz_bot::bench::{self, BenchSettings, OpponentKind};
use dutch_blitz_bot::ml1::{FallbackMode, Ml1Policy};

#[derive(Debug, Parser)]
#[command(
    name = "bench",
    about = "Benchmark bot-ml1 against three baseline bots"
)]
struct BenchCli {
    /// Baseline policy seated in seats 1-3.
    #[arg(long, value_enum, default_value = "simple")]
    opponent: OpponentKind,

    /// Number of seeded games in each series (primary and calibration).
    #[arg(long, default_value_t = 100)]
    games: u32,

    /// Winning cumulative score for every game.
    #[arg(long, default_value_t = 75)]
    target_score: u32,

    /// Base seed; game `i` uses `seed + i`.
    #[arg(long, default_value_t = 42)]
    seed: u64,

    /// Directory with a trained policy artifact (`manifest.json` + model file).
    #[arg(long)]
    model_dir: Option<PathBuf>,

    /// Policy to use when the model is missing or cannot decide.
    ///
    /// Passing this flag explicitly also permits benchmarking without an
    /// artifact; without it, a missing or incompatible model is an error.
    #[arg(long, value_enum)]
    fallback: Option<FallbackMode>,

    /// Directory that receives `bench.json` and `bench.md`.
    #[arg(long, alias = "output", default_value = "data/bench")]
    out: PathBuf,

    /// Write reports and exit successfully even when the requested gate fails.
    #[arg(long, alias = "no-gate")]
    allow_fail: bool,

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
    let cli = BenchCli::parse();
    let fallback = cli.fallback.unwrap_or(FallbackMode::Mid);

    let mut policy = match Ml1Policy::new(cli.model_dir.clone(), fallback) {
        Ok(policy) => policy,
        Err(error) => {
            if cli.fallback.is_some() {
                eprintln!("warning: {error}; benchmarking with explicit --fallback {fallback}");
                Ml1Policy::fallback_only(fallback)
            } else {
                eprintln!("error: {error}");
                eprintln!(
                    "hint: pass --model-dir <dir> with a trained artifact, or --fallback <mid|simple|none> to run without a model"
                );
                return ExitCode::FAILURE;
            }
        }
    };
    let model_loaded = policy.is_model_loaded();

    let settings = BenchSettings::new(cli.games, cli.target_score, cli.seed).with_limits(
        cli.max_steps,
        cli.max_rounds,
        cli.max_idle_polls,
    );

    let mut report =
        match bench::run_benchmark(&mut policy, cli.opponent, settings, model_loaded).await {
            Ok(report) => report,
            Err(error) => {
                eprintln!("error: {error}");
                return ExitCode::FAILURE;
            }
        };
    report.gate_overridden = !report.gate_passed && cli.allow_fail;

    match bench::write_report(&cli.out, &report) {
        Ok((json_path, md_path)) => {
            eprintln!("wrote {} and {}", json_path.display(), md_path.display());
        }
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    }

    eprint!("{}", bench::render_markdown(&report));
    if !report.gate_passed && !cli.allow_fail {
        eprintln!(
            "error: {} failed; rerun with --allow-fail for experimentation",
            report.gate.name
        );
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
