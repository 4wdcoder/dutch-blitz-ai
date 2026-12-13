//! Regenerates the committed fixture corpus under `crates/ml/tests/fixtures/`.
//!
//! Ticket 17, review finding 3: `rebuild_fixture.rs` byte-compares a rebuild
//! of this fixture against the committed expected shards, unconditionally in
//! every clone (no `data/` needed). This generator is the documented way to
//! produce — or intentionally regenerate — those bytes:
//!
//! ```sh
//! cargo test -p dutch-blitz-ml --test generate_fixture -- --ignored --nocapture
//! ```
//!
//! It writes:
//!
//! - `tests/fixtures/raw-run/*.jsonl` — a tiny synthetic raw run (6 games,
//!   5 transitions + a `game_end` each), shaped exactly like
//!   `crates/bot/src/bin/collect.rs` output.
//! - `tests/fixtures/expected/{train,val,test}.jsonl` + `manifest.json` — the
//!   production `build_dataset` output for seed 42 / id `fixture-001`.
//!
//! The input path is the workspace-relative-free form `tests/fixtures/raw-run`
//! (cargo runs integration tests with the package root as the working
//! directory), so `manifest.json`'s `source_files` are machine-independent
//! and the committed bytes rebuild byte-for-byte anywhere.

use dutch_blitz_ml::dataset::{build_dataset, BuildDatasetConfig};
use dutch_blitz_protocol::{DutchPilesView, GamePhase, PublicGameView};
use std::fs;
use std::path::{Path, PathBuf};

/// Relative to the package root (the test working directory).
const RAW_DIR: &str = "tests/fixtures/raw-run";

/// Relative to the package root; holds the committed expected bytes.
const EXPECTED_DIR: &str = "tests/fixtures/expected";

/// Games in the fixture corpus; 6 gives every split at least one whole game.
const GAMES: u32 = 6;

/// Transitions per game.
const STEPS: u64 = 5;

fn make_view(game_id: &str, state_version: u64) -> PublicGameView {
    PublicGameView {
        game_id: game_id.to_owned(),
        phase: GamePhase::Waiting,
        round: 0,
        target_score: 75,
        state_version,
        started_at: None,
        scores: vec![],
        dutch_piles: DutchPilesView::empty(),
        players: vec![],
        blitzer: None,
        winners: vec![],
    }
}

#[test]
#[ignore = "regenerates committed fixture bytes; run explicitly (see module docs)"]
fn regenerate_fixture_bytes() {
    let raw = Path::new(RAW_DIR);
    if raw.exists() {
        fs::remove_dir_all(raw).expect("clean raw-run");
    }
    fs::create_dir_all(raw).expect("create raw-run");

    for game in 1..=GAMES {
        let game_id = format!("fixture-game-{game:02}");
        let mut lines = Vec::new();
        for step in 1..=STEPS {
            lines.push(
                serde_json::json!({
                    "kind": "transition",
                    "game_id": game_id,
                    "seed": game as u64,
                    "round": 0,
                    "step": step,
                    "player_id": "p0",
                    "seat": 0,
                    "policy": "simple",
                    "observation_before": make_view(&game_id, step),
                    "candidates": [],
                    "chosen": {"type": "deal_wood"},
                    "accepted": true,
                    "observation_after": make_view(&game_id, step + 100)
                })
                .to_string(),
            );
        }
        lines.push(
            serde_json::json!({
                "kind": "game_end",
                "game_id": game_id,
                "seed": game as u64,
                "finished": true,
                "scores": [
                    {"player_id": "p0", "name": "Alice", "score": 75, "round_score": 0},
                    {"player_id": "p1", "name": "Bob", "score": 40, "round_score": 0},
                    {"player_id": "p2", "name": "Cara", "score": 30, "round_score": 0},
                    {"player_id": "p3", "name": "Dan", "score": 20, "round_score": 0}
                ],
                "winners": ["p0"],
                "blitzer": "p0"
            })
            .to_string(),
        );
        fs::write(
            raw.join(format!("game-{game:02}.jsonl")),
            lines.join("\n") + "\n",
        )
        .expect("write fixture raw file");
    }

    let expected = Path::new(EXPECTED_DIR);
    if expected.exists() {
        fs::remove_dir_all(expected).expect("clean expected");
    }
    let report = build_dataset(BuildDatasetConfig {
        inputs: vec![PathBuf::from(RAW_DIR)],
        output: expected.to_path_buf(),
        seed: 42,
        dataset_id: Some("fixture-001".into()),
    })
    .expect("fixture build through the production path");

    eprintln!(
        "regenerated {RAW_DIR} ({GAMES} games) and {EXPECTED_DIR}: \
         train={} val={} test={} excluded={} skipped={} duplicates={}",
        report.train_samples,
        report.val_samples,
        report.test_samples,
        report.excluded_records,
        report.skipped_games,
        report.duplicate_records,
    );
}
