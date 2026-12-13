//! Collector raw JSONL reading (ticket 18): plain `*.jsonl` and
//! zstd-compressed `*.jsonl.zst` (chosen by extension) behind one seam, so
//! `build_dataset` and the policy loader stay format-agnostic and a run may
//! mix both forms. Compression changes only the bytes on disk; the decoded
//! lines (and therefore every record field) are identical.
//!
//! Keep in sync: the `.jsonl.zst`/`zstd` spellings here must match the
//! collector writer constants in `crates/bot/src/bin/collect.rs`
//! (`COMPRESSION_EXTENSION`), the replay reader in
//! `crates/server/src/replay.rs`, and `tools/audit_dataset.py`. The
//! writer→reader contract is pinned by `crates/bot/tests/collect_compression.rs`.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// Per-file ceiling on decoded raw JSONL bytes (ticket 18 round-1 item 11).
/// Legitimate game files are far below this — the largest seed-428 game is
/// ~28 MB decoded — so 512 MiB gives ~18x headroom while still bounding a
/// corrupt/hostile `.zst` expansion. Exceeding it is an *error*, never a
/// silent truncation: callers abort rather than ingest a partial game.
pub(crate) const MAX_RAW_JSONL_DECOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;

/// Counting reader that errors once more than `limit` bytes have been read.
struct CountingReader<R> {
    inner: R,
    limit: u64,
    count: u64,
}

impl<R: Read> Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.count = self.count.saturating_add(n as u64);
        if self.count > self.limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "raw JSONL decompressed size exceeds {} byte limit",
                    self.limit
                ),
            ));
        }
        Ok(n)
    }
}

/// Whether `path` is ingested as collector output: a non-dotfile named
/// `*.jsonl` or `*.jsonl.zst`.
///
/// Directory walks use this to skip `.DS_Store`, the tracked `SHA256SUMS`
/// pin, the collector `manifest.json`, stray notes such as
/// `<seed>-sample.json`, and any other non-JSONL file in a corpus directory;
/// explicit file arguments go through the same filter so a documented
/// `build-dataset -i DIR` invocation cannot ingest something else (and so a
/// binary file aborts with "no input files" instead of "stream did not
/// contain valid UTF-8"). See ticket 17, review finding 5.
pub(crate) fn is_raw_jsonl(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    // Keep in sync with collect.rs `COMPRESSION_EXTENSION` (see module doc).
    !name.starts_with('.') && (name.ends_with(".jsonl") || name.ends_with(".jsonl.zst"))
}

/// Whether `path` is a zstd-compressed raw JSONL file (`.jsonl.zst`).
/// Keep in sync with collect.rs `COMPRESSION_EXTENSION` (see module doc).
pub(crate) fn is_zstd_raw_jsonl(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name.ends_with(".jsonl.zst"))
}

/// Sort, exact-dedupe, then keep ONE file per logical game path: `N.jsonl`
/// and its compressed twin `N.jsonl.zst` share a logical name (the `.zst`
/// suffix stripped), so a directory carrying both forms ingests the game
/// once. Sorted order makes plain `.jsonl` win over `.jsonl.zst`
/// deterministically (it sorts first). Round-1 item 9.
pub(crate) fn dedupe_raw_files(mut files: Vec<PathBuf>) -> Vec<PathBuf> {
    files.sort();
    files.dedup();
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::with_capacity(files.len());
    for file in files {
        let display = file.display().to_string();
        let logical = display
            .strip_suffix(".zst")
            .map_or_else(|| display.clone(), str::to_owned);
        if seen.insert(logical) {
            out.push(file);
        }
    }
    out
}

/// Open a raw collector file as a byte reader, decompressing transparently
/// when the name ends in `.jsonl.zst`, bounded by
/// [`MAX_RAW_JSONL_DECOMPRESSED_BYTES`] decoded bytes.
pub(crate) fn open_raw_jsonl(path: &Path) -> io::Result<Box<dyn Read + Send>> {
    open_raw_jsonl_with_limit(path, MAX_RAW_JSONL_DECOMPRESSED_BYTES)
}

/// [`open_raw_jsonl`] with an explicit decoded-size limit (for tests).
pub(crate) fn open_raw_jsonl_with_limit(
    path: &Path,
    limit: u64,
) -> io::Result<Box<dyn Read + Send>> {
    let file = File::open(path)?;
    let inner: Box<dyn Read + Send> = if is_zstd_raw_jsonl(path) {
        Box::new(zstd::stream::read::Decoder::new(file)?)
    } else {
        Box::new(file)
    };
    Ok(Box::new(CountingReader {
        inner,
        limit,
        count: 0,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn write_text(path: &Path, text: &str, compressed: bool) {
        if compressed {
            let file = File::create(path).unwrap();
            let mut encoder = zstd::stream::write::Encoder::new(file, 3).unwrap();
            encoder.write_all(text.as_bytes()).unwrap();
            encoder.finish().unwrap();
        } else {
            std::fs::write(path, text).unwrap();
        }
    }

    /// Round-1 item 11: the decompressed ceiling errors (never truncates)
    /// for both plain and zstd files, and reads fully under the limit.
    #[test]
    fn decompressed_limit_errors_past_the_ceiling() {
        let tmp = tempfile::tempdir().unwrap();
        let text = "123456789"; // 9 bytes
        for compressed in [false, true] {
            let name = if compressed { "g.jsonl.zst" } else { "g.jsonl" };
            let path = tmp.path().join(name);
            write_text(&path, text, compressed);

            let mut bounded = open_raw_jsonl_with_limit(&path, 8).unwrap();
            let mut buf = Vec::new();
            let error = bounded
                .read_to_end(&mut buf)
                .expect_err("reading past the ceiling must error");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(
                error.to_string().contains("byte limit"),
                "error must name the limit, got: {error}"
            );

            let mut roomy = open_raw_jsonl_with_limit(&path, 64).unwrap();
            let mut decoded = Vec::new();
            roomy.read_to_end(&mut decoded).unwrap();
            assert_eq!(decoded, text.as_bytes());
        }
    }

    /// Round-1 item 9: logical dedupe keeps the plain twin (sorts first).
    #[test]
    fn dedupe_keeps_one_file_per_logical_game() {
        let files = dedupe_raw_files(vec![
            PathBuf::from("b.jsonl.zst"),
            PathBuf::from("a.jsonl.zst"),
            PathBuf::from("a.jsonl"),
            PathBuf::from("a.jsonl"),
        ]);
        assert_eq!(
            files,
            vec![PathBuf::from("a.jsonl"), PathBuf::from("b.jsonl.zst")]
        );
    }
}
