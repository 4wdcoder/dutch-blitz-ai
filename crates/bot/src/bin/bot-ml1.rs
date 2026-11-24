//! Burn-model bot: loads a policy artifact and scores legal actions with it.

use clap::Parser;
use dutch_blitz_bot::{
    cli::Cli,
    ml1::{FallbackMode, Ml1Policy},
    run,
};

use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Debug, Parser)]
struct Ml1Cli {
    #[command(flatten)]
    shared: Cli,

    /// Directory containing a trained policy artifact (manifest.json + best.bpk).
    #[arg(long)]
    model_dir: Option<PathBuf>,

    /// Policy to use when the model cannot decide. Defaults to `mid`.
    ///
    /// Passing this flag explicitly also allows startup without a valid
    /// artifact; without it, a missing or incompatible artifact is an error.
    #[arg(long, value_enum)]
    fallback: Option<FallbackMode>,
}

fn main() -> ExitCode {
    let cli = Ml1Cli::parse();
    let fallback = cli.fallback.unwrap_or(FallbackMode::Mid);

    let policy = match Ml1Policy::new(cli.model_dir, fallback) {
        Ok(policy) => policy,
        Err(error) => {
            if cli.fallback.is_some() {
                eprintln!("warning: {error}; starting with explicit --fallback {fallback}");
                Ml1Policy::fallback_only(fallback)
            } else {
                eprintln!("error: {error}");
                eprintln!(
                    "hint: check --model-dir, or pass --fallback <mid|simple|none> to run without a model"
                );
                return ExitCode::FAILURE;
            }
        }
    };

    if let Err(error) = run(cli.shared, policy) {
        eprintln!("error: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
