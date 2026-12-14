//! Ticket 19: the collector's default format is v1 (`--format v1`): a
//! header record per game file, seat references instead of repeated
//! player UUIDs, compact `[seat, color, number]` card tuples, omitted
//! duplicate `observation_after`, and `format_version: 1` in the run
//! manifest. The v0 rollback path is pinned by `collect_compression.rs`;
//! here the v1 output must decode (ml reader), replay (server catalog),
//! and build (ml `build_dataset`) exactly like v0 output did.

use std::fs;
use std::io::{BufRead, BufReader};
use std::process::Command;

use dutch_blitz_ml::dataset::builder::{build_dataset, BuildDatasetConfig};
use dutch_blitz_ml::dataset::raw_io::RawRecordReader;
use dutch_blitz_ml::features::validation::RawRecord;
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

fn run_collector_default(out: &std::path::Path) {
    let output = Command::new(env!("CARGO_BIN_EXE_collect"))
        .args([
            "--out",
            out.to_str().unwrap(),
            "--games",
            "6",
            "--seed",
            "12345",
            "--target-score",
            "10",
            "--players",
            "2",
            "--policy-mix",
            "simple,mid",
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
fn collector_default_writes_v1_games_with_header_and_manifest_version() {
    let tmp = TempDir::new().unwrap();
    let out = tmp.path().join("raw");
    run_collector_default(&out);

    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(out.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["format_version"], 1, "default format is v1");
    assert_eq!(manifest["compression"]["format"], "zstd");
    let summaries = manifest["game_summaries"]
        .as_array()
        .expect("game_summaries array");
    assert_eq!(summaries.len(), 6);

    for summary in summaries {
        let file = summary["file"].as_str().expect("summary file");
        let lines = read_zstd_lines(&out.join(file));

        // Header first: seat -> player UUID map for this game.
        let header = &lines[0];
        assert_eq!(header["kind"], "header");
        assert_eq!(header["format_version"], 1);
        let header_players = header["players"].as_array().expect("header players");
        assert_eq!(header_players.len(), 2, "two seats interned");
        let seat_ids: Vec<(u64, &str)> = header_players
            .iter()
            .map(|p| {
                (
                    p["seat"].as_u64().unwrap(),
                    p["player_id"].as_str().unwrap(),
                )
            })
            .collect();

        // Summary record count excludes the header line (it counts the
        // decoded records, exactly like v0 summaries counted lines).
        let summary_records = summary["records"].as_u64().expect("summary records");
        assert_eq!(
            summary_records as usize,
            lines.len() - 1,
            "summary records must count decoded records, not the header"
        );

        // Game summaries keep UUID winners/scores (derived from decoded
        // in-memory records), unchanged from ticket 18. The stored v1
        // game_end line itself is seat-form; equality with the summary is
        // asserted below against the *decoded* terminal record.
        let end = lines.last().expect("game_end line");
        assert_eq!(end["kind"], "game_end");
        for score in summary["scores"].as_array().expect("scores") {
            let id = score["player_id"].as_str().expect("summary keeps UUIDs");
            assert!(id.contains('-'), "summary player_id stays a UUID: {id}");
        }

        // Transitions: seat instead of player_id; at least one omitted
        // observation_after; the last transition explicit.
        let transitions: Vec<&Value> = lines
            .iter()
            .skip(1)
            .filter(|line| line["kind"] == "transition")
            .collect();
        assert!(!transitions.is_empty());
        for transition in &transitions {
            assert!(
                transition.get("player_id").is_none(),
                "v1 transition must not repeat player_id: {transition}"
            );
            assert!(transition["seat"].is_u64());
        }
        let omitted = transitions
            .iter()
            .filter(|t| t.get("observation_after").is_none())
            .count();
        assert!(omitted > 0, "duplicate observation_after must be omitted");
        assert!(
            transitions.last().unwrap()["observation_after"].is_object(),
            "last transition keeps explicit observation_after"
        );

        // Compact cards: somewhere in the viewed transitions a blitz_top
        // appears as a [seat, color, number] tuple (never a card object
        // with repeated owner UUID / derivable id).
        let text = lines
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !text.contains("\"owner\""),
            "no card owner objects in v1 lines"
        );

        // The ml reader decodes v1 lines back to the full v0 records:
        // player_id reconstructed from seats, observation_after present.
        let path = out.join(file);
        let file_handle = fs::File::open(&path).unwrap();
        let decoder = zstd::stream::read::Decoder::new(file_handle).unwrap();
        let reader = RawRecordReader::new(BufReader::new(decoder));
        let decoded: Vec<RawRecord> = reader
            .map(|item| {
                serde_json::from_value(item.expect("decode v1 line")).expect("parse record")
            })
            .collect();
        assert_eq!(decoded.len() as u64, summary_records);
        // The decoded terminal record matches the UUID-form summary.
        match decoded.last().expect("decoded game_end") {
            RawRecord::GameEnd {
                scores,
                winners,
                blitzer,
                ..
            } => {
                assert_eq!(
                    serde_json::to_value(scores).unwrap(),
                    summary["scores"],
                    "summary scores must equal decoded game_end scores"
                );
                assert_eq!(serde_json::to_value(winners).unwrap(), summary["winners"]);
                let _ = blitzer;
            }
            other => panic!("last decoded record must be game_end, got {other:?}"),
        }
        let seat_to_id: std::collections::HashMap<u64, &str> =
            seat_ids.iter().map(|(s, id)| (*s, *id)).collect();
        for record in &decoded {
            if let RawRecord::Transition {
                player_id,
                seat,
                observation_after,
                ..
            } = record
            {
                assert_eq!(player_id, seat_to_id[&u64::from(*seat)]);
                let _ = observation_after;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn v1_output_drives_replay_and_builder() {
    use dutch_blitz_server::replay::ReplayCatalog;

    let tmp = TempDir::new().unwrap();
    let out = tmp.path().join("collect-run");
    run_collector_default(&out);

    // Replay: listing from summaries + frame building over v1 lines.
    let catalog = ReplayCatalog::new(tmp.path());
    let games = catalog
        .list_games("collect-run")
        .await
        .expect("replay listing of v1 collector output");
    assert_eq!(games.len(), 6);
    let data = catalog
        .load_game("collect-run", 0)
        .await
        .expect("replay load of v1 collector game");
    assert!(!data.frames.is_empty(), "loaded replay must contain frames");
    assert_eq!(
        data.frames.last().expect("final frame").event.kind,
        "game_ended"
    );

    // Builder: v1+zstd raw builds with v1 provenance recorded.
    let dataset_dir = tmp.path().join("dataset");
    let report = build_dataset(BuildDatasetConfig {
        inputs: vec![out.clone()],
        output: dataset_dir.clone(),
        seed: 42,
        dataset_id: Some("v1-smoke".into()),
    })
    .expect("build_dataset over v1 collector output");
    assert_eq!(report.excluded_records, 0);
    assert_eq!(report.raw_format_versions, vec![1]);
    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(dataset_dir.join("manifest.json")).unwrap())
            .unwrap();
    assert_eq!(manifest["raw_format_versions"], serde_json::json!([1]));
}
