//! Ticket 17, review finding 3: always-running encoder/record-format guard.
//!
//! `rebuild_smoke.rs` guards the full archival corpus but lives under the
//! gitignored `data/`, so it skips on a fresh clone. This test is the
//! complement: it rebuilds the tiny committed fixture under
//! `crates/ml/tests/fixtures/raw-run/` through the production `build_dataset`
//! path (the same code `build-dataset` runs) and byte-compares every output
//! against the committed expected shards. No `data/` dependency, no skip —
//! any encoder or compact-record-format drift fails here in any clone.
//!
//! Regenerate the fixture bytes (only after an intentional format change):
//!
//! ```sh
//! cargo test -p dutch-blitz-ml --test generate_fixture -- --ignored --nocapture
//! ```
//!
//! The input path is the relative `tests/fixtures/raw-run` form because
//! `manifest.json`'s `source_files` records inputs exactly as passed, and the
//! committed bytes were produced that way (cargo runs integration tests with
//! the package root as the working directory).

use dutch_blitz_ml::dataset::{build_dataset, BuildDatasetConfig};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// The four files a build produces for a dataset id.
const SHARDS: [&str; 4] = ["train.jsonl", "val.jsonl", "test.jsonl", "manifest.json"];

/// Relative to the package root (the test working directory).
const RAW_DIR: &str = "tests/fixtures/raw-run";

/// Golden v1 twin of `RAW_DIR` (ticket 19 round-1 item 6): same games
/// encoded by the Rust v1 encoder, committed so encoder drift is visible
/// in diffs and consumable by the Python audit tests and server tests.
const RAW_V1_DIR: &str = "tests/fixtures/raw-v1";

/// Committed expected output, located via the package root so the comparison
/// does not depend on the working directory.
fn expected_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/expected")
}

/// Report the first difference between a rebuilt and an expected file with
/// enough context to identify what drifted.
fn assert_same_bytes(label: &str, rebuilt: &[u8], expected: &[u8]) {
    if rebuilt == expected {
        return;
    }
    let mismatch = rebuilt
        .iter()
        .zip(expected)
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| rebuilt.len().min(expected.len()));
    let excerpt = |bytes: &[u8]| {
        let upto = mismatch.min(bytes.len());
        let start = bytes[..upto]
            .iter()
            .rposition(|b| *b == b'\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        let end = bytes[upto..]
            .iter()
            .position(|b| *b == b'\n')
            .map(|i| upto + i)
            .unwrap_or(bytes.len());
        String::from_utf8_lossy(&bytes[start..end]).into_owned()
    };
    panic!(
        "{label}: fixture rebuild differs from the committed expected bytes at byte \
         {mismatch} (rebuilt {} bytes, expected {} bytes).\n\
         rebuilt: {}\n\
         expected: {}\n\
         The encoder, the compact record format, or the split RNG (`rand` version) \
         changed. If intentional, regenerate the fixture with\n\
           cargo test -p dutch-blitz-ml --test generate_fixture -- --ignored --nocapture\n\
         and commit the updated tests/fixtures/ bytes.",
        rebuilt.len(),
        expected.len(),
        excerpt(rebuilt),
        excerpt(expected),
    );
}

#[test]
fn fixture_rebuild_matches_expected_bytes() {
    let raw = Path::new(RAW_DIR);
    assert!(
        raw.is_dir(),
        "{RAW_DIR} missing — run this test from the package root (cargo does) or \
         restore the committed fixture"
    );

    let out = TempDir::new().expect("temp output dir");
    let report = build_dataset(BuildDatasetConfig {
        inputs: vec![PathBuf::from(RAW_DIR)],
        output: out.path().to_path_buf(),
        seed: 42,
        dataset_id: Some("fixture-001".into()),
    })
    .unwrap_or_else(|e| panic!("fixture rebuild through the production path failed: {e}"));

    let expected = expected_dir();
    for shard in SHARDS {
        let rebuilt = fs::read(out.path().join(shard))
            .unwrap_or_else(|e| panic!("read rebuilt {shard}: {e}"));
        let expected_bytes =
            fs::read(expected.join(shard)).unwrap_or_else(|e| panic!("read expected {shard}: {e}"));
        assert_same_bytes(shard, &rebuilt, &expected_bytes);
    }

    // Byte comparison first, so its actionable regeneration hint survives even
    // when the rebuild itself is incomplete.
    assert_eq!(
        report.excluded_records, 0,
        "fixture rebuild excluded records; the committed fixture expects none"
    );
    assert_eq!(
        report.skipped_games, 0,
        "fixture rebuild skipped games; the committed fixture expects none"
    );
}

/// Ticket 18 round-1 item 7c: the always-running guard also traverses the
/// zstd branch. The committed fixture games are compressed in-test into
/// `.jsonl.zst` twins in a temp dir; the build through the production path
/// must byte-match the same committed `expected/` shards, with the manifest
/// equal once `source_files` provenance (temp dir + `.zst` extension) is
/// normalized to logical basenames.
#[test]
fn fixture_rebuild_from_zstd_twins_matches_expected_bytes() {
    use std::io::Write as _;

    let raw = Path::new(RAW_DIR);
    let zraw_dir = TempDir::new().expect("temp zstd raw dir");
    let zraw = zraw_dir.path().join("raw-zstd");
    fs::create_dir_all(&zraw).expect("create zstd raw dir");
    let mut entries: Vec<PathBuf> = fs::read_dir(raw)
        .expect("read fixture raw dir")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    entries.sort();
    assert!(!entries.is_empty(), "fixture raw dir must contain games");
    for entry in &entries {
        let bytes = fs::read(entry).expect("read fixture game");
        let name = entry
            .file_name()
            .expect("fixture file name")
            .to_string_lossy();
        let file = fs::File::create(zraw.join(format!("{name}.zst"))).expect("create twin");
        let mut encoder = zstd::stream::write::Encoder::new(file, 3).expect("zstd encoder");
        encoder.write_all(&bytes).expect("compress fixture game");
        encoder.finish().expect("finish zstd twin");
    }

    let out = TempDir::new().expect("temp output dir");
    let report = build_dataset(BuildDatasetConfig {
        inputs: vec![zraw],
        output: out.path().to_path_buf(),
        seed: 42,
        dataset_id: Some("fixture-001".into()),
    })
    .unwrap_or_else(|e| panic!("zstd fixture rebuild through the production path failed: {e}"));

    let expected = expected_dir();
    for shard in ["train.jsonl", "val.jsonl", "test.jsonl"] {
        let rebuilt = fs::read(out.path().join(shard))
            .unwrap_or_else(|e| panic!("read rebuilt {shard}: {e}"));
        let expected_bytes =
            fs::read(expected.join(shard)).unwrap_or_else(|e| panic!("read expected {shard}: {e}"));
        assert_same_bytes(shard, &rebuilt, &expected_bytes);
    }

    let normalize = |path: &Path| -> serde_json::Value {
        let text = fs::read_to_string(path).expect("read manifest");
        let mut value: serde_json::Value = serde_json::from_str(&text).expect("parse manifest");
        let sources = value["source_files"]
            .as_array()
            .expect("source_files array")
            .iter()
            .map(|source| {
                let name = Path::new(source.as_str().expect("source string"))
                    .file_name()
                    .expect("source basename")
                    .to_string_lossy()
                    .into_owned();
                name.strip_suffix(".zst").unwrap_or(&name).to_owned()
            })
            .collect::<Vec<_>>();
        value["source_files"] = serde_json::json!(sources);
        value
    };
    assert_eq!(
        normalize(&out.path().join("manifest.json")),
        normalize(&expected.join("manifest.json")),
        "zstd-twin manifest must match expected once source_files provenance \
         (temp dir + .zst extension) is normalized"
    );
    assert_eq!(report.excluded_records, 0);
    assert_eq!(report.skipped_games, 0);
    // Pure-v0 builds record the empty provenance set (field skipped in
    // the manifest), preserving the committed expected bytes exactly.
    assert_eq!(report.raw_format_versions, Vec::<u32>::new());
}

/// Round-1 item 6: the golden v1 twin rebuilds to the same expected
/// shards byte-for-byte (manifest provenance normalized only).
#[test]
fn fixture_rebuild_from_v1_twin_matches_expected_bytes() {
    use dutch_blitz_ml::dataset::raw_io::RAW_FORMAT_V1;

    let raw = Path::new(RAW_V1_DIR);
    assert!(
        raw.is_dir(),
        "{RAW_V1_DIR} missing — regenerate with the generate_fixture ignored test"
    );

    let out = TempDir::new().expect("temp output dir");
    let report = build_dataset(BuildDatasetConfig {
        inputs: vec![PathBuf::from(RAW_V1_DIR)],
        output: out.path().to_path_buf(),
        seed: 42,
        dataset_id: Some("fixture-001".into()),
    })
    .unwrap_or_else(|e| panic!("v1-twin fixture rebuild failed: {e}"));

    let expected = expected_dir();
    for shard in ["train.jsonl", "val.jsonl", "test.jsonl"] {
        let rebuilt = fs::read(out.path().join(shard))
            .unwrap_or_else(|e| panic!("read rebuilt {shard}: {e}"));
        let expected_bytes =
            fs::read(expected.join(shard)).unwrap_or_else(|e| panic!("read expected {shard}: {e}"));
        assert_same_bytes(shard, &rebuilt, &expected_bytes);
    }

    // Manifest: shards are byte-exact; provenance is the only permitted
    // difference (source_files directory + raw_format_versions).
    let normalize = |path: &Path| -> serde_json::Value {
        let text = fs::read_to_string(path).expect("read manifest");
        let mut value: serde_json::Value = serde_json::from_str(&text).expect("parse manifest");
        let sources = value["source_files"]
            .as_array()
            .expect("source_files array")
            .iter()
            .map(|source| {
                Path::new(source.as_str().expect("source string"))
                    .file_name()
                    .expect("source basename")
                    .to_string_lossy()
                    .into_owned()
            })
            .collect::<Vec<_>>();
        value["source_files"] = serde_json::json!(sources);
        value
            .as_object_mut()
            .expect("manifest object")
            .remove("raw_format_versions");
        value
    };
    assert_eq!(
        normalize(&out.path().join("manifest.json")),
        normalize(&expected.join("manifest.json")),
        "v1-twin manifest must match expected once provenance is normalized"
    );
    assert_eq!(report.raw_format_versions, vec![RAW_FORMAT_V1]);
    assert_eq!(report.excluded_records, 0);
    assert_eq!(report.skipped_games, 0);
}

/// Round-1 item 6 golden tripwire: re-encoding the committed v0 fixture
/// with the Rust encoder must reproduce the committed golden v1 bytes
/// exactly. If this fails, either the encoder changed (regenerate the
/// golden files deliberately via the generate_fixture ignored test) or
/// the committed bytes were hand-edited.
#[test]
fn golden_v1_bytes_match_rust_encoder_output() {
    use dutch_blitz_ml::dataset::raw_io::encode_raw_records_v1;
    use dutch_blitz_ml::features::validation::RawRecord;

    let raw = Path::new(RAW_DIR);
    let raw_v1 = Path::new(RAW_V1_DIR);
    let mut entries: Vec<PathBuf> = fs::read_dir(raw)
        .expect("read fixture raw dir")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    entries.sort();
    assert!(!entries.is_empty(), "fixture raw dir must contain games");
    for entry in &entries {
        let name = entry.file_name().expect("fixture file name");
        let records: Vec<RawRecord> = fs::read_to_string(entry)
            .expect("read fixture game")
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).expect("parse fixture record"))
            .collect();
        let encoded = encode_raw_records_v1(&records).expect("encode golden v1");
        let golden = fs::read_to_string(raw_v1.join(name)).expect("read golden v1 file");
        let golden_lines: Vec<&str> = golden.lines().collect();
        assert_eq!(
            encoded.iter().map(String::as_str).collect::<Vec<_>>(),
            golden_lines,
            "{}: Rust encoder output must match committed golden v1 bytes",
            name.to_string_lossy()
        );
    }
}
