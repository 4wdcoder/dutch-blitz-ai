//! Ticket 17: rebuild the reference smoke-001 dataset from the archival raw
//! corpus and assert byte-for-byte equality, plus verify the tracked raw
//! checksums.
//!
//! This is the full-corpus guardrail that makes tickets 18/19 safe:
//! `data/raw/<run>/*.jsonl` / `*.jsonl.zst` is the lossless archival layer (full
//! `PublicGameView` records plus the chosen action), `data/dataset/<id>/*.jsonl`
//! is derived from it through the production `build_dataset` path, and nothing
//! may change the encoder or the compact record format without regenerating the
//! reference shards. If it does, this test goes red instead of the drift being
//! discovered at load time. The always-running companion that works in any
//! clone (no `data/` needed) is `crates/ml/tests/rebuild_fixture.rs`.
//!
//! Notes:
//!
//! - `data/` is gitignored (the corpus is too large for git), so this test
//!   skips with a notice when the corpus is absent — unless `CI` or
//!   `DUTCH_BLITZ_REQUIRE_DATA` is set, in which case absence FAILS. The skip
//!   notice only appears with `cargo test ... -- --nocapture` (documented in
//!   `docs/ml.md` §4.2).
//! - The rebuild uses the documented `-i <dir>` form (see `docs/ml.md` §4.2);
//!   the builder reads only `*.jsonl`/`*.jsonl.zst` from a directory, so `.DS_Store`,
//!   stray notes such as `<seed>-sample.json`, and the tracked
//!   `SHA256SUMS` pin are ignored.
//! - "Reference dataset" means the dataset on disk at
//!   `data/dataset/smoke-001` — `/data/` is gitignored, so it is not a
//!   committed artifact, it is the reference this test guards.
//! - The rebuilt manifest records absolute input paths while the reference
//!   records workspace-relative ones; `relativize_manifest` strips that one
//!   prefix so every other byte is compared exactly, without mutating the
//!   process-global working directory.
//! - Historical note (ticket 17): the previous seed-42 corpus had known
//!   damage — `42-0.jsonl` was overwritten on 2026-11-24 with a copy of
//!   `42-19.jsonl`, leaving 19 distinct games. That corpus was superseded
//!   after the accepted demo, by explicit user decision, by the current
//!   seed-428 corpus (20 distinct games). The reference dataset below is
//!   rebuilt from the seed-428 corpus with seed 428; nothing here edits raw.

use dutch_blitz_ml::dataset::raw_io::{encode_raw_records_v1, RawRecordReader};
use dutch_blitz_ml::dataset::{build_dataset, BuildDatasetConfig};
use dutch_blitz_ml::features::validation::RawRecord;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// The four files a build produces for a dataset id.
const SHARDS: [&str; 4] = ["train.jsonl", "val.jsonl", "test.jsonl", "manifest.json"];

/// Tracked pin of the archival corpus (see `.gitignore` exception and the
/// file's own header).
const CHECKSUMS: &str = "SHA256SUMS";

/// Workspace root (this file lives at `crates/ml/tests/`).
fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root exists")
}

/// Whether a missing corpus must FAIL instead of skipping (review finding 4).
///
/// `CI` or `DUTCH_BLITZ_REQUIRE_DATA` set to a non-empty value makes the
/// corpus required; an empty value counts as unset.
fn corpus_required(ci: Option<OsString>, require_data: Option<OsString>) -> bool {
    [ci, require_data]
        .into_iter()
        .flatten()
        .any(|value| !value.is_empty())
}

/// Whether the full corpus is on disk: at least one raw `*.jsonl` or
/// `*.jsonl.zst` (ticket 18) plus the reference dataset manifest.
fn corpus_present(root: &Path) -> bool {
    let raw = root.join("data/raw/smoke-001");
    let has_raw = fs::read_dir(&raw).is_ok_and(|entries| {
        entries.filter_map(Result::ok).any(|entry| {
            let path = entry.path();
            path.extension().and_then(|ext| ext.to_str()) == Some("jsonl")
                || path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.ends_with(".jsonl.zst"))
        })
    });
    has_raw && root.join("data/dataset/smoke-001/manifest.json").is_file()
}

/// Gate for every corpus-dependent check: `false` means "skip" (caller
/// returns), while a required-but-absent corpus panics loudly so deleting the
/// guarded artifact can never turn the guard green.
fn corpus_present_or_loud(root: &Path) -> bool {
    if corpus_present(root) {
        return true;
    }
    if corpus_required(
        std::env::var_os("CI"),
        std::env::var_os("DUTCH_BLITZ_REQUIRE_DATA"),
    ) {
        panic!(
            "raw corpus required but absent: {} and/or {} — `data/` is gitignored, so this \
             checkout has no corpus. Restore it (collect + build, see docs/ml.md §4.1–§4.2), \
             or unset CI / DUTCH_BLITZ_REQUIRE_DATA to skip on machines without the corpus.",
            root.join("data/raw/smoke-001").display(),
            root.join("data/dataset/smoke-001").display()
        );
    }
    eprintln!(
        "[rebuild_smoke] SKIP: corpus absent (`data/` is gitignored; not running in CI). \
         Re-run with `--nocapture` to see this notice; set CI or DUTCH_BLITZ_REQUIRE_DATA to \
         turn a missing corpus into a failure."
    );
    false
}

/// Strip the workspace-root prefix from the rebuilt manifest so its
/// `source_files` match the reference manifest's workspace-relative strings.
///
/// This is the only permitted difference between the two files: every other
/// byte (including JSON formatting) is compared exactly, and no process-global
/// state such as the working directory is touched (review finding 9).
fn relativize_manifest(text: &str, root: &Path) -> String {
    let mut prefix = root.display().to_string();
    if !prefix.ends_with('/') {
        prefix.push('/');
    }
    text.replace(&prefix, "")
}

/// Report the first difference between a rebuilt and a reference file with
/// enough context to identify what drifted.
fn assert_same_bytes(label: &str, rebuilt: &[u8], reference: &[u8]) {
    if rebuilt == reference {
        return;
    }
    let mismatch = rebuilt
        .iter()
        .zip(reference)
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| rebuilt.len().min(reference.len()));
    let excerpt = |bytes: &[u8]| {
        let start = bytes[..mismatch.min(bytes.len())]
            .iter()
            .rposition(|b| *b == b'\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        let end = bytes[mismatch.min(bytes.len())..]
            .iter()
            .position(|b| *b == b'\n')
            .map(|i| mismatch.min(bytes.len()) + i)
            .unwrap_or(bytes.len());
        String::from_utf8_lossy(&bytes[start..end]).into_owned()
    };
    panic!(
        "{label}: rebuild from data/raw/smoke-001 differs from the reference dataset on disk \
         (data/dataset/smoke-001) at byte {mismatch} (rebuilt {} bytes, reference {} bytes).\n\
         rebuilt:   {}\n\
         reference: {}\n\
         The encoder, the compact record format, or the split RNG (`rand` version) changed \
         without regenerating the dataset. If the change is intentional, rebuild the derived \
         shards from the archival raw corpus:\n\
           cargo run --release -p dutch-blitz-ml --bin build-dataset -- \\\n\
             -i data/raw/smoke-001 -o data/dataset/smoke-001 --seed 428 --dataset-id smoke-001\n\
         then verify with `python3 tools/audit_dataset.py --raw data/raw/smoke-001 \
         --dataset data/dataset/smoke-001`.",
        rebuilt.len(),
        reference.len(),
        excerpt(rebuilt),
        excerpt(reference),
    );
}

/// Lower-case SHA-256 hex digest, matching `shasum -a 256` output.
fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[test]
fn rebuild_smoke001_matches_reference_dataset() {
    let root = workspace_root();
    if !corpus_present_or_loud(&root) {
        return;
    }

    let out = TempDir::new().expect("temp output dir");
    let report = build_dataset(BuildDatasetConfig {
        // The documented regeneration form (`docs/ml.md` §4.2): one directory.
        inputs: vec![root.join("data/raw/smoke-001")],
        output: out.path().to_path_buf(),
        seed: 428,
        dataset_id: Some("smoke-001".into()),
    })
    .unwrap_or_else(|e| panic!("rebuild from archival raw corpus failed: {e}"));

    let reference_dir = root.join("data/dataset/smoke-001");
    for shard in SHARDS {
        let rebuilt = fs::read(out.path().join(shard))
            .unwrap_or_else(|e| panic!("read rebuilt {shard}: {e}"));
        let reference = fs::read(reference_dir.join(shard))
            .unwrap_or_else(|e| panic!("read reference {shard}: {e}"));
        let normalized = if shard == "manifest.json" {
            relativize_manifest(&String::from_utf8_lossy(&rebuilt), &root).into_bytes()
        } else {
            rebuilt
        };
        assert_same_bytes(shard, &normalized, &reference);
    }

    // Byte comparison first, so its actionable rebuild hint survives even when
    // the rebuild itself is incomplete (review finding 9).
    assert_eq!(
        report.excluded_records, 0,
        "rebuild excluded raw records; a non-zero count in the reference dataset is only \
         valid if it was regenerated deliberately (docs/ml.md §4.2)"
    );
    assert_eq!(
        report.skipped_games, 0,
        "rebuild skipped raw games; see docs/ml.md §4.2 before regenerating the reference"
    );
}

/// Ticket 17, review finding 6: `data/` is gitignored, so the tracked
/// `SHA256SUMS` pin is what makes "raw was never edited" verifiable from any
/// clone. Every listed hash must match, every listed file must exist, and
/// every corpus file (except dotfiles and the pin itself) must be listed —
/// one changed raw byte fails here.
#[test]
fn raw_corpus_matches_tracked_sha256sums() {
    let root = workspace_root();
    let raw_dir = root.join("data/raw/smoke-001");
    let pin_path = raw_dir.join(CHECKSUMS);

    if !pin_path.is_file() {
        panic!(
            "tracked raw-corpus pin {} is missing — restore it with \
             `git checkout -- data/raw/smoke-001/SHA256SUMS` (see its header for how to \
             regenerate it after an intentional corpus change)",
            pin_path.display()
        );
    }
    if !corpus_present_or_loud(&root) {
        return;
    }

    let pin = fs::read_to_string(&pin_path)
        .unwrap_or_else(|e| panic!("read {}: {e}", pin_path.display()));
    let mut pinned: Vec<(String, String)> = Vec::new(); // (hash, relative path)
    let mut header_lines = 0usize;
    for line in pin.lines() {
        let line = line.trim_end();
        if line.starts_with('#') {
            header_lines += 1;
            continue;
        }
        if line.is_empty() {
            continue;
        }
        let (hash, name) = line
            .split_once("  ")
            .unwrap_or_else(|| panic!("{}: malformed line {line:?}", pin_path.display()));
        pinned.push((hash.to_ascii_lowercase(), name.to_owned()));
    }
    assert!(
        header_lines > 0,
        "{} must carry its provenance header",
        pin_path.display()
    );
    let pinned_names: HashSet<String> = pinned.iter().map(|(_, name)| name.clone()).collect();
    assert_eq!(
        pinned_names.len(),
        pinned.len(),
        "{} lists a file twice",
        pin_path.display()
    );

    for (hash, name) in &pinned {
        let path = raw_dir.join(name);
        let bytes = fs::read(&path)
            .unwrap_or_else(|e| panic!("pinned corpus file {} unreadable: {e}", path.display()));
        assert_eq!(
            sha256_hex(&bytes),
            *hash,
            "checksum mismatch for {name}: the archival raw corpus changed. Raw is the \
             archival layer and is never edited; if the change is intentional (tickets \
             18/19), regenerate SHA256SUMS per its header and rebuild the reference dataset"
        );
    }

    let on_disk: HashSet<String> = fs::read_dir(&raw_dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", raw_dir.display()))
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_file()))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with('.') && name != CHECKSUMS)
        .collect::<HashSet<_>>();
    assert_eq!(
        on_disk,
        pinned_names,
        "corpus files on disk and {} disagree — a file was added, removed, or renamed \
         without updating the pin",
        pin_path.display()
    );
}

/// Round-1 (ticket 18) item 7a: an all-`.zst` corpus is still corpus-present.
#[test]
fn corpus_present_recognizes_zstd_only_corpus() {
    let tmp = tempfile::TempDir::new().expect("temp dir");
    let raw = tmp.path().join("data/raw/smoke-001");
    let dataset = tmp.path().join("data/dataset/smoke-001");
    std::fs::create_dir_all(&raw).expect("create raw dir");
    std::fs::create_dir_all(&dataset).expect("create dataset dir");
    std::fs::write(dataset.join("manifest.json"), "{}").expect("dataset manifest");

    assert!(
        !corpus_present(tmp.path()),
        "no raw files yet: corpus must look absent"
    );
    std::fs::write(raw.join("428-0.jsonl.zst"), b"not-read-by-this-predicate")
        .expect("write zstd placeholder");
    assert!(
        corpus_present(tmp.path()),
        "a .jsonl.zst-only corpus must count as present"
    );
}

/// Round-1 item 6: the Rust v1 encoder itself (not just the Python
/// mirror) is corpus-proven — every record of the archival seed-428
/// corpus round-trips through `encode_raw_records_v1` → `RawRecordReader`
/// back to the identical decoded records. Data-gated exactly like the
/// rebuild guard above (skips with a notice when `data/` is absent,
/// fails when CI/DUTCH_BLITZ_REQUIRE_DATA demands the corpus).
#[test]
fn smoke_corpus_round_trips_through_rust_v1_codec() {
    use std::io::BufReader;

    let root = workspace_root();
    if !corpus_present_or_loud(&root) {
        return;
    }
    let raw_dir = root.join("data/raw/smoke-001");
    let mut files: Vec<PathBuf> = fs::read_dir(&raw_dir)
        .expect("read smoke corpus dir")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "smoke corpus must contain game files");

    let mut total = 0usize;
    for path in &files {
        let file = fs::File::open(path).expect("open corpus game");
        let reader = RawRecordReader::new(BufReader::new(file));
        let records: Vec<RawRecord> = reader
            .map(|item| {
                serde_json::from_value(item.expect("decode corpus record"))
                    .expect("parse corpus record")
            })
            .collect();
        let lines = encode_raw_records_v1(&records).expect("encode corpus game as v1");
        assert_eq!(
            lines.len(),
            records.len() + 1,
            "{}: v1 output must be header + one line per record",
            path.display()
        );
        let text = lines.join("\n") + "\n";
        let cursor = std::io::Cursor::new(text.into_bytes());
        let decoded: Vec<RawRecord> = RawRecordReader::new(cursor)
            .map(|item| {
                serde_json::from_value(item.expect("decode v1 corpus record"))
                    .expect("parse v1 corpus record")
            })
            .collect();
        assert_eq!(
            decoded,
            records,
            "{}: Rust v1 round-trip must reproduce the corpus records exactly",
            path.display()
        );
        total += records.len();
    }
    assert!(total > 0, "corpus round-trip must cover records");
}

#[test]
fn missing_corpus_is_skipped_unless_required() {
    // Presence (non-empty) of `CI` or `DUTCH_BLITZ_REQUIRE_DATA` is required.
    assert!(!corpus_required(None, None));
    assert!(!corpus_required(Some(OsString::new()), None));
    assert!(corpus_required(Some("true".into()), None));
    assert!(corpus_required(None, Some("1".into())));
    assert!(corpus_required(Some("true".into()), Some(OsString::new())));
    assert!(!corpus_required(
        Some(OsString::new()),
        Some(OsString::new())
    ));
}
