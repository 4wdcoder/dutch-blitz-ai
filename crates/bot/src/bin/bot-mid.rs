//! Mid-heuristic bot. Uses the `MidPolicy` (blitz offloads, post-empty preference).

use clap::Parser;
use dutch_blitz_bot::{cli::Cli, run};

use std::process::ExitCode;

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Err(error) = run(cli, dutch_blitz_bot::policy::MidPolicy) {
        eprintln!("error: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
