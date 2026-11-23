//! ML bot. The model policy hook is filled in by later tickets.

use clap::Parser;
use dutch_blitz_bot::{cli::Cli, ml1::Ml1Policy, run};

use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Debug, Parser)]
struct Ml1Cli {
    #[command(flatten)]
    shared: Cli,

    /// Directory containing a trained model artifact.
    #[arg(long)]
    model_dir: Option<PathBuf>,
}

fn main() -> ExitCode {
    let cli = Ml1Cli::parse();
    let policy = Ml1Policy::new(cli.model_dir);
    if let Err(error) = run(cli.shared, policy) {
        eprintln!("error: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
