//! Ticket 19: raw format v1 (header/seat interning, compact card tuples,
//! omitted duplicate `observation_after`) is lossless w.r.t. v0:
//! `decode(encode(records)) == records`, `build_dataset` produces
//! byte-identical shards from v1 and v0 input for the same seed, and the
//! policy loader produces identical samples. Dataset manifest provenance
//! (`raw_format_versions`) is the only permitted manifest difference.

use std::fs;
use std::io::Cursor;
use std::path::Path;

use dutch_blitz_ml::dataset::builder::{build_dataset, BuildDatasetConfig};
use dutch_blitz_ml::dataset::policy::{load_policy_dataset, TeacherSelection};
use dutch_blitz_ml::dataset::raw_io::{encode_raw_records_v1, RawRecordReader};
use dutch_blitz_ml::features::validation::{RawCandidate, RawRecord};
use dutch_blitz_protocol::{
    CardColor, DeckDesign, DutchPileView, DutchPilesView, GameAction, GamePhase, PlayerScoreView,
    PlayerView, PublicCard, PublicGameView,
};
use serde_json::Value;
use tempfile::TempDir;

const P0: &str = "00000000-0000-4000-8000-000000000001";
const P1: &str = "00000000-0000-4000-8000-000000000002";

fn card(owner: &str, color: CardColor, number: u8) -> PublicCard {
    let color_name = match color {
        CardColor::Blue => "blue",
        CardColor::Red => "red",
        CardColor::Yellow => "yellow",
        CardColor::Green => "green",
    };
    PublicCard {
        id: format!("{owner}:{color_name}:{number}"),
        owner: owner.to_owned(),
        color,
        number,
    }
}

/// A valid 2-player view (5 post piles/seat, some empty, absent Blitz top for
/// seat 1) — mirrors `validation::tests::make_valid_view` shape.
fn make_view(game_id: &str, state_version: u64) -> PublicGameView {
    let mut post0 = vec![vec![card(P0, CardColor::Blue, 2)]];
    while post0.len() < 5 {
        post0.push(vec![]);
    }
    let mut post1 = vec![vec![card(P1, CardColor::Red, 2)]];
    while post1.len() < 5 {
        post1.push(vec![]);
    }
    let mut dutch = DutchPilesView::empty();
    dutch.blue.push(DutchPileView {
        cards: vec![card(P0, CardColor::Blue, 1)],
        top: Some(1),
        complete: false,
    });
    PublicGameView {
        game_id: game_id.to_owned(),
        phase: GamePhase::InProgress,
        round: 1,
        target_score: 75,
        post_refill: dutch_blitz_protocol::PostRefill::Manual,
        state_version,
        started_at: None,
        scores: vec![
            PlayerScoreView {
                player_id: P0.to_owned(),
                name: "P0".to_owned(),
                score: 0,
                round_score: 0,
            },
            PlayerScoreView {
                player_id: P1.to_owned(),
                name: "P1".to_owned(),
                score: 0,
                round_score: 0,
            },
        ],
        dutch_piles: dutch,
        players: vec![
            PlayerView {
                player_id: P0.to_owned(),
                name: "P0".to_owned(),
                seat: 0,
                deck_design: DeckDesign::Pump,
                post_piles: post0,
                blitz_count: 2,
                blitz_top: Some(card(P0, CardColor::Yellow, 4)),
                wood_count: 1,
                wood_top: Some(card(P0, CardColor::Green, 5)),
                hand_count: 3,
            },
            PlayerView {
                player_id: P1.to_owned(),
                name: "P1".to_owned(),
                seat: 1,
                deck_design: DeckDesign::Carriage,
                post_piles: post1,
                blitz_count: 0,
                blitz_top: None,
                wood_count: 0,
                wood_top: None,
                hand_count: 4,
            },
        ],
        blitzer: None,
        winners: vec![],
    }
}

fn transition(
    game_id: &str,
    step: u64,
    before: PublicGameView,
    after: PublicGameView,
) -> RawRecord {
    RawRecord::Transition {
        game_id: game_id.to_owned(),
        seed: 428,
        round: 1,
        step,
        player_id: P0.to_owned(),
        seat: 0,
        policy: "mid".to_owned(),
        observation_before: before,
        candidates: vec![RawCandidate {
            label: "deal".to_owned(),
            action: GameAction::DealWood,
        }],
        chosen: GameAction::DealWood,
        accepted: true,
        observation_after: after,
    }
}

/// One game: t0 after == t1 before (omittable), t1 after != t2 before
/// (same-round exception, must stay explicit), t2 is last (explicit).
fn game_records(game_id: &str) -> Vec<RawRecord> {
    let s1 = make_view(game_id, 1);
    let s2 = make_view(game_id, 2);
    let s3 = make_view(game_id, 3);
    let s4 = make_view(game_id, 4);
    let s5 = make_view(game_id, 5);
    vec![
        transition(game_id, 0, s1, s2.clone()),
        transition(game_id, 1, s2, s3),
        transition(game_id, 2, s4, s5),
        RawRecord::GameEnd {
            game_id: game_id.to_owned(),
            seed: 428,
            finished: true,
            scores: vec![
                PlayerScoreView {
                    player_id: P0.to_owned(),
                    name: "P0".to_owned(),
                    score: 75,
                    round_score: 75,
                },
                PlayerScoreView {
                    player_id: P1.to_owned(),
                    name: "P1".to_owned(),
                    score: 10,
                    round_score: 10,
                },
            ],
            winners: vec![P0.to_owned()],
            blitzer: Some(P0.to_owned()),
        },
    ]
}

fn decode_lines(lines: &[String]) -> Vec<RawRecord> {
    let text = lines.join("\n") + "\n";
    let reader = RawRecordReader::new(Cursor::new(text.into_bytes()));
    let mut out = Vec::new();
    for item in reader {
        let value: Value = item.expect("decode line");
        out.push(serde_json::from_value(value).expect("parse decoded record"));
    }
    out
}

#[test]
fn v1_round_trip_preserves_records_including_exceptions() {
    let records = game_records("game-x");
    let lines = encode_raw_records_v1(&records).expect("encode v1");

    // Header first, announcing format + seat map.
    let header: Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(header["kind"], "header");
    assert_eq!(header["format_version"], 1);
    assert_eq!(header["players"][0]["seat"], 0);
    assert_eq!(header["players"][0]["player_id"], P0);
    assert_eq!(header["players"][1]["seat"], 1);
    assert_eq!(header["players"][1]["player_id"], P1);

    // Transition 0: duplicate observation_after omitted, player_id interned.
    let t0: Value = serde_json::from_str(&lines[1]).unwrap();
    assert!(t0.get("player_id").is_none(), "v1 drops player_id: {t0}");
    assert_eq!(t0["seat"], 0);
    assert!(
        t0.get("observation_after").is_none(),
        "duplicate after must be omitted: {t0}"
    );

    // Transition 1: exception (after != next before) stays explicit.
    let t1: Value = serde_json::from_str(&lines[2]).unwrap();
    assert!(
        t1.get("observation_after").is_some(),
        "exception after must be explicit: {t1}"
    );

    // Compact cards are [seat, color, number] tuples; no owner/id objects.
    let before = &t0["observation_before"];
    assert_eq!(
        before["players"][0]["blitz_top"],
        serde_json::json!([0, "yellow", 4])
    );
    assert_eq!(
        before["dutch_piles"]["blue"][0]["cards"][0],
        serde_json::json!([0, "blue", 1])
    );
    assert_eq!(
        before["players"][1]["post_piles"][0][0],
        serde_json::json!([1, "red", 2])
    );
    assert!(before["players"][1]["blitz_top"].is_null());
    assert!(
        !lines.join("\n").contains("\"owner\""),
        "v1 lines must not repeat card owner UUIDs"
    );

    // Full round-trip equality against the in-memory records.
    assert_eq!(decode_lines(&lines), records);
}

#[test]
fn v0_lines_decode_unchanged_through_the_same_reader() {
    let records = game_records("game-x");
    let lines: Vec<String> = records
        .iter()
        .map(|r| serde_json::to_string(r).unwrap())
        .collect();
    assert_eq!(decode_lines(&lines), records);
}

fn write_raw_dir(dir: &Path, games: &[Vec<RawRecord>], v1: bool) {
    fs::create_dir_all(dir).unwrap();
    for (i, records) in games.iter().enumerate() {
        let lines: Vec<String> = if v1 {
            encode_raw_records_v1(records).unwrap()
        } else {
            records
                .iter()
                .map(|r| serde_json::to_string(r).unwrap())
                .collect()
        };
        fs::write(dir.join(format!("{i}.jsonl")), lines.join("\n") + "\n").unwrap();
    }
}

#[test]
fn build_dataset_shards_identical_from_v1_and_v0() {
    let games: Vec<Vec<RawRecord>> = (0..3).map(|i| game_records(&format!("game-{i}"))).collect();
    let tmp = TempDir::new().unwrap();
    let raw_v0 = tmp.path().join("raw-v0");
    let raw_v1 = tmp.path().join("raw-v1");
    write_raw_dir(&raw_v0, &games, false);
    write_raw_dir(&raw_v1, &games, true);

    let out_v0 = tmp.path().join("ds-v0");
    let out_v1 = tmp.path().join("ds-v1");
    let report_v0 = build_dataset(BuildDatasetConfig {
        inputs: vec![raw_v0.clone()],
        output: out_v0.clone(),
        seed: 7,
        dataset_id: Some("ds".into()),
    })
    .unwrap();
    let report_v1 = build_dataset(BuildDatasetConfig {
        inputs: vec![raw_v1.clone()],
        output: out_v1.clone(),
        seed: 7,
        dataset_id: Some("ds".into()),
    })
    .unwrap();
    assert_eq!(report_v0.excluded_records, 0);
    assert_eq!(report_v1.excluded_records, 0);
    // Round-1 item 13: numeric aggregate set; pure-v0 records the empty
    // set (field skipped) so legacy manifest bytes are unchanged.
    assert_eq!(report_v1.raw_format_versions, vec![1]);
    assert_eq!(report_v0.raw_format_versions, Vec::<u32>::new());

    for shard in ["train.jsonl", "val.jsonl", "test.jsonl"] {
        assert_eq!(
            fs::read(out_v0.join(shard)).unwrap(),
            fs::read(out_v1.join(shard)).unwrap(),
            "{shard} must be byte-identical v0 vs v1"
        );
    }
    // Manifests equal once provenance (source_files + raw_format_versions)
    // is normalized; v0 manifest carries no raw_format_versions key.
    let normalize = |path: &Path| -> Value {
        let mut v: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        v.as_object_mut().unwrap().remove("source_files");
        v
    };
    let m0 = normalize(&out_v0.join("manifest.json"));
    let m1 = normalize(&out_v1.join("manifest.json"));
    assert!(m0.get("raw_format_versions").is_none());
    assert_eq!(m1["raw_format_versions"], serde_json::json!([1]));
    let mut m1n = m1.clone();
    m1n.as_object_mut().unwrap().remove("raw_format_versions");
    assert_eq!(m0, m1n);

    // Round-1 item 13: a single mixed v0+v1 invocation records the
    // numeric aggregate set [0, 1] in report and manifest.
    let mixed_v1 = tmp.path().join("raw-mixed-v1");
    let mixed_games: Vec<Vec<RawRecord>> = (0..3)
        .map(|i| game_records(&format!("mixed-{i}")))
        .collect();
    write_raw_dir(&mixed_v1, &mixed_games, true);
    let out_mixed = tmp.path().join("ds-mixed");
    let report_mixed = build_dataset(BuildDatasetConfig {
        inputs: vec![raw_v0.clone(), mixed_v1],
        output: out_mixed.clone(),
        seed: 7,
        dataset_id: Some("ds".into()),
    })
    .unwrap();
    assert_eq!(report_mixed.excluded_records, 0);
    assert_eq!(report_mixed.raw_format_versions, vec![0, 1]);
    let mixed_manifest: Value =
        serde_json::from_str(&fs::read_to_string(out_mixed.join("manifest.json")).unwrap())
            .unwrap();
    assert_eq!(
        mixed_manifest["raw_format_versions"],
        serde_json::json!([0, 1])
    );

    // Policy loader: identical samples/counts from v1 and v0 raw dirs.
    let ds_v0 = load_policy_dataset(&raw_v0, &out_v0, TeacherSelection::Mixed).unwrap();
    let ds_v1 = load_policy_dataset(&raw_v1, &out_v0, TeacherSelection::Mixed).unwrap();
    assert_eq!(ds_v0.counts, ds_v1.counts);
    assert_eq!(ds_v0.train, ds_v1.train);
    assert_eq!(ds_v0.val, ds_v1.val);
    assert!(!ds_v0.train.is_empty() || !ds_v0.val.is_empty());
}
