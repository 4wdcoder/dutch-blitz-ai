use dutch_blitz_ml::dataset::{
    build_dataset, check_dataset, check_record, read_jsonl, split_game_ids, BuildDatasetConfig,
    CompactRecord, IntegrityError,
};
use dutch_blitz_protocol::{DutchPilesView, GamePhase, PublicGameView};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn make_view(game_id: &str, state_version: u64) -> PublicGameView {
    PublicGameView {
        game_id: game_id.to_owned(),
        phase: GamePhase::Waiting,
        round: 0,
        target_score: 75,
        post_refill: dutch_blitz_protocol::PostRefill::Manual,
        state_version,
        started_at: None,
        scores: vec![],
        dutch_piles: DutchPilesView::empty(),
        players: vec![],
        blitzer: None,
        winners: vec![],
    }
}

fn write_jsonl(path: &Path, lines: &[String]) {
    fs::write(path, lines.join("\n") + "\n").unwrap();
}

#[test]
fn split_disjoint_deterministic_nonempty() {
    let ids: Vec<String> = (0..10).map(|i| format!("g{i}")).collect();
    let a = split_game_ids(&ids, 42);
    let b = split_game_ids(&ids, 42);
    assert_eq!(a, b);
    assert_eq!(a.train.len() + a.val.len() + a.test.len(), 10);
    assert!(!a.train.is_empty() && !a.val.is_empty() && !a.test.is_empty());
    // disjoint
    let mut s = std::collections::HashSet::new();
    for id in a.train.iter().chain(a.val.iter()).chain(a.test.iter()) {
        assert!(s.insert(id.clone()));
    }
}

#[test]
fn check_record_rejects_bad_lengths() {
    let mut rec = CompactRecord {
        game_id: "g".into(),
        state_version: 1,
        round: 0,
        card_classes: vec![0u8; 160],
        numeric: vec![0.0; 88],
        binary: vec![0.0; 137],
    };
    assert!(check_record(&rec).is_ok());
    rec.card_classes.pop();
    assert!(matches!(
        check_record(&rec),
        Err(IntegrityError::VectorLength { .. })
    ));
}

#[test]
fn build_dataset_end_to_end() {
    let tmp = TempDir::new().unwrap();
    let input_dir = tmp.path().join("raw");
    fs::create_dir_all(&input_dir).unwrap();
    // two games, 3 transitions each with a duplicate state_version in game 1
    let mut lines1 = Vec::new();
    for sv in 1..=3 {
        let rec = serde_json::json!({
            "kind": "transition",
            "game_id": "game-a",
            "seed": 1,
            "round": 0,
            "step": sv,
            "player_id": "p0",
            "seat": 0,
            "policy": "simple",
            "observation_before": make_view("game-a", sv),
            "candidates": [],
            "chosen": {"type": "deal_wood"},
            "accepted": true,
            "observation_after": make_view("game-a", sv+100)
        });
        lines1.push(rec.to_string());
    }
    // duplicate state_version 1
    let dup = serde_json::json!({
        "kind": "transition",
        "game_id": "game-a",
        "seed": 1,
        "round": 0,
        "step": 99,
        "player_id": "p0",
        "seat": 0,
        "policy": "simple",
        "observation_before": make_view("game-a", 1),
        "candidates": [],
        "chosen": {"type": "deal_wood"},
        "accepted": true,
        "observation_after": make_view("game-a", 2)
    });
    lines1.push(dup.to_string());
    write_jsonl(&input_dir.join("a.jsonl"), &lines1);

    let mut lines2 = Vec::new();
    for sv in 1..=2 {
        let rec = serde_json::json!({
            "kind": "transition",
            "game_id": "game-b",
            "seed": 2,
            "round": 0,
            "step": sv,
            "player_id": "p0",
            "seat": 0,
            "policy": "simple",
            "observation_before": make_view("game-b", sv),
            "candidates": [],
            "chosen": {"type": "deal_wood"},
            "accepted": true,
            "observation_after": make_view("game-b", sv+100)
        });
        lines2.push(rec.to_string());
    }
    write_jsonl(&input_dir.join("b.jsonl"), &lines2);

    let mut lines3 = Vec::new();
    let rec = serde_json::json!({
        "kind": "transition",
        "game_id": "game-d",
        "seed": 4,
        "round": 0,
        "step": 1,
        "player_id": "p0",
        "seat": 0,
        "policy": "simple",
        "observation_before": make_view("game-d", 1),
        "candidates": [],
        "chosen": {"type": "deal_wood"},
        "accepted": true,
        "observation_after": make_view("game-d", 2)
    });
    lines3.push(rec.to_string());
    write_jsonl(&input_dir.join("d.jsonl"), &lines3);

    // invalid record
    let bad = serde_json::json!({
        "kind": "transition",
        "game_id": "game-c",
        "seed": 3,
        "round": 0,
        "step": 1,
        "player_id": "p0",
        "seat": 0,
        "policy": "simple",
        "observation_before": make_view("game-c", 1),
        "candidates": [],
        "chosen": {"type": "deal_wood"},
        "accepted": true,
        "observation_after": make_view("game-c", 2)
    });
    // corrupt observation_before target_score to 0 via raw json mutation
    let bad_str = bad
        .to_string()
        .replace("\"target_score\":75", "\"target_score\":0");
    // game-c has no valid states -> skipped
    let bad_file = input_dir.join("c.jsonl");
    fs::write(&bad_file, bad_str + "\n").unwrap();

    let out_dir = tmp.path().join("out");
    let report = build_dataset(BuildDatasetConfig {
        inputs: vec![input_dir],
        output: out_dir.clone(),
        seed: 7,
        dataset_id: Some("ds1".into()),
    })
    .unwrap_or_else(|e| panic!("build failed: {e}"));

    assert_eq!(report.game_count, 3); // game-c skipped
    assert_eq!(report.skipped_games, 1);
    assert_eq!(report.duplicate_records, 1);
    assert_eq!(report.excluded_records, 1);
    assert!(report.total_samples > 0);

    // read back shards
    let train = read_jsonl(&out_dir.join("train.jsonl")).unwrap();
    let val = read_jsonl(&out_dir.join("val.jsonl")).unwrap();
    let test = read_jsonl(&out_dir.join("test.jsonl")).unwrap();
    let manifest: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out_dir.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["dataset_id"], "ds1");
    assert_eq!(manifest["split_seed"], 7);
    assert!(check_dataset(
        &train,
        &val,
        &test,
        &dutch_blitz_ml::dataset::split_game_ids(
            &["game-a".into(), "game-b".into(), "game-d".into()],
            7,
        )
    )
    .is_ok());
    for r in train.iter().chain(val.iter()).chain(test.iter()) {
        assert!(check_record(r).is_ok());
    }
}

fn write_small_raw_dir(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    for game_idx in 0..6 {
        let game_id = format!("game-{game_idx}");
        let mut lines = Vec::new();
        for sv in 1..=2u64 {
            let rec = serde_json::json!({
                "kind": "transition",
                "game_id": game_id,
                "seed": 1,
                "round": 0,
                "step": sv,
                "player_id": "p0",
                "seat": 0,
                "policy": "simple",
                "observation_before": make_view(&game_id, sv),
                "candidates": [],
                "chosen": {"type": "deal_wood"},
                "accepted": true,
                "observation_after": make_view(&game_id, sv + 100)
            });
            lines.push(rec.to_string());
        }
        write_jsonl(&dir.join(format!("{game_id}.jsonl")), &lines);
    }
}

#[test]
fn determinism_same_input_seed() {
    let tmp = TempDir::new().unwrap();
    let raw = tmp.path().join("raw");
    write_small_raw_dir(&raw);

    let out_a = tmp.path().join("out-a");
    let out_b = tmp.path().join("out-b");
    let a = build_dataset(BuildDatasetConfig {
        inputs: vec![raw.clone()],
        output: out_a.clone(),
        seed: 1234,
        dataset_id: Some("determinism".into()),
    })
    .unwrap();
    let b = build_dataset(BuildDatasetConfig {
        inputs: vec![raw],
        output: out_b.clone(),
        seed: 1234,
        dataset_id: Some("determinism".into()),
    })
    .unwrap();

    assert_eq!(a.game_count, b.game_count);
    assert_eq!(a.total_samples, b.total_samples);
    assert_eq!(a.train_samples, b.train_samples);
    assert_eq!(a.val_samples, b.val_samples);
    assert_eq!(a.test_samples, b.test_samples);
    assert_eq!(a.train_games, b.train_games);
    assert_eq!(a.val_games, b.val_games);
    assert_eq!(a.test_games, b.test_games);

    let manifest_a: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out_a.join("manifest.json")).unwrap()).unwrap();
    let manifest_b: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out_b.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest_a["game_ids"], manifest_b["game_ids"]);
    assert_eq!(manifest_a["sample_counts"], manifest_b["sample_counts"]);
}

/// One valid transition record for `game_id` (mirrors the collector shape).
fn transition_line(game_id: &str, state_version: u64) -> String {
    serde_json::json!({
        "kind": "transition",
        "game_id": game_id,
        "seed": 1,
        "round": 0,
        "step": state_version,
        "player_id": "p0",
        "seat": 0,
        "policy": "simple",
        "observation_before": make_view(game_id, state_version),
        "candidates": [],
        "chosen": {"type": "deal_wood"},
        "accepted": true,
        "observation_after": make_view(game_id, state_version + 100)
    })
    .to_string()
}

/// Ticket 17, review finding 5: the documented `build-dataset -i DIR`
/// regeneration must ingest only collector `*.jsonl` files. A real corpus
/// directory carries `.DS_Store`, stray notes (`42-sample.json`), the collector
/// `manifest.json`, and — since ticket 17 — the tracked `SHA256SUMS` pin; none
/// of them may reach the builder (a binary `.DS_Store` used to abort the whole
/// build with "stream did not contain valid UTF-8").
#[test]
fn directory_input_reads_only_jsonl_and_skips_junk() {
    let tmp = TempDir::new().unwrap();
    let input_dir = tmp.path().join("raw");
    fs::create_dir_all(&input_dir).unwrap();

    write_jsonl(
        &input_dir.join("a.jsonl"),
        &[transition_line("game-a", 1), transition_line("game-a", 2)],
    );
    write_jsonl(&input_dir.join("b.jsonl"), &[transition_line("game-b", 1)]);
    write_jsonl(&input_dir.join("c.jsonl"), &[transition_line("game-c", 1)]);

    // Environment junk inside the corpus directory.
    fs::write(input_dir.join("manifest.json"), "{}").unwrap();
    fs::write(input_dir.join("42-sample.json"), "{\"note\":\"stray\"}").unwrap();
    fs::write(input_dir.join("SHA256SUMS"), "deadbeef  a.jsonl\n").unwrap();
    fs::write(
        input_dir.join(".DS_Store"),
        [0u8, 0x00, 0x96, 0x8e, 0xff, 0x01],
    )
    .unwrap();

    let out_dir = tmp.path().join("out");
    let report = build_dataset(BuildDatasetConfig {
        inputs: vec![input_dir.clone()],
        output: out_dir.clone(),
        seed: 7,
        dataset_id: Some("dir1".into()),
    })
    .unwrap_or_else(|e| panic!("directory build must ignore non-JSONL junk: {e}"));

    assert_eq!(
        report.game_count, 3,
        "only the three .jsonl games are inputs"
    );
    assert_eq!(
        report.excluded_records, 0,
        "no junk line was parsed as a raw record"
    );
    assert_eq!(
        report.source_files,
        vec![
            input_dir.join("a.jsonl").display().to_string(),
            input_dir.join("b.jsonl").display().to_string(),
            input_dir.join("c.jsonl").display().to_string(),
        ],
        "source_files must be exactly the *.jsonl set"
    );

    // The same junk passed explicitly as a file is filtered too.
    let only_junk = tmp.path().join("only-junk");
    let err = build_dataset(BuildDatasetConfig {
        inputs: vec![input_dir.join("42-sample.json")],
        output: only_junk,
        seed: 7,
        dataset_id: Some("dir2".into()),
    });
    assert!(
        matches!(err, Err(dutch_blitz_ml::dataset::BuildDatasetError::Other(ref msg)) if msg.contains("no input files")),
        "an explicitly passed non-JSONL file must not be ingested, got: {err:?}"
    );
}

fn write_zstd_jsonl(path: &Path, lines: &[String]) {
    use std::io::Write as _;
    let file = fs::File::create(path).unwrap();
    let mut encoder = zstd::stream::write::Encoder::new(file, 3).unwrap();
    for line in lines {
        writeln!(encoder, "{line}").unwrap();
    }
    encoder.finish().unwrap();
}

fn build_dir(input_dir: &Path, out_dir: &Path) -> dutch_blitz_ml::dataset::BuildDatasetReport {
    build_dataset(BuildDatasetConfig {
        inputs: vec![input_dir.to_path_buf()],
        output: out_dir.to_path_buf(),
        seed: 7,
        dataset_id: Some("dir1".to_owned()),
    })
    .expect("build from raw directory")
}

fn normalized_manifest(path: &Path) -> serde_json::Value {
    let text = fs::read_to_string(path).unwrap();
    let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
    // Provenance legitimately differs: the input directory and the `.zst`
    // extension. Normalize only that, then the manifests must be identical.
    let sources = value["source_files"]
        .as_array()
        .expect("source_files array")
        .iter()
        .map(|source| {
            let name = Path::new(source.as_str().expect("source path string"))
                .file_name()
                .expect("source file name")
                .to_string_lossy()
                .into_owned();
            name.strip_suffix(".zst").unwrap_or(&name).to_owned()
        })
        .collect::<Vec<_>>();
    value["source_files"] = serde_json::json!(sources);
    value
}

/// Ticket 18 round trip: a zstd-compressed run (and a mixed plain+zstd run)
/// builds byte-identical shards to the plain run of the same records, with
/// manifests equal once `source_files` provenance (directory + extension) is
/// normalized.
#[test]
fn compressed_and_mixed_raw_inputs_build_identical_shards() {
    let tmp = TempDir::new().unwrap();
    let games: [(&str, Vec<String>); 3] = [
        (
            "a",
            vec![transition_line("game-a", 1), transition_line("game-a", 2)],
        ),
        ("b", vec![transition_line("game-b", 1)]),
        ("c", vec![transition_line("game-c", 1)]),
    ];

    let plain_dir = tmp.path().join("raw-plain");
    let zstd_dir = tmp.path().join("raw-zstd");
    let mixed_dir = tmp.path().join("raw-mixed");
    for dir in [&plain_dir, &zstd_dir, &mixed_dir] {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("manifest.json"), "{}").unwrap();
        fs::write(dir.join("SHA256SUMS"), "deadbeef  a.jsonl\n").unwrap();
    }
    for (name, lines) in &games {
        write_jsonl(&plain_dir.join(format!("{name}.jsonl")), lines);
        write_zstd_jsonl(&zstd_dir.join(format!("{name}.jsonl.zst")), lines);
    }
    write_jsonl(&mixed_dir.join("a.jsonl"), &games[0].1);
    write_zstd_jsonl(&mixed_dir.join("b.jsonl.zst"), &games[1].1);
    write_jsonl(&mixed_dir.join("c.jsonl"), &games[2].1);

    let plain_out = tmp.path().join("out-plain");
    let plain_report = build_dir(&plain_dir, &plain_out);
    assert_eq!(plain_report.game_count, 3);
    assert_eq!(plain_report.excluded_records, 0);

    for (label, dir) in [("zstd", &zstd_dir), ("mixed", &mixed_dir)] {
        let out = tmp.path().join(format!("out-{label}"));
        let report = build_dir(dir, &out);
        assert_eq!(report.game_count, 3, "{label}: all games ingested");
        assert_eq!(report.excluded_records, 0, "{label}: nothing excluded");
        assert_eq!(
            report.total_samples, plain_report.total_samples,
            "{label}: same samples as plain"
        );
        for shard in ["train.jsonl", "val.jsonl", "test.jsonl"] {
            assert_eq!(
                fs::read(out.join(shard)).unwrap(),
                fs::read(plain_out.join(shard)).unwrap(),
                "{label}: {shard} must be byte-identical to the plain build"
            );
        }
        assert_eq!(
            normalized_manifest(&out.join("manifest.json")),
            normalized_manifest(&plain_out.join("manifest.json")),
            "{label}: manifest must match plain once source_files provenance \
             (directory + .zst extension) is normalized"
        );
    }
}

/// Round-1 item 9: the same game present as both `N.jsonl` and `N.jsonl.zst`
/// is ingested once (plain first, deterministically), without inflating
/// `duplicate_records` or `source_files`.
#[test]
fn same_game_plain_and_zstd_twins_ingest_once() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("raw-twins");
    fs::create_dir_all(&dir).unwrap();

    let a_lines = vec![transition_line("game-a", 1), transition_line("game-a", 2)];
    write_jsonl(&dir.join("a.jsonl"), &a_lines);
    write_zstd_jsonl(&dir.join("a.jsonl.zst"), &a_lines);
    write_jsonl(&dir.join("b.jsonl"), &[transition_line("game-b", 1)]);
    write_zstd_jsonl(&dir.join("c.jsonl.zst"), &[transition_line("game-c", 1)]);

    let out = tmp.path().join("out-twins");
    let report = build_dir(&dir, &out);
    assert_eq!(report.game_count, 3);
    assert_eq!(
        report.duplicate_records, 0,
        "the plain+zstd twin of game-a must be ingested once, not deduped by record"
    );
    assert_eq!(
        report.source_files,
        vec![
            dir.join("a.jsonl").display().to_string(),
            dir.join("b.jsonl").display().to_string(),
            dir.join("c.jsonl.zst").display().to_string(),
        ],
        "one deterministic file per logical game (plain first)"
    );
}

/// Round-1 item 10: a corrupt/truncated `.zst` aborts the build with an
/// error that names the offending file.
#[test]
fn corrupt_zstd_build_error_names_the_file() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("raw-corrupt");
    fs::create_dir_all(&dir).unwrap();
    write_jsonl(&dir.join("a.jsonl"), &[transition_line("game-a", 1)]);
    // Truncated zstd frame: a valid prefix cut before the frame trailer.
    let mut good = Vec::new();
    {
        use std::io::Write as _;
        let mut encoder =
            zstd::stream::write::Encoder::new(std::io::Cursor::new(&mut good), 3).unwrap();
        writeln!(encoder, "{}", transition_line("game-b", 1)).unwrap();
        encoder.finish().unwrap();
    }
    good.truncate(good.len() / 2);
    fs::write(dir.join("bad.jsonl.zst"), &good).unwrap();

    let err = build_dataset(BuildDatasetConfig {
        inputs: vec![dir.clone()],
        output: tmp.path().join("out-corrupt"),
        seed: 7,
        dataset_id: Some("corrupt".to_owned()),
    });
    let message = err.expect_err("corrupt zstd must abort the build");
    let text = message.to_string();
    assert!(
        text.contains("bad.jsonl.zst"),
        "builder error must name the corrupt file, got: {text}"
    );
}
