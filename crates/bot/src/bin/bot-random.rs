//! Random bot: chooses uniformly among candidate actions.

use clap::Parser;
use dutch_blitz_bot::{cli::Cli, policy::RandomPolicy, run};

use std::process::ExitCode;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let seed = cli.seed.unwrap_or_else(rand::random);
    if let Err(error) = run(cli, RandomPolicy::new(seed)) {
        eprintln!("error: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
