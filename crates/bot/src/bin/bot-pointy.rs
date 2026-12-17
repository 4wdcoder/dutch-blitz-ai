//! Pointy bot: the `mid` policy plus endgame point farming. Once its Blitz
//! pile is down to `--pointy-threshold` cards (default 9) and every opponent
//! still has more, it farms Wood/Post Dutch plays — and hunts through its
//! Wood pile for more — instead of shedding Blitz cards; see
//! `dutch_blitz_bot::policy::pointy`.

use clap::Parser;
use dutch_blitz_bot::{
    cli::Cli,
    policy::{pointy, PointyPolicy},
    run,
};

use std::process::ExitCode;

#[derive(Debug, Parser)]
struct PointyCli {
    #[command(flatten)]
    shared: Cli,

    /// Endgame threshold: farm points instead of shedding Blitz cards once
    /// at most this many Blitz cards remain (1..=9, default 9).
    #[arg(
        long,
        default_value_t = pointy::DEFAULT_THRESHOLD,
        value_parser = clap::value_parser!(u8).range(1..=9)
    )]
    pointy_threshold: u8,
}

fn main() -> ExitCode {
    let cli = PointyCli::parse();
    let policy = match PointyPolicy::try_new(cli.pointy_threshold) {
        Ok(policy) => policy,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(error) = run(cli.shared, policy) {
        eprintln!("error: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
