//! Ticket 18: the collector writes zstd-compressed game files plus a manifest
//! recording the compression and per-game end summaries, with no record-field
//! changes (the decompressed lines are the same JSONL the plain collector
//! wrote; the hidden-id leak unit test in the binary covers record content).
//!
//! Ticket 19 note: this harness pins `--format v0` explicitly so it keeps
//! guarding the exact ticket-18 writer→reader contract (v0 lines, summary
//! counts equal to decompressed line counts). The v1 default format is
//! covered by `collect_format.rs`.

use std::fs;
use std::io::{BufRead, BufReader};
use std::process::Command;

use serde_json::Value;
use tempfile::TempDir;

fn read_zstd_lines(path: &std::path::Path) -> Vec<Value> {
    let file = fs::File::open(path).expect("open compressed game");
    let decoder = zstd::stream::read::Decoder::new(file).expect("zstd decoder");
    BufReader::new(decoder)
        .lines()
        .map(|line| {
            let line = line.expect("decompressed line");
            serde_json::from_str(&line).expect("decompressed line is JSON")
        })
        .collect()
}

fn run_collector(out: &std::path::Path) {
    let output = Command::new(env!("CARGO_BIN_EXE_collect"))
        .args([
            "--out",
            out.to_str().unwrap(),
            "--games",
            "2",
            "--seed",
            "12345",
            "--target-score",
            "10",
            "--players",
            "2",
            "--policy-mix",
            "simple,mid",
            "--format",
            "v0",
        ])
        .output()
        .expect("run collector binary");
    assert!(
        output.status.success(),
        "collector failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn collector_writes_zstd_games_with_summaries_in_manifest() {
    let tmp = TempDir::new().unwrap();
    let out = tmp.path().join("raw");
    run_collector(&out);

    // Compressed names only; no plain game files.
    assert!(out.join("12345-0.jsonl.zst").is_file());
    assert!(out.join("12345-1.jsonl.zst").is_file());
    assert!(!out.join("12345-0.jsonl").exists());
    assert!(!out.join("12345-1.jsonl").exists());

    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(out.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["seed"], 12345);
    assert_eq!(manifest["games"], 2);
    assert_eq!(manifest["compression"]["format"], "zstd");
    assert_eq!(manifest["compression"]["extension"], ".jsonl.zst");
    assert_eq!(manifest["compression"]["level"], 10);
    assert_eq!(
        manifest["format_version"], 0,
        "--format v0 recorded in manifest"
    );

    let summaries = manifest["game_summaries"]
        .as_array()
        .expect("game_summaries array");
    assert_eq!(summaries.len(), 2);

    let manifest_records = manifest["records"].as_u64().expect("records total");
    let mut summary_records = 0u64;
    for (index, summary) in summaries.iter().enumerate() {
        let file = summary["file"].as_str().expect("summary file");
        assert_eq!(file, format!("12345-{index}.jsonl.zst"));
        assert_eq!(summary["index"], index as u64);

        let lines = read_zstd_lines(&out.join(file));
        let records = summary["records"].as_u64().expect("summary records");
        assert_eq!(records as usize, lines.len(), "summary record count");
        summary_records += records;

        let end = lines.last().expect("game_end line");
        assert_eq!(end["kind"], "game_end");
        assert_eq!(summary["scores"], end["scores"]);
        assert_eq!(summary["winners"], end["winners"]);
        assert_eq!(summary["blitzer"], end["blitzer"]);

        let scores = summary["scores"].as_array().expect("scores");
        assert_eq!(scores.len(), 2, "two players");
        let winners = summary["winners"].as_array().expect("winners");
        assert!(!winners.is_empty(), "winner recorded");
        for winner in winners {
            assert!(
                scores.iter().any(|score| score["player_id"] == *winner),
                "winner must be a scored player"
            );
        }

        let max_step = lines
            .iter()
            .filter(|line| line["kind"] == "transition")
            .filter_map(|line| line["step"].as_u64())
            .max();
        assert_eq!(
            summary["steps"].as_u64(),
            max_step,
            "summary steps must be the highest transition step"
        );
    }
    assert_eq!(summary_records, manifest_records);
}

/// Round-1 item 8: writer→reader contract. The server's replay catalog
/// (public async `list_games`, which wraps the private `list_games_sync`,
/// plus `load_game`) must list and load the collector's real compressed
/// output, with listing fields matching the manifest summaries and the
/// decompressed terminal records. This tripwires field renames that serde
/// defaults would otherwise swallow silently.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn collector_output_drives_replay_catalog() {
    use dutch_blitz_server::replay::ReplayCatalog;

    let tmp = TempDir::new().unwrap();
    let out = tmp.path().join("collect-run");
    run_collector(&out);

    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(out.join("manifest.json")).unwrap()).unwrap();
    let summaries = manifest["game_summaries"]
        .as_array()
        .expect("game_summaries array")
        .clone();

    let catalog = ReplayCatalog::new(tmp.path());
    let games = catalog
        .list_games("collect-run")
        .await
        .expect("replay listing of collector output");
    assert_eq!(games.len(), 2);
    for (listing, summary) in games.iter().zip(&summaries) {
        let file = summary["file"].as_str().expect("summary file");
        assert_eq!(listing.file, file, "listing must echo the summary file");
        assert_eq!(
            listing.size,
            fs::metadata(out.join(file)).expect("game metadata").len(),
            "listing size must be the on-disk (.zst) size"
        );
        assert_eq!(
            listing.steps,
            summary["steps"].as_u64(),
            "listing steps must come from the manifest summary"
        );
        // Expected winner display: summary winners mapped through scores.
        let scores = summary["scores"].as_array().expect("summary scores");
        let expected_winner = summary["winners"]
            .as_array()
            .expect("summary winners")
            .iter()
            .map(|winner| {
                scores
                    .iter()
                    .find(|score| score["player_id"] == *winner)
                    .and_then(|score| score["name"].as_str())
                    .unwrap_or_else(|| winner.as_str().expect("winner id"))
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join(", ");
        assert_eq!(
            listing.winner.as_deref(),
            Some(expected_winner.as_str()),
            "listing winner must come from the manifest summary"
        );
    }

    let data = catalog
        .load_game("collect-run", 0)
        .await
        .expect("replay load of collector game");
    let lines = read_zstd_lines(&out.join("12345-0.jsonl.zst"));
    let end = lines.last().expect("game_end line");
    assert_eq!(end["kind"], "game_end");
    assert!(!data.frames.is_empty(), "loaded replay must contain frames");
    assert_eq!(
        data.frames.last().expect("final frame").event.kind,
        "game_ended"
    );
    assert_eq!(
        data.snapshot.game_id, end["game_id"],
        "loaded snapshot must be the collector game's first view"
    );
}
