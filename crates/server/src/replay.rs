//! Read-only collector replay catalog, resolver, and frame builder.

use std::{
    collections::HashMap,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use axum::{
    extract::{Path as PathParam, State},
    Json,
};
use dutch_blitz_protocol::{GameAction, GamePhase, PlayerScoreView, PublicGameView};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::task::JoinError;

use crate::{
    activity::{describe_action_by_player_id, describe_rejected_action_by_player_id},
    app::AppState,
    error::ApiError,
    game::{rfc3339_now, ActivityEvent, ActivityPlayer},
};

/// Ceiling on a replay game's *decompressed* size (ticket 18): for plain
/// `.jsonl` that equals the on-disk size (checked from metadata); for
/// `.jsonl.zst` the decoded stream is capped while reading, so a small
/// compressed file cannot expand without bound.
const MAX_REPLAY_BYTES: u64 = 128 * 1024 * 1024;
const TAIL_BYTES: u64 = 64 * 1024;
/// Conservative ceiling for a manifest-controlled game count.
const MAX_GAMES_PER_RUN: u32 = 10_000;
/// Per-game manifest budget for the derived manifest cap below. A compact
/// ticket-18 game summary (file name, four scores, winners, counts) is well
/// under 1 KiB; 2 KiB/game is generous headroom over the collector's compact
/// (non-pretty) manifest writing.
const MAX_MANIFEST_BYTES_PER_GAME: u64 = 2_048;
/// Fixed manifest overhead (seed/games/compression/settings) in the cap.
const MAX_MANIFEST_BASE_BYTES: u64 = 64 * 1024;
/// Manifest-read ceiling derived from the game cap (ticket 18 round-1
/// item 5): a summaries-bearing manifest for `MAX_GAMES_PER_RUN` games must
/// fit, while the bound stays hostile-manifest-safe (~20 MiB at the cap).
/// The read itself is bounded by this value (see `read_manifest`).
const MAX_MANIFEST_BYTES: u64 =
    MAX_MANIFEST_BASE_BYTES + MAX_GAMES_PER_RUN as u64 * MAX_MANIFEST_BYTES_PER_GAME;
/// Total tail bytes one game listing may read across all games.
const MAX_LISTING_TAIL_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Deserialize)]
struct Manifest {
    seed: u64,
    games: u32,
    /// Compression recorded by ticket-18 collectors; absent on legacy runs.
    #[serde(default)]
    compression: Option<ManifestCompression>,
    /// Per-game end summaries recorded by ticket-18 collectors, so listing
    /// never has to open (let alone tail-seek) a compressed game file.
    /// Absent/empty on legacy runs, which keep the tail-read fallback.
    #[serde(default)]
    game_summaries: Vec<GameSummary>,
    /// Raw record format version recorded by ticket-19 collectors (`1` for
    /// header/seat/tuple records, `0` for explicit rollback output).
    /// Absent on legacy runs; informational only — game files are decoded
    /// by their own header records, never by this field.
    #[serde(default)]
    format_version: Option<u32>,
}

/// Ticket-18 collector compression provenance (`manifest.json` field).
/// Informational except `extension`, which orders file-format candidates.
#[derive(Debug, Deserialize)]
struct ManifestCompression {
    #[allow(dead_code)]
    format: String,
    extension: String,
    #[allow(dead_code)]
    level: Option<i32>,
}

/// One per-game end summary in a ticket-18 collector manifest. Mirrors the
/// collector's `game_end` record fields plus the record/step counts.
#[derive(Debug, Clone, Deserialize)]
struct GameSummary {
    index: u32,
    file: String,
    #[serde(default)]
    #[allow(dead_code)]
    records: Option<u64>,
    #[serde(default)]
    steps: Option<u64>,
    #[serde(default)]
    scores: Vec<PlayerScoreView>,
    #[serde(default)]
    winners: Vec<String>,
    #[serde(default)]
    #[allow(dead_code)]
    blitzer: Option<String>,
}

/// Distinguishes a missing/unreadable manifest from a manifest whose declared
/// values are outside the replay limits, so existing error codes are kept.
#[derive(Debug)]
enum ManifestError {
    Unavailable,
    Invalid(ApiError),
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind")]
enum ReplayRecord {
    #[serde(rename = "transition")]
    Transition(Box<TransitionRecord>),
    #[serde(rename = "game_end")]
    GameEnd(GameEndRecord),
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Deserialize)]
struct TransitionRecord {
    game_id: String,
    #[serde(rename = "seed")]
    _seed: u64,
    round: u32,
    #[serde(rename = "step")]
    _step: u64,
    player_id: String,
    #[serde(rename = "seat")]
    _seat: u8,
    #[serde(rename = "policy")]
    _policy: String,
    observation_before: PublicGameView,
    candidates: Vec<CandidateRecord>,
    chosen: GameAction,
    accepted: bool,
    observation_after: PublicGameView,
}

#[derive(Debug, Deserialize, Serialize)]
struct CandidateRecord {
    label: String,
    action: GameAction,
}

#[derive(Debug, Deserialize)]
struct GameEndRecord {
    game_id: String,
    #[serde(rename = "seed")]
    _seed: u64,
    finished: bool,
    scores: Vec<PlayerScoreView>,
    winners: Vec<String>,
    blitzer: Option<String>,
    /// Optional terminal state version; older records omit it.
    #[serde(default)]
    state_version: Option<u64>,
}

#[derive(Debug, Default)]
struct TailInfo {
    steps: Option<u64>,
    winner: Option<String>,
}

/// One collector run discovered in the replay root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunListing {
    /// Directory name of the run.
    pub name: String,
    /// Seed recorded in the run manifest.
    pub seed: u64,
    /// Number of games recorded in the run manifest.
    pub games: u32,
}

/// One collector game discovered in a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GameListing {
    /// Zero-based collector game index.
    pub index: u32,
    /// Game file name inside the run directory (`.jsonl` or `.jsonl.zst`).
    pub file: String,
    /// On-disk size of the game file in bytes (compressed size for `.zst`).
    pub size: u64,
    /// Highest transition step: from the manifest summary (ticket 18) when
    /// present, else the file's 64 KiB tail for legacy plain runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steps: Option<u64>,
    /// Winner names from the manifest summary or the file's 64 KiB tail.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub winner: Option<String>,
}

/// One paced activity frame in a replay.
#[derive(Debug, Clone)]
pub struct ReplayFrame {
    /// One-based frame number, used as the SSE event id.
    pub seq: u64,
    /// Activity event emitted for this frame.
    pub event: ActivityEvent,
    /// Public view left behind by this frame.
    pub view: Arc<PublicGameView>,
    /// Public state version represented by this frame.
    pub state_version: u64,
}

impl ReplayFrame {
    /// Returns this frame's event stamped at emission time.
    ///
    /// Parsed frames keep the parse-time timestamp in `event.ts` for
    /// inspection, but spec line 99 requires synthetic emission time. Ticket
    /// 04's SSE producer calls this seam instead of using `frame.event`
    /// directly, so each replay gets fresh timestamps when it is streamed.
    pub(crate) fn emitted_event(&self) -> ActivityEvent {
        let mut event = self.event.clone();
        event.ts = rfc3339_now();
        event
    }
}

/// A parsed collector game ready for paced playback.
#[derive(Debug, Clone)]
pub struct ReplayData {
    /// Public view at the start of the game.
    pub snapshot: Arc<PublicGameView>,
    /// The authoritative SSE sequence, including the final `game_ended` frame.
    pub frames: Vec<ReplayFrame>,
    /// The final `game_ended` event, identical to the last frame's event.
    ///
    /// Kept for the ticket's data shape and easy inspection. Only `frames`
    /// should be streamed; emitting this field as well would duplicate the end
    /// event.
    pub game_end: Option<ActivityEvent>,
}

/// Whether `path` is a zstd-compressed collector game file (`.jsonl.zst`).
/// Keep in sync with collect.rs `COMPRESSION_EXTENSION`, ml `raw_io.rs`,
/// and `tools/audit_dataset.py` (ticket 18 round-1 item 13f).
fn is_zstd_game_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".jsonl.zst"))
}

/// Whether `name` is a plain file name (single normal component, no
/// separators/absolute/dot segments), mirroring `validate_run_name`'s rule.
/// Manifest-supplied summary file names must pass this before being joined
/// onto a run directory or echoed as a listing file (round-1 item 12a).
fn is_plain_file_name(name: &str) -> bool {
    if name.is_empty() || name.contains('/') || name.contains('\\') {
        return false;
    }
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

/// Candidate file names for game `index` in preference order: the manifest
/// summary's recorded name first (only when it is a plain file name), then
/// the extension the manifest declares (ticket-18 collectors declare
/// `.jsonl.zst` — keep this spelling in sync with collect.rs/raw_io.rs),
/// then the other form. Legacy manifests declare neither, so plain `.jsonl`
/// stays first and a stray `.jsonl.zst` still resolves as a fallback.
fn game_file_candidates(
    manifest: &Manifest,
    index: u32,
    summary: Option<&GameSummary>,
) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    let mut push = |name: String| {
        if !candidates.contains(&name) {
            candidates.push(name);
        }
    };
    if let Some(summary) = summary {
        if is_plain_file_name(&summary.file) {
            push(summary.file.clone());
        }
    }
    let declared_zstd = manifest
        .compression
        .as_ref()
        .is_some_and(|compression| compression.extension == ".jsonl.zst");
    let (first, second) = if declared_zstd {
        (".jsonl.zst", ".jsonl")
    } else {
        (".jsonl", ".jsonl.zst")
    };
    push(format!("{}-{index}{first}", manifest.seed));
    push(format!("{}-{index}{second}", manifest.seed));
    candidates
}

/// Display winner for a manifest summary, mirroring the tail reader's
/// game-end mapping (winner player ids → score names, joined with `, `).
fn summary_winner(summary: &GameSummary) -> Option<String> {
    if summary.winners.is_empty() {
        return None;
    }
    let names: Vec<String> = summary
        .winners
        .iter()
        .map(|id| {
            summary
                .scores
                .iter()
                .find(|score| score.player_id == *id)
                .map_or_else(|| id.clone(), |score| score.name.clone())
        })
        .collect();
    Some(names.join(", "))
}

/// Discovers and resolves collector runs beneath a configured root.
#[derive(Debug, Clone)]
pub struct ReplayCatalog {
    root: PathBuf,
}

impl ReplayCatalog {
    /// Builds a catalog rooted at `root`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Lists runs containing a readable manifest, sorted by name.
    ///
    /// Directory scanning and manifest reads are offloaded here so callers
    /// cannot accidentally block a Tokio worker with catalog I/O.
    pub async fn list_runs(&self) -> Result<Vec<RunListing>, ApiError> {
        let catalog = self.clone();
        tokio::task::spawn_blocking(move || catalog.list_runs_sync())
            .await
            .map_err(|error| join_error("replay catalog", error))?
    }

    fn list_runs_sync(&self) -> Result<Vec<RunListing>, ApiError> {
        let Ok(root) = self.root.canonicalize() else {
            return Ok(Vec::new());
        };
        let Ok(entries) = fs::read_dir(&root) else {
            return Ok(Vec::new());
        };
        let entries = entries
            .flatten()
            .map(|entry| (entry.path(), entry.file_name()))
            .collect::<Vec<_>>();
        Ok(self.list_runs_from_entries(&root, entries))
    }

    /// Shared entry-processing path used by `list_runs_sync`; taking explicit
    /// names also lets unit tests exercise unnameable entries on filesystems
    /// that reject non-UTF-8 directory names.
    fn list_runs_from_entries(
        &self,
        root: &Path,
        entries: impl IntoIterator<Item = (PathBuf, std::ffi::OsString)>,
    ) -> Vec<RunListing> {
        let mut runs = Vec::new();
        for (path, file_name) in entries {
            let Some(name) = utf8_run_name(&file_name) else {
                // A run that cannot be named in UTF-8 cannot be addressed by
                // the JSON API, so it is not listed.
                continue;
            };
            let Ok(canonical) = path.canonicalize() else {
                continue;
            };
            if !canonical.starts_with(root) || !canonical.is_dir() {
                continue;
            }
            let Ok(manifest) = read_manifest(&canonical) else {
                continue;
            };
            runs.push(RunListing {
                name,
                seed: manifest.seed,
                games: manifest.games,
            });
        }
        runs.sort_by(|left, right| left.name.cmp(&right.name));
        runs
    }

    /// Lists the games declared by a run's manifest.
    ///
    /// As with [`Self::list_runs`], all blocking catalog work stays behind
    /// this async seam.
    pub async fn list_games(&self, run: &str) -> Result<Vec<GameListing>, ApiError> {
        let (catalog, run) = (self.clone(), run.to_owned());
        tokio::task::spawn_blocking(move || catalog.list_games_sync(&run))
            .await
            .map_err(|error| join_error("replay catalog", error))?
    }

    fn list_games_sync(&self, run: &str) -> Result<Vec<GameListing>, ApiError> {
        self.list_games_with_tail_budget(run, MAX_LISTING_TAIL_BYTES)
    }

    fn list_games_with_tail_budget(
        &self,
        run: &str,
        mut tail_budget: u64,
    ) -> Result<Vec<GameListing>, ApiError> {
        let (run_dir, manifest) = self.read_run(run)?;
        // Build the summary lookup once per run (round-1 item 13a); on
        // duplicate indices the first summary wins, matching the old `find`.
        let mut summary_by_index: std::collections::HashMap<u32, &GameSummary> =
            std::collections::HashMap::new();
        for summary in &manifest.game_summaries {
            summary_by_index.entry(summary.index).or_insert(summary);
        }
        let mut games = Vec::new();
        for index in 0..manifest.games {
            let summary = summary_by_index.get(&index).copied();
            let candidates = game_file_candidates(&manifest, index, summary);
            // First candidate that exists under the root wins; listing only
            // stats it (never opens a compressed game file, ticket 18). When
            // none exists the preferred candidate name is reported with
            // size 0, preserving the legacy missing-file listing shape.
            let mut file = candidates[0].clone();
            let mut size = 0u64;
            let mut resolved: Option<PathBuf> = None;
            for candidate in &candidates {
                if let Ok(path) = self.confine(&run_dir.join(candidate)) {
                    if let Ok(metadata) = fs::metadata(&path) {
                        if metadata.is_file() {
                            file = candidate.clone();
                            size = metadata.len();
                            resolved = Some(path);
                            break;
                        }
                    }
                }
            }
            // Summary first: steps/winner come from the manifest and consume
            // no tail budget. Legacy plain files fall back to the bounded
            // tail read below; compressed files without a summary cannot be
            // tail-sought, so they simply omit the best-effort fields (the
            // 0..manifest.games contract still holds, as when the budget is
            // spent).
            let tail = if let Some(summary) = summary {
                TailInfo {
                    steps: summary.steps,
                    winner: summary_winner(summary),
                }
            } else if tail_budget > 0
                && resolved
                    .as_ref()
                    .is_some_and(|path| !is_zstd_game_path(path))
            {
                let tail = resolved
                    .as_ref()
                    .and_then(|path| read_tail(path).ok())
                    .unwrap_or_default();
                tail_budget = tail_budget.saturating_sub(size.min(TAIL_BYTES));
                tail
            } else {
                TailInfo::default()
            };
            games.push(GameListing {
                index,
                file,
                size,
                steps: tail.steps,
                winner: tail.winner,
            });
        }
        Ok(games)
    }

    /// Resolves a run and game index to a JSONL path inside the replay root.
    pub fn resolve_game(&self, run: &str, index: u32) -> Result<PathBuf, ApiError> {
        let (run_dir, manifest) = self.read_run(run)?;
        if index >= manifest.games {
            return Err(ApiError::replay_not_found(format!(
                "replay game {index} is not in run {run:?}"
            )));
        }
        // Try candidates in preference order (summary name, declared
        // extension, other extension). A candidate that exists but cannot
        // be confined keeps its error (e.g. a symlink escaping the root);
        // a simply-absent candidate falls through to the next form.
        let summary = manifest
            .game_summaries
            .iter()
            .find(|summary| summary.index == index);
        for candidate in game_file_candidates(&manifest, index, summary) {
            let path = run_dir.join(&candidate);
            match self.confine(&path) {
                Ok(confined) if confined.is_file() => return Ok(confined),
                Ok(_) => {}
                Err(error) if path.symlink_metadata().is_ok() => return Err(error),
                Err(_) => {}
            }
        }
        Err(ApiError::replay_not_found(format!(
            "replay game {index} is missing from run {run:?}"
        )))
    }

    /// Parses a resolved game on a blocking worker thread.
    pub async fn load_game(&self, run: &str, index: u32) -> Result<ReplayData, ApiError> {
        let (catalog, run, index) = (self.clone(), run.to_owned(), index);
        let path = tokio::task::spawn_blocking(move || catalog.resolve_game(&run, index))
            .await
            .map_err(|error| join_error("replay resolver", error))??;
        tokio::task::spawn_blocking(move || parse_game_file(path))
            .await
            .map_err(|error| join_error("replay parser", error))?
    }

    fn read_run(&self, run: &str) -> Result<(PathBuf, Manifest), ApiError> {
        validate_run_name(run)?;
        let root = self
            .root
            .canonicalize()
            .map_err(|_| ApiError::replay_not_found("the configured replay root is unavailable"))?;
        let run_dir = self.confine(&root.join(run))?;
        let manifest = match read_manifest(&run_dir) {
            Ok(manifest) => manifest,
            Err(ManifestError::Unavailable) => {
                return Err(ApiError::replay_not_found(format!(
                    "run {run:?} has no readable manifest.json"
                )));
            }
            Err(ManifestError::Invalid(error)) => return Err(error),
        };
        Ok((run_dir, manifest))
    }

    fn confine(&self, path: &Path) -> Result<PathBuf, ApiError> {
        let root = self
            .root
            .canonicalize()
            .map_err(|_| ApiError::replay_not_found("the configured replay root is unavailable"))?;
        let canonical = path.canonicalize().map_err(|_| {
            tracing::warn!(path = %path.display(), "replay path is unavailable");
            ApiError::replay_not_found("replay path is unavailable")
        })?;
        if !canonical.starts_with(&root) {
            tracing::warn!(path = %path.display(), "replay path escapes the replay root");
            return Err(ApiError::invalid_replay_ref(
                "replay path escapes the replay root",
            ));
        }
        Ok(canonical)
    }
}

fn utf8_run_name(name: &std::ffi::OsStr) -> Option<String> {
    name.to_str().map(str::to_owned)
}

fn validate_manifest(manifest: &Manifest) -> Result<(), ApiError> {
    // Round-1 item 13: only known raw format versions are acceptable in
    // a run manifest (absent = legacy v0, always fine).
    if let Some(version) = manifest.format_version {
        if version > 1 {
            tracing::warn!(
                format_version = version,
                "replay manifest declares an unsupported raw format version"
            );
            return Err(ApiError::replay_invalid(format!(
                "run manifest declares unsupported format_version {version}"
            )));
        }
    }
    if manifest.games > MAX_GAMES_PER_RUN {
        tracing::warn!(
            games = manifest.games,
            "replay manifest exceeds the game cap"
        );
        return Err(ApiError::replay_invalid(format!(
            "run manifest declares more than {MAX_GAMES_PER_RUN} games"
        )));
    }
    if manifest.game_summaries.len() > manifest.games as usize {
        tracing::warn!(
            games = manifest.games,
            summaries = manifest.game_summaries.len(),
            "replay manifest declares more game summaries than games"
        );
        return Err(ApiError::replay_invalid(
            "run manifest declares more game summaries than games",
        ));
    }
    Ok(())
}

pub(crate) fn validate_run_name(run: &str) -> Result<(), ApiError> {
    // Path::components() collapses trailing separators and `.` segments, so
    // reject literal separators and dot segments before using it.
    if run.is_empty()
        || run.contains('/')
        || run.contains('\\')
        || run
            .split(['/', '\\'])
            .any(|segment| segment == "." || segment == "..")
        || Path::new(run).is_absolute()
    {
        return Err(ApiError::invalid_replay_ref("invalid replay run name"));
    }
    let mut components = Path::new(run).components();
    let valid =
        matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none();
    if !valid {
        return Err(ApiError::invalid_replay_ref("invalid replay run name"));
    }
    Ok(())
}

fn join_error(context: &str, error: JoinError) -> ApiError {
    ApiError::internal(format!("{context} task failed: {error}"))
}

fn read_manifest(run_dir: &Path) -> Result<Manifest, ManifestError> {
    // Bounded read: never pull more than the (derived) cap + 1 into memory,
    // even for a hostile oversized manifest file.
    let file = File::open(run_dir.join("manifest.json")).map_err(|_| ManifestError::Unavailable)?;
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ManifestError::Unavailable)?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        tracing::warn!(
            bytes = bytes.len(),
            "replay manifest exceeds the byte limit"
        );
        return Err(ManifestError::Invalid(ApiError::replay_invalid(format!(
            "run manifest exceeds the {MAX_MANIFEST_BYTES} byte limit"
        ))));
    }
    let manifest = serde_json::from_slice(&bytes).map_err(|_| ManifestError::Unavailable)?;
    // Enforced on every read path, including run listing.
    validate_manifest(&manifest).map_err(ManifestError::Invalid)?;
    Ok(manifest)
}

fn read_tail(path: &Path) -> Result<TailInfo, std::io::Error> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    let skipped = length.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(skipped))?;
    let mut bytes = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let mut lines = text.lines();
    if skipped > 0 {
        // The first line may start before the tail window.
        let _ = lines.next();
    }

    let mut info = TailInfo::default();
    for line in lines {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if value["kind"] == "transition" {
            if let Some(step) = value["step"].as_u64() {
                info.steps = Some(step);
            }
        } else if value["kind"] == "game_end" {
            if let Some(winners) = value["winners"].as_array() {
                // Winners are player UUIDs in v0 records and seat numbers
                // in v1 records (ticket 19); resolve either form through
                // the recorded scores (`player_id` resp. `seat`). This
                // tail reader is a legacy fallback — ticket-19 runs carry
                // manifest summaries, so listing normally never gets here.
                let names: Vec<String> = winners
                    .iter()
                    .filter_map(|winner| {
                        let name = value["scores"].as_array().and_then(|scores| {
                            scores
                                .iter()
                                .find(|score| match winner {
                                    Value::String(id) => score["player_id"] == *id,
                                    Value::Number(seat) => {
                                        score["seat"] == Value::Number(seat.clone())
                                    }
                                    _ => false,
                                })
                                .and_then(|score| score["name"].as_str())
                                .map(str::to_owned)
                        });
                        // Item 14: an unresolved numeric (seat-form)
                        // winner still displays, seat-derived, instead
                        // of being silently omitted.
                        name.or_else(|| match winner {
                            Value::String(id) => Some(id.clone()),
                            Value::Number(seat) => Some(format!("seat {seat}")),
                            _ => None,
                        })
                    })
                    .collect();
                if !names.is_empty() {
                    info.winner = Some(names.join(", "));
                }
            }
        }
    }
    Ok(info)
}

fn parse_game_file(path: PathBuf) -> Result<ReplayData, ApiError> {
    parse_game_file_with_limit(path, MAX_REPLAY_BYTES)
}

fn parse_game_file_with_limit(
    path: PathBuf,
    max_decompressed_bytes: u64,
) -> Result<ReplayData, ApiError> {
    let metadata = fs::metadata(&path).map_err(|error| {
        tracing::warn!(path = %path.display(), %error, "replay file is unavailable");
        ApiError::replay_not_found("replay file is unavailable")
    })?;
    let compressed = is_zstd_game_path(&path);
    // Plain files: decompressed size == on-disk size, so the metadata check
    // rejects oversized files without reading them. Compressed files: the
    // on-disk size says nothing about the expansion, so the cap is enforced
    // on the decoded stream below instead.
    if !compressed && metadata.len() > max_decompressed_bytes {
        return Err(ApiError::replay_invalid(format!(
            "replay file exceeds the {} byte limit",
            max_decompressed_bytes
        )));
    }
    // Stage the open separately from decoder construction (round-1 item
    // 12b): OS-level open failures are not-found for both forms; only
    // decoder-stage failures earn the zstd-format message.
    let file = File::open(&path).map_err(|error| {
        tracing::warn!(path = %path.display(), %error, "replay file could not be read");
        ApiError::replay_not_found("replay file could not be read")
    })?;
    let reader: Box<dyn Read + Send> = if compressed {
        Box::new(zstd::stream::read::Decoder::new(file).map_err(|error| {
            tracing::warn!(path = %path.display(), %error, "replay file could not be read");
            ApiError::replay_invalid(format!("replay file is not a valid zstd stream: {error}"))
        })?)
    } else {
        Box::new(file)
    };
    let mut bytes = Vec::new();
    reader
        .take(max_decompressed_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| {
            tracing::warn!(path = %path.display(), %error, "replay file could not be read");
            if compressed {
                ApiError::replay_invalid(format!(
                    "replay file could not be decompressed as zstd: {error}"
                ))
            } else {
                ApiError::replay_not_found("replay file could not be read")
            }
        })?;
    if bytes.len() as u64 > max_decompressed_bytes {
        return Err(ApiError::replay_invalid(format!(
            "replay file exceeds the {} byte limit",
            max_decompressed_bytes
        )));
    }
    let text = String::from_utf8(bytes).map_err(|error| {
        ApiError::replay_invalid(format!("replay file is not UTF-8: {}", error.utf8_error()))
    })?;

    let records = parse_records(&text)?;

    let mut snapshot: Option<Arc<PublicGameView>> = None;
    let mut last_view: Option<Arc<PublicGameView>> = None;
    let mut frames = Vec::new();

    for record in records {
        match record {
            ReplayRecord::Transition(transition) => {
                let transition = *transition;
                let before = Arc::new(transition.observation_before);
                let after = Arc::new(transition.observation_after);
                if snapshot.is_none() {
                    snapshot = Some(Arc::clone(&before));
                }

                let (kind, summary, mut details) = if transition.accepted {
                    let (summary, details) = describe_action_by_player_id(
                        &transition.chosen,
                        &before,
                        &after,
                        &transition.player_id,
                    );
                    ("action", summary, details)
                } else {
                    let (summary, details) = describe_rejected_action_by_player_id(
                        &transition.chosen,
                        &before,
                        &after,
                        &transition.player_id,
                    );
                    ("action_rejected", summary, details)
                };
                strip_hidden_details(&mut details);
                if !transition.accepted {
                    // Only the replay adapter adds the candidate list; the
                    // live activity details keep their original shape.
                    details["candidates"] = json!(transition
                        .candidates
                        .iter()
                        .map(public_candidate)
                        .collect::<Vec<_>>());
                }
                let state_version = if transition.accepted {
                    after.state_version
                } else {
                    before.state_version
                };
                let seq = frame_seq(&frames);
                let event = ActivityEvent {
                    seq,
                    ts: rfc3339_now(),
                    game_id: transition.game_id.clone(),
                    round: transition.round,
                    kind: kind.to_owned(),
                    state_version,
                    player: Some(ActivityPlayer {
                        id: transition.player_id.clone(),
                        name: before.player_name(&transition.player_id),
                    }),
                    summary,
                    details,
                };
                frames.push(ReplayFrame {
                    seq,
                    event,
                    view: Arc::clone(&after),
                    state_version,
                });

                if after.phase == GamePhase::RoundOver {
                    let seq = frame_seq(&frames);
                    // The frame's public view is the sole authority for the
                    // blitzer: details mirror `after.blitzer` exactly (a
                    // blitz names the player, a stall records null). The
                    // terminal `game_end` record's blitzer must NOT be
                    // substituted here — it belongs to the final round only,
                    // and the acting player is not necessarily a blitzer.
                    // Under-recorded final rounds still surface their
                    // blitzer on the `game_ended` frame's view.
                    let blitzer = after.blitzer.clone();
                    let event = ActivityEvent {
                        seq,
                        ts: rfc3339_now(),
                        game_id: transition.game_id,
                        round: transition.round,
                        kind: "round_ended".to_owned(),
                        state_version: after.state_version,
                        player: None,
                        summary: "Round ended".to_owned(),
                        details: json!({"blitzer": blitzer}),
                    };
                    frames.push(ReplayFrame {
                        seq,
                        event,
                        view: Arc::clone(&after),
                        state_version: after.state_version,
                    });
                }
                last_view = Some(after);
            }
            ReplayRecord::GameEnd(end) => {
                // Clone the last public view, then apply the terminal record.
                // The public view has no separate `finished` flag, so the
                // record's `finished: true` is reflected by phase Finished
                // (and in the event details).
                let mut view = last_view.as_deref().map_or_else(
                    || PublicGameView::waiting(end.game_id.clone(), 0),
                    |view| (*view).clone(),
                );
                if end.finished {
                    view.phase = GamePhase::Finished;
                }
                view.scores = end.scores.clone();
                view.winners = end.winners.clone();
                view.blitzer = end.blitzer.clone();
                let next_version = view.state_version.saturating_add(1);
                view.state_version = end
                    .state_version
                    .map_or(next_version, |recorded| recorded.max(next_version));
                let view = Arc::new(view);
                if snapshot.is_none() {
                    snapshot = Some(Arc::clone(&view));
                }
                let winners: Vec<String> =
                    end.winners.iter().map(|id| view.player_name(id)).collect();
                let seq = frame_seq(&frames);
                let event = ActivityEvent {
                    seq,
                    ts: rfc3339_now(),
                    game_id: end.game_id,
                    round: view.round,
                    kind: "game_ended".to_owned(),
                    state_version: view.state_version,
                    player: None,
                    summary: "Game ended".to_owned(),
                    details: json!({"winners": winners, "finished": end.finished}),
                };
                frames.push(ReplayFrame {
                    seq,
                    event,
                    view: Arc::clone(&view),
                    state_version: view.state_version,
                });
                last_view = Some(view);
            }
            ReplayRecord::Unknown => {}
        }
    }

    let snapshot = snapshot.unwrap_or_else(|| Arc::new(PublicGameView::waiting("unknown", 0)));
    // `frames` is the single authoritative stream; this is the same event as
    // its final frame, not a second copy to emit.
    let game_end = frames
        .last()
        .filter(|frame| frame.event.kind == "game_ended")
        .map(|frame| frame.event.clone());
    Ok(ReplayData {
        snapshot,
        frames,
        game_end,
    })
}

fn invalid_record(index: usize, error: impl std::fmt::Display) -> ApiError {
    ApiError::replay_invalid(format!(
        "invalid replay record on line {}: {error}",
        index + 1
    ))
}

// Ticket-19 v1 decode for replay. This mirrors the canonical
// implementation in `crates/ml/src/dataset/raw_io.rs` (the
// `RawRecordReader` / `decode_record_value` pair). The server cannot
// depend on the ml crate (the dependency runs the other way), so the
// header seat map, `[seat, color, number]` card tuple decoding,
// seat-form action `card_id` decoding, and game_end seat resolution are
// duplicated here and pinned by `v1_game_builds_identical_frames_to_v0`.
// Keep the two implementations in sync.
const V1_COLOR_NAMES: [&str; 4] = ["blue", "red", "yellow", "green"];

fn v1_header_player(header: &HashMap<u8, String>, seat: &Value) -> Result<String, String> {
    let seat_u64 = seat
        .as_u64()
        .ok_or_else(|| format!("seat reference {seat} is not an unsigned integer"))?;
    let seat_u8 =
        u8::try_from(seat_u64).map_err(|_| format!("seat reference {seat} is out of range"))?;
    header
        .get(&seat_u8)
        .cloned()
        .ok_or_else(|| format!("seat {seat_u8} is not present in the v1 header seat map"))
}

fn v1_decode_card_tuple(value: &Value, header: &HashMap<u8, String>) -> Result<Value, String> {
    let parts = value
        .as_array()
        .ok_or_else(|| format!("v1 card {value} is not a [seat, color, number] tuple"))?;
    if parts.len() != 3 {
        return Err(format!(
            "v1 card tuple {value} does not have exactly 3 elements"
        ));
    }
    let owner = v1_header_player(header, &parts[0])?;
    let color = parts[1]
        .as_str()
        .ok_or_else(|| format!("v1 card color {} is not a string", parts[1]))?;
    if !V1_COLOR_NAMES.contains(&color) {
        return Err(format!(
            "v1 card color {color:?} is not one of {V1_COLOR_NAMES:?}"
        ));
    }
    let number = parts[2]
        .as_u64()
        .ok_or_else(|| format!("v1 card number {} is not an unsigned integer", parts[2]))?;
    if number > u64::from(u8::MAX) {
        return Err(format!("v1 card number {number} is out of u8 range"));
    }
    Ok(json!({
        "id": format!("{owner}:{color}:{number}"),
        "owner": owner,
        "color": color,
        "number": number,
    }))
}

fn v1_decode_card_position(value: &Value, header: &HashMap<u8, String>) -> Result<Value, String> {
    match value {
        Value::Null | Value::Object(_) => Ok(value.clone()),
        Value::Array(_) => v1_decode_card_tuple(value, header),
        other => Err(format!(
            "v1 card position {other} is not null, a card object, or a tuple"
        )),
    }
}

fn v1_decode_seat_ref(value: &Value, header: &HashMap<u8, String>) -> Result<Value, String> {
    match value {
        Value::Null | Value::String(_) => Ok(value.clone()),
        Value::Number(_) => Ok(json!(v1_header_player(header, value)?)),
        other => Err(format!(
            "player reference {other} is neither a seat, a player id, nor null"
        )),
    }
}

fn v1_decode_view(value: &Value, header: &HashMap<u8, String>) -> Result<Value, String> {
    let mut out = value.clone();
    let obj = out
        .as_object_mut()
        .ok_or_else(|| format!("v1 observation {value} is not an object"))?;
    if let Some(scores) = obj.get_mut("scores") {
        let scores = scores
            .as_array_mut()
            .ok_or_else(|| "v1 scores is not an array".to_owned())?;
        for score in scores {
            let score = score
                .as_object_mut()
                .ok_or_else(|| "v1 score entry is not an object".to_owned())?;
            if let Some(seat) = score.remove("seat") {
                let player_id = v1_header_player(header, &seat)?;
                score.insert("player_id".into(), json!(player_id));
            }
        }
    }
    if let Some(players) = obj.get_mut("players") {
        let players = players
            .as_array_mut()
            .ok_or_else(|| "v1 players is not an array".to_owned())?;
        for player in players {
            let player = player
                .as_object_mut()
                .ok_or_else(|| "v1 player entry is not an object".to_owned())?;
            if !player.contains_key("player_id") {
                let seat = player
                    .get("seat")
                    .cloned()
                    .ok_or_else(|| "v1 player entry has neither player_id nor seat".to_owned())?;
                let player_id = v1_header_player(header, &seat)?;
                player.insert("player_id".into(), json!(player_id));
            }
            if let Some(post_piles) = player.get_mut("post_piles") {
                let post_piles = post_piles
                    .as_array_mut()
                    .ok_or_else(|| "v1 post_piles is not an array".to_owned())?;
                for pile in post_piles {
                    let pile = pile
                        .as_array_mut()
                        .ok_or_else(|| "v1 post pile is not an array".to_owned())?;
                    for card in pile.iter_mut() {
                        *card = v1_decode_card_position(card, header)?;
                    }
                }
            }
            for top in ["blitz_top", "wood_top"] {
                if let Some(card) = player.get(top).cloned() {
                    let decoded = v1_decode_card_position(&card, header)?;
                    player.insert(top.into(), decoded);
                }
            }
        }
    }
    if let Some(dutch) = obj.get_mut("dutch_piles") {
        let dutch = dutch
            .as_object_mut()
            .ok_or_else(|| "v1 dutch_piles is not an object".to_owned())?;
        for (_color, piles) in dutch.iter_mut() {
            let piles = piles
                .as_array_mut()
                .ok_or_else(|| "v1 Dutch piles are not an array".to_owned())?;
            for pile in piles {
                let pile = pile
                    .as_object_mut()
                    .ok_or_else(|| "v1 Dutch pile is not an object".to_owned())?;
                if let Some(cards) = pile.get_mut("cards") {
                    let cards = cards
                        .as_array_mut()
                        .ok_or_else(|| "v1 Dutch pile cards are not an array".to_owned())?;
                    for card in cards.iter_mut() {
                        *card = v1_decode_card_tuple(card, header)
                            .or_else(|_| v1_decode_card_position(card, header))?;
                    }
                }
            }
        }
    }
    if let Some(blitzer) = obj.get("blitzer").cloned() {
        let decoded = v1_decode_seat_ref(&blitzer, header)?;
        obj.insert("blitzer".into(), decoded);
    }
    if let Some(winners) = obj.get_mut("winners") {
        let winners = winners
            .as_array_mut()
            .ok_or_else(|| "v1 winners is not an array".to_owned())?;
        for winner in winners.iter_mut() {
            *winner = v1_decode_seat_ref(winner, header)?;
        }
    }
    Ok(out)
}

fn v1_decode_card_id(
    card_id: &str,
    header: &HashMap<u8, String>,
) -> Result<Option<String>, String> {
    let mut parts = card_id.rsplitn(3, ':');
    let (Some(number), Some(color), Some(seat_str)) = (parts.next(), parts.next(), parts.next())
    else {
        return Ok(None);
    };
    let seat: u8 = match seat_str.parse::<u8>() {
        Ok(seat) if seat.to_string() == seat_str => seat,
        _ => return Ok(None),
    };
    if !V1_COLOR_NAMES.contains(&color) {
        return Ok(None);
    }
    let owner = header.get(&seat).ok_or_else(|| {
        format!("card_id {card_id:?} is seat-form but seat {seat} is not in the v1 header seat map")
    })?;
    if number.parse::<u8>().is_err() {
        return Err(format!(
            "card_id {card_id:?} is seat-form but number {number:?} is not a valid u8"
        ));
    }
    Ok(Some(format!("{owner}:{color}:{number}")))
}

fn v1_decode_action_card_ids(
    value: &mut Value,
    header: &HashMap<u8, String>,
) -> Result<(), String> {
    match value {
        Value::Object(map) => {
            for (key, entry) in map.iter_mut() {
                if key == "card_id" {
                    if let Some(card_id) = entry.as_str() {
                        if let Some(decoded) = v1_decode_card_id(card_id, header)? {
                            *entry = json!(decoded);
                        }
                    }
                } else {
                    v1_decode_action_card_ids(entry, header)?;
                }
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                v1_decode_action_card_ids(item, header)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn v1_parse_header(value: &Value) -> Result<HashMap<u8, String>, String> {
    let version = value
        .get("format_version")
        .and_then(Value::as_u64)
        .ok_or_else(|| "v1 header record has no integer format_version".to_owned())?;
    if version != 1 {
        return Err(format!(
            "unsupported raw format_version {version} (this reader supports v0 and v1)"
        ));
    }
    let players = value
        .get("players")
        .and_then(Value::as_array)
        .ok_or_else(|| "v1 header record has no players array".to_owned())?;
    let mut header = HashMap::with_capacity(players.len());
    let mut seen_ids: Vec<&str> = Vec::new();
    for entry in players {
        let seat_value = entry
            .get("seat")
            .ok_or_else(|| "v1 header player entry has no seat".to_owned())?;
        let seat =
            u8::try_from(seat_value.as_u64().ok_or_else(|| {
                format!("v1 header seat {seat_value} is not an unsigned integer")
            })?)
            .map_err(|_| format!("v1 header seat {seat_value} is out of range"))?;
        let player_id = entry
            .get("player_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "v1 header player entry has no player_id".to_owned())?;
        if seen_ids.contains(&player_id) {
            return Err(format!("v1 header maps player {player_id} more than once"));
        }
        seen_ids.push(player_id);
        if header.insert(seat, player_id.to_owned()).is_some() {
            return Err(format!("v1 header maps seat {seat} more than once"));
        }
    }
    Ok(header)
}

fn v1_decode_record(mut value: Value, header: &HashMap<u8, String>) -> Result<Value, String> {
    match value.get("kind").and_then(Value::as_str) {
        Some("transition") => {
            if let Some(before) = value.get("observation_before").cloned() {
                value["observation_before"] = v1_decode_view(&before, header)?;
            }
            if let Some(after) = value.get("observation_after").cloned() {
                if !after.is_null() {
                    value["observation_after"] = v1_decode_view(&after, header)?;
                }
            }
            if value.get("player_id").is_none() {
                let seat = value
                    .get("seat")
                    .cloned()
                    .ok_or_else(|| "v1 transition has neither player_id nor seat".to_owned())?;
                let player_id = v1_header_player(header, &seat)?;
                value["player_id"] = json!(player_id);
            }
            v1_decode_action_card_ids(&mut value, header)?;
        }
        Some("game_end") => {
            if let Some(scores) = value.get_mut("scores") {
                let scores = scores
                    .as_array_mut()
                    .ok_or_else(|| "v1 game_end scores is not an array".to_owned())?;
                for score in scores {
                    let score = score
                        .as_object_mut()
                        .ok_or_else(|| "v1 game_end score entry is not an object".to_owned())?;
                    if let Some(seat) = score.remove("seat") {
                        let player_id = v1_header_player(header, &seat)?;
                        score.insert("player_id".into(), json!(player_id));
                    }
                }
            }
            if let Some(winners) = value.get_mut("winners") {
                let winners = winners
                    .as_array_mut()
                    .ok_or_else(|| "v1 game_end winners is not an array".to_owned())?;
                for winner in winners.iter_mut() {
                    *winner = v1_decode_seat_ref(winner, header)?;
                }
            }
            if let Some(blitzer) = value.get("blitzer").cloned() {
                let decoded = v1_decode_seat_ref(&blitzer, header)?;
                value["blitzer"] = decoded;
            }
        }
        _ => {}
    }
    Ok(value)
}

fn parse_records(text: &str) -> Result<Vec<ReplayRecord>, ApiError> {
    // Decode every line to its v0 shape first (ticket 19: a `header`
    // record switches this file to v1 seat/card-tuple decoding; v0 files
    // pass through untouched), then backfill a v1 transition's omitted
    // `observation_after` from the next transition in the same game+round
    // with step adjacency (round-1 adjudications 3 + item 7/9 mirror of
    // the ml reader: header only as first non-empty line, header
    // game_id/seed validated against body records). Frame building below
    // therefore sees identical records for v0 and v1 inputs.
    let mut header: HashMap<u8, String> = HashMap::new();
    let mut header_game_id: Option<Value> = None;
    let mut header_seed: Option<Value> = None;
    let mut seen_header = false;
    let mut seen_any_line = false;
    let mut decoded: Vec<(usize, Value, bool)> = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let value: Value =
            serde_json::from_str(line).map_err(|error| invalid_record(index, error))?;
        let kind = value.get("kind").and_then(Value::as_str).map(str::to_owned);
        if kind.as_deref() == Some("header") {
            if seen_header {
                return Err(invalid_record(index, "duplicate v1 header record"));
            }
            if seen_any_line {
                return Err(invalid_record(
                    index,
                    "v1 header record is only valid as the first non-empty line",
                ));
            }
            header = v1_parse_header(&value).map_err(|message| invalid_record(index, message))?;
            header_game_id = value.get("game_id").cloned();
            header_seed = value.get("seed").cloned();
            seen_header = true;
            continue;
        }
        seen_any_line = true;
        if !matches!(kind.as_deref(), Some("transition" | "game_end")) {
            continue;
        }
        if seen_header {
            if let (Some(expected), Some(actual)) = (&header_game_id, value.get("game_id")) {
                if actual != expected {
                    return Err(invalid_record(
                        index,
                        format!("record game_id {actual} does not match header game_id {expected}"),
                    ));
                }
            }
            if let (Some(expected), Some(actual)) = (&header_seed, value.get("seed")) {
                if actual != expected {
                    return Err(invalid_record(
                        index,
                        format!("record seed {actual} does not match header seed {expected}"),
                    ));
                }
            }
        }
        let was_v1 = seen_header;
        let value = if was_v1 {
            v1_decode_record(value, &header).map_err(|message| invalid_record(index, message))?
        } else {
            value
        };
        decoded.push((index, value, was_v1));
    }
    for i in 0..decoded.len() {
        let needs_after = decoded[i].2
            && decoded[i].1.get("kind").and_then(Value::as_str) == Some("transition")
            && matches!(
                decoded[i].1.get("observation_after"),
                None | Some(Value::Null)
            );
        if needs_after {
            // Successor = next transition (skipping any intervening
            // non-transition records), step-adjacent, same game+round,
            // with an object observation_before.
            let successor = decoded[i + 1..].iter().find(|(_, next, _)| {
                next.get("kind").and_then(Value::as_str) == Some("transition")
            });
            let backfill = successor.and_then(|(_, next, _)| {
                let adjacent = matches!(
                    (
                        decoded[i].1.get("step").and_then(Value::as_u64),
                        next.get("step").and_then(Value::as_u64)
                    ),
                    (Some(step), Some(next_step)) if next_step == step.wrapping_add(1)
                );
                (adjacent
                    && next.get("game_id") == decoded[i].1.get("game_id")
                    && next.get("round") == decoded[i].1.get("round"))
                .then(|| match next.get("observation_before") {
                    Some(before @ Value::Object(_)) => Some(before.clone()),
                    _ => None,
                })?
            });
            match backfill {
                Some(before) => decoded[i].1["observation_after"] = before,
                None => {
                    return Err(invalid_record(
                        decoded[i].0,
                        "transition is missing observation_after and has no following \
                         transition in the same game and round with step adjacency \
                         to backfill from",
                    ));
                }
            }
        }
    }
    let mut records = Vec::with_capacity(decoded.len());
    for (index, value, _was_v1) in decoded {
        records.push(serde_json::from_value(value).map_err(|error| invalid_record(index, error))?);
    }
    Ok(records)
}

/// Public-field allowlist for replay candidates: never serialize a recorded
/// `card_id` or hand/private fields into replay details.
fn public_candidate(candidate: &CandidateRecord) -> Value {
    let action = match &candidate.action {
        GameAction::PlayToDutch {
            source,
            target_color,
            ..
        } => json!({"type": "play_to_dutch", "source": source, "target_color": target_color}),
        GameAction::MoveToPost {
            source,
            target_post,
            ..
        } => json!({"type": "move_to_post", "source": source, "target_post": target_post}),
        GameAction::DealWood => json!({"type": "deal_wood"}),
        GameAction::RecycleHand => json!({"type": "recycle_hand"}),
    };
    json!({"label": candidate.label, "action": action})
}

/// Replay-local hardening for details produced by the live formatter, which
/// can include a raw `card_id` when a recorded card is not publicly visible.
fn strip_hidden_details(details: &mut Value) {
    let Some(entries) = details.as_object_mut() else {
        return;
    };
    for key in [
        "card_id",
        "hand",
        "hand_cards",
        "hidden",
        "hidden_cards",
        "private",
    ] {
        entries.remove(key);
    }
}

fn frame_seq(frames: &[ReplayFrame]) -> u64 {
    frames.len() as u64 + 1
}

/// JSON handler for `GET /v1/replays`.
pub async fn list_replays(
    State(state): State<AppState>,
) -> Result<Json<Vec<RunListing>>, ApiError> {
    Ok(Json(catalog(&state).list_runs().await?))
}

/// JSON handler for `GET /v1/replays/{run}`.
pub async fn list_games(
    State(state): State<AppState>,
    PathParam(run): PathParam<String>,
) -> Result<Json<Vec<GameListing>>, ApiError> {
    Ok(Json(catalog(&state).list_games(&run).await?))
}

fn catalog(state: &AppState) -> ReplayCatalog {
    ReplayCatalog::new(state.config().replay_root())
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicU64, Ordering},
    };

    use axum::{body::to_bytes, http::StatusCode, response::IntoResponse};
    use serde_json::{json, Value};

    use super::*;

    static NEXT_ROOT: AtomicU64 = AtomicU64::new(0);

    struct TempRoot {
        path: PathBuf,
    }

    impl TempRoot {
        fn new() -> Self {
            let id = NEXT_ROOT.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("dbz-replay-test-{}-{id}", std::process::id()));
            fs::create_dir_all(&path).expect("create temp replay root");
            Self { path }
        }

        fn write(&self, relative: &str, contents: &str) {
            let path = self.path.join(relative);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("create parent directory");
            }
            fs::write(path, contents).expect("write test file");
        }

        fn write_zst(&self, relative: &str, contents: &str) {
            use std::io::Write as _;
            let path = self.path.join(relative);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("create parent directory");
            }
            let file = fs::File::create(&path).expect("create zst test file");
            let mut encoder = zstd::stream::write::Encoder::new(file, 3).expect("zst encoder");
            encoder
                .write_all(contents.as_bytes())
                .expect("write zst fixture");
            encoder.finish().expect("finish zst fixture");
        }

        fn catalog(&self) -> ReplayCatalog {
            ReplayCatalog::new(&self.path)
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn manifest(seed: u64, games: u32) -> String {
        json!({"seed": seed, "games": games, "players": 2, "target_score": 75}).to_string()
    }

    fn status(error: ApiError) -> StatusCode {
        error.into_response().status()
    }

    async fn error_message(error: ApiError) -> String {
        let response = error.into_response();
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("error body should be readable");
        let body: Value = serde_json::from_slice(&bytes).expect("error body should be JSON");
        body["error"]["message"]
            .as_str()
            .expect("error message should be a string")
            .to_owned()
    }

    fn view(phase: &str, version: u64) -> Value {
        json!({
            "game_id": "replay-game",
            "phase": phase,
            "round": 1,
            "target_score": 75,
            "state_version": version,
            "started_at": null,
            "scores": [{"player_id": "p1", "name": "Alice", "score": 0, "round_score": 0}],
            "dutch_piles": {"blue": [], "red": [], "yellow": [], "green": []},
            "players": [],
            "blitzer": null,
            "winners": [],
        })
    }

    #[test]
    fn list_runs_includes_only_directories_with_readable_manifests() {
        let root = TempRoot::new();
        root.write("demo/manifest.json", &manifest(42, 2));
        root.write("broken/manifest.json", "{not json");
        fs::create_dir_all(root.path.join("empty")).expect("create empty run");
        root.write("stray.json", "{}");

        let runs = root.catalog().list_runs_sync().expect("runs should load");

        assert_eq!(
            runs,
            vec![RunListing {
                name: "demo".to_owned(),
                seed: 42,
                games: 2,
            }]
        );
    }

    #[test]
    fn list_runs_is_empty_when_the_root_is_missing() {
        let catalog = ReplayCatalog::new("definitely/not/a/replay/root");

        let runs = catalog
            .list_runs_sync()
            .expect("a missing root should be empty");

        assert!(runs.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn run_names_that_are_not_utf8_are_skipped() {
        use std::os::unix::ffi::OsStrExt;

        let valid = std::ffi::OsStr::from_bytes(b"demo");
        let invalid = std::ffi::OsStr::from_bytes(&[b'b', 0xff, b'd']);

        assert_eq!(utf8_run_name(valid).as_deref(), Some("demo"));
        assert_eq!(utf8_run_name(invalid), None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn list_runs_skips_directories_that_are_not_utf8() {
        use std::{ffi::OsString, os::unix::ffi::OsStrExt};

        let root = TempRoot::new();
        let invalid = std::ffi::OsStr::from_bytes(&[b'b', 0xff, b'd']);
        let invalid_dir = root.path.join(invalid);
        // Some Unix filesystems (notably APFS) reject invalid UTF-8 names.
        // Where creation works, give the unnameable run a valid manifest so it
        // would be listed if `list_runs` stopped filtering UTF-8 run names.
        let created = fs::create_dir(&invalid_dir).is_ok();
        if created {
            fs::write(invalid_dir.join("manifest.json"), manifest(7, 1))
                .expect("write non-UTF-8 run manifest");
        }
        root.write("good/manifest.json", &manifest(42, 1));
        let expected = vec![RunListing {
            name: "good".to_owned(),
            seed: 42,
            games: 1,
        }];

        let runs = root.catalog().list_runs().await.expect("runs should load");

        assert_eq!(runs, expected);

        if !created {
            // Feed the same entry-processing path used by `list_runs` a
            // synthetic unnameable entry pointing at a readable manifest.
            let catalog = root.catalog();
            let canonical_root = root.path.canonicalize().expect("canonical root");
            let good = canonical_root.join("good");
            let synthetic = catalog.list_runs_from_entries(
                &canonical_root,
                [
                    (good.clone(), invalid.to_os_string()),
                    (good, OsString::from("good")),
                ],
            );
            assert_eq!(synthetic, expected);
        }
    }

    #[tokio::test]
    async fn list_runs_skips_manifests_over_the_game_or_byte_limit() {
        let root = TempRoot::new();
        root.write("valid/manifest.json", &manifest(42, 1));
        root.write(
            "too-many-games/manifest.json",
            &manifest(7, MAX_GAMES_PER_RUN + 1),
        );
        let oversized = json!({
            "seed": 9,
            "games": 1,
            "padding": "x".repeat(MAX_MANIFEST_BYTES as usize + 1),
        })
        .to_string();
        root.write("too-large/manifest.json", &oversized);

        let runs = root.catalog().list_runs().await.expect("runs should load");

        assert_eq!(
            runs,
            vec![RunListing {
                name: "valid".to_owned(),
                seed: 42,
                games: 1,
            }]
        );
    }

    #[test]
    fn list_games_rejects_a_hostile_game_count() {
        let root = TempRoot::new();
        root.write("demo/manifest.json", &manifest(42, 10_001));

        let error = root
            .catalog()
            .list_games_sync("demo")
            .expect_err("hostile manifest should fail");

        assert_eq!(status(error), StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[test]
    fn list_games_stops_tailing_after_the_byte_budget() {
        let root = TempRoot::new();
        root.write("demo/manifest.json", &manifest(7, 2));
        let large = root.path.join("demo/7-0.jsonl");
        fs::File::create(&large)
            .expect("create large game file")
            .set_len(65 * 1024 * 1024)
            .expect("extend large game file");
        let end = json!({
            "kind": "game_end",
            "game_id": "replay-game",
            "winners": ["p1"],
            "scores": [{"player_id": "p1", "name": "Alice", "score": 75, "round_score": 75}],
        })
        .to_string();
        root.write("demo/7-1.jsonl", &format!("{end}\n"));

        let games = root
            .catalog()
            .list_games_with_tail_budget("demo", TAIL_BYTES)
            .expect("games should load");

        assert_eq!(games[0].index, 0);
        assert_eq!(games[1].index, 1);
        assert_eq!(games[1].winner, None, "tail budget should be exhausted");
    }

    #[test]
    fn list_games_reports_index_file_size_and_tail() {
        let root = TempRoot::new();
        root.write("demo/manifest.json", &manifest(7, 2));
        let line = json!({
            "kind": "transition",
            "game_id": "replay-game",
            "step": 4,
            "observation_after": view("in_progress", 5),
        })
        .to_string();
        let end = json!({
            "kind": "game_end",
            "game_id": "replay-game",
            "winners": ["p1"],
            "scores": [{"player_id": "p1", "name": "Alice", "score": 75, "round_score": 75}],
        })
        .to_string();
        root.write("demo/7-0.jsonl", &format!("{line}\n{end}\n"));

        let games = root
            .catalog()
            .list_games_sync("demo")
            .expect("games should load");
        let size = fs::metadata(root.path.join("demo/7-0.jsonl"))
            .expect("file metadata")
            .len();

        assert_eq!(games[0].index, 0);
        assert_eq!(games[0].file, "7-0.jsonl");
        assert_eq!(games[0].size, size);
        assert_eq!(games[0].steps, Some(4));
        assert_eq!(games[0].winner.as_deref(), Some("Alice"));
        assert_eq!(games[1].index, 1);
        assert_eq!(games[1].file, "7-1.jsonl");
        assert_eq!(games[1].steps, None);
        assert_eq!(games[1].winner, None);
    }

    #[test]
    fn list_games_ignores_tail_data_outside_the_last_64_kib() {
        let root = TempRoot::new();
        root.write("demo/manifest.json", &manifest(7, 1));
        let end = json!({"kind": "game_end", "winners": ["p1"], "scores": []}).to_string();
        let padding = "x".repeat(70 * 1024);
        let step = json!({"kind": "transition", "step": 9}).to_string();
        root.write("demo/7-0.jsonl", &format!("{end}\n{padding}\n{step}\n"));

        let games = root
            .catalog()
            .list_games_sync("demo")
            .expect("games should load");

        assert_eq!(games[0].steps, Some(9));
        assert_eq!(games[0].winner, None);
    }

    #[test]
    fn resolve_game_accepts_a_valid_run_and_index() {
        let root = TempRoot::new();
        root.write("demo/manifest.json", &manifest(42, 1));
        root.write("demo/42-0.jsonl", "{}\n");

        let resolved = root
            .catalog()
            .resolve_game("demo", 0)
            .expect("valid replay reference");

        assert_eq!(
            resolved,
            root.path
                .join("demo")
                .join("42-0.jsonl")
                .canonicalize()
                .expect("canonical file")
        );
    }

    #[test]
    fn resolve_game_rejects_empty_dot_and_dot_dot() {
        let root = TempRoot::new();
        let catalog = root.catalog();

        for run in ["", ".", ".."] {
            assert_eq!(
                status(catalog.resolve_game(run, 0).expect_err("invalid run")),
                StatusCode::BAD_REQUEST,
                "run {run:?} should be rejected"
            );
        }
    }

    #[test]
    fn resolve_game_rejects_separators_and_absolute_paths() {
        let root = TempRoot::new();
        let catalog = root.catalog();

        for run in [
            "a/b",
            "a\\b",
            "/tmp",
            "../demo",
            "demo/../demo",
            "demo/",
            "demo//",
            "demo/.",
            "demo/./",
        ] {
            assert_eq!(
                status(catalog.resolve_game(run, 0).expect_err("invalid run")),
                StatusCode::BAD_REQUEST,
                "run {run:?} should be rejected"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn resolve_game_rejects_a_symlink_outside_the_root() {
        use std::os::unix::fs::symlink;

        let root = TempRoot::new();
        let outside = TempRoot::new();
        outside.write("escape/manifest.json", &manifest(42, 1));
        symlink(outside.path.join("escape"), root.path.join("linked")).expect("create symlink");

        let error = root
            .catalog()
            .resolve_game("linked", 0)
            .expect_err("symlink should escape the root");

        assert_eq!(status(error), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn resolve_game_rejects_a_missing_run() {
        let root = TempRoot::new();

        let error = root
            .catalog()
            .resolve_game("missing", 0)
            .expect_err("missing run should fail");

        assert_eq!(status(error), StatusCode::NOT_FOUND);
    }

    #[test]
    fn resolve_game_rejects_a_run_without_a_manifest() {
        let root = TempRoot::new();
        fs::create_dir_all(root.path.join("demo")).expect("create run");

        let error = root
            .catalog()
            .resolve_game("demo", 0)
            .expect_err("missing manifest should fail");

        assert_eq!(status(error), StatusCode::NOT_FOUND);
    }

    #[test]
    fn resolve_game_rejects_an_index_outside_the_manifest() {
        let root = TempRoot::new();
        root.write("demo/manifest.json", &manifest(42, 1));

        let error = root
            .catalog()
            .resolve_game("demo", 1)
            .expect_err("out-of-range index should fail");

        assert_eq!(status(error), StatusCode::NOT_FOUND);
    }

    #[test]
    fn resolve_game_rejects_a_missing_game_file() {
        let root = TempRoot::new();
        root.write("demo/manifest.json", &manifest(42, 1));

        let error = root
            .catalog()
            .resolve_game("demo", 0)
            .expect_err("missing game file should fail");

        assert_eq!(status(error), StatusCode::NOT_FOUND);
    }

    #[test]
    fn resolve_game_rejects_a_missing_replay_root() {
        let catalog = ReplayCatalog::new("definitely/not/a/replay/root");

        let error = catalog
            .resolve_game("demo", 0)
            .expect_err("missing root should fail");

        assert_eq!(status(error), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn client_errors_do_not_contain_absolute_paths() {
        let root = TempRoot::new();
        let root_text = root.path.display().to_string();
        let catalog = root.catalog();

        let invalid =
            error_message(catalog.resolve_game("../demo", 0).expect_err("invalid run")).await;
        let missing =
            error_message(catalog.resolve_game("missing", 0).expect_err("missing run")).await;
        let manifestless = {
            fs::create_dir_all(root.path.join("demo")).expect("create run");
            error_message(
                catalog
                    .resolve_game("demo", 0)
                    .expect_err("missing manifest"),
            )
            .await
        };
        root.write("demo/manifest.json", &manifest(42, 1));
        root.write("demo/42-0.jsonl", "{not json\n");
        let malformed = error_message(
            parse_game_file(root.path.join("demo/42-0.jsonl"))
                .expect_err("malformed JSONL should fail"),
        )
        .await;

        for message in [invalid, missing, manifestless, malformed] {
            assert!(
                !message.contains(&root_text),
                "client error leaked the replay root: {message}"
            );
            assert!(
                !message.contains('/'),
                "client error leaked a path: {message}"
            );
        }
    }

    #[test]
    fn list_games_rejects_an_invalid_run_reference() {
        let root = TempRoot::new();

        let error = root
            .catalog()
            .list_games_sync("../demo")
            .expect_err("traversal should fail");

        assert_eq!(status(error), StatusCode::BAD_REQUEST);
    }

    fn card(id: &str) -> Value {
        json!({"id": id, "owner": "p2", "color": "blue", "number": 5})
    }

    fn player(id: &str, seat: u8, hand_count: usize) -> Value {
        json!({
            "player_id": id,
            "name": "Twin",
            "seat": seat,
            "deck_design": "pump",
            "post_piles": [],
            "blitz_count": 1,
            "blitz_top": card(&format!("{id}:blue:5")),
            "wood_count": 0,
            "wood_top": null,
            "hand_count": hand_count,
        })
    }

    fn view_with_players(phase: &str, version: u64, players: Vec<Value>) -> Value {
        let mut view = view(phase, version);
        view["players"] = json!(players);
        view
    }

    fn play_action() -> Value {
        json!({
            "type": "play_to_dutch",
            "source": {"pile": "blitz"},
            "card_id": "p2:blue:5",
            "target_color": "blue",
        })
    }

    fn transition(accepted: bool, after_phase: &str, step: u64, hand_count: usize) -> Value {
        let before_players = vec![player("p1", 0, 5), player("p2", 1, hand_count)];
        let before = view_with_players("in_progress", 7, before_players.clone());
        let mut after = view_with_players(after_phase, 8, before_players);
        if after_phase == "round_over" {
            after["blitzer"] = json!("p2");
        }
        json!({
            "kind": "transition",
            "game_id": "replay-game",
            "seed": 42,
            "round": 3,
            "step": step,
            "player_id": "p2",
            "seat": 1,
            "policy": "simple",
            "observation_before": before,
            "candidates": [{"label": "play blue 5", "action": play_action()}],
            "chosen": play_action(),
            "accepted": accepted,
            "observation_after": after,
        })
    }

    fn game_end() -> Value {
        json!({
            "kind": "game_end",
            "game_id": "replay-game",
            "seed": 42,
            "finished": true,
            "scores": [{"player_id": "p2", "name": "Twin", "score": 75, "round_score": 25}],
            "winners": ["p2"],
            "blitzer": "p2",
        })
    }

    fn write_game(root: &TempRoot, lines: &[Value]) -> PathBuf {
        let contents = lines
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        root.write("demo/manifest.json", &manifest(42, 1));
        root.write("demo/42-0.jsonl", &format!("{contents}\n"));
        root.path.join("demo/42-0.jsonl")
    }

    #[test]
    fn accepted_transition_becomes_an_action_frame() {
        let root = TempRoot::new();
        let path = write_game(&root, &[transition(true, "in_progress", 0, 4)]);

        let data = parse_game_file(path).expect("replay should parse");

        assert_eq!(data.frames.len(), 1);
        let frame = &data.frames[0];
        assert_eq!(frame.event.kind, "action");
        assert_eq!(
            frame.event.summary,
            "Twin played Blue 5 to a Blue Dutch Pile"
        );
        assert_eq!(frame.state_version, 8);
        assert_eq!(frame.event.state_version, 8);
        assert_eq!(frame.view.state_version, 8);
        assert_eq!(frame.event.player.as_ref().expect("player").id, "p2");
        assert_eq!(data.snapshot.state_version, 7);
    }

    #[test]
    fn emitted_event_does_not_reuse_the_stored_parse_timestamp() {
        let root = TempRoot::new();
        let path = write_game(&root, &[transition(true, "in_progress", 0, 4)]);
        let mut data = parse_game_file(path).expect("replay should parse");
        let frame = data.frames.first_mut().expect("frame");
        frame.event.ts = "1999-01-01T00:00:00.000Z".to_owned();

        let emitted = frame.emitted_event();

        assert_ne!(emitted.ts, frame.event.ts);
        assert!(!emitted.ts.is_empty());
        assert_eq!(emitted.seq, frame.event.seq);
        assert_eq!(emitted.summary, frame.event.summary);
    }

    #[test]
    fn rejected_transition_uses_recorded_player_and_adds_candidates() {
        let root = TempRoot::new();
        let path = write_game(&root, &[transition(false, "in_progress", 0, 2)]);

        let data = parse_game_file(path).expect("replay should parse");

        let frame = &data.frames[0];
        assert_eq!(frame.event.kind, "action_rejected");
        assert_eq!(
            frame.event.summary,
            "Twin attempted to play Blue 5 to a Blue Dutch Pile (rejected)"
        );
        assert_eq!(
            frame.event.details["card"],
            json!({"id": "p2:blue:5", "owner": "p2", "color": "blue", "number": 5})
        );
        assert_eq!(frame.event.details["candidates"][0]["label"], "play blue 5");
        assert_eq!(frame.state_version, 7);
        assert_eq!(frame.event.state_version, 7);
    }

    #[test]
    fn round_over_transition_also_emits_a_round_ended_frame() {
        let root = TempRoot::new();
        let path = write_game(&root, &[transition(true, "round_over", 2, 4)]);

        let data = parse_game_file(path).expect("replay should parse");

        assert_eq!(data.frames.len(), 2);
        let round_end = &data.frames[1];
        assert_eq!(round_end.event.kind, "round_ended");
        assert_eq!(round_end.event.summary, "Round ended");
        assert_eq!(round_end.event.details["blitzer"], "p2");
        assert_eq!(round_end.view.blitzer.as_deref(), Some("p2"));
        assert_eq!(round_end.state_version, 8);
        assert_eq!(
            round_end.view.phase,
            dutch_blitz_protocol::GamePhase::RoundOver
        );
    }

    #[test]
    fn game_end_becomes_a_named_winner_frame() {
        let root = TempRoot::new();
        let path = write_game(&root, &[transition(true, "finished", 2, 4), game_end()]);

        let data = parse_game_file(path).expect("replay should parse");

        let game_end = data.game_end.expect("game end should be captured");
        assert_eq!(game_end.kind, "game_ended");
        assert_eq!(game_end.summary, "Game ended");
        assert_eq!(game_end.details["winners"], json!(["Twin"]));
        let last = data.frames.last().expect("final frame");
        assert_eq!(last.event.kind, "game_ended");
        assert_eq!(last.event.details["winners"], json!(["Twin"]));
        assert_eq!(last.view.phase, dutch_blitz_protocol::GamePhase::Finished);
        assert_eq!(last.view.winners, vec!["p2".to_owned()]);
        assert_eq!(last.view.blitzer.as_deref(), Some("p2"));
    }

    #[test]
    fn unknown_record_kinds_are_skipped() {
        let root = TempRoot::new();
        let path = write_game(
            &root,
            &[
                json!({"kind": "heartbeat", "at": "now"}),
                transition(true, "in_progress", 0, 4),
            ],
        );

        let data = parse_game_file(path).expect("unknown kinds should be skipped");

        assert_eq!(data.frames.len(), 1);
    }

    #[test]
    fn records_without_a_kind_are_skipped() {
        let root = TempRoot::new();
        let path = write_game(
            &root,
            &[
                json!({"step": 99, "note": "no kind"}),
                transition(true, "in_progress", 0, 4),
            ],
        );

        let data = parse_game_file(path).expect("kind-less lines should be skipped");

        assert_eq!(data.frames.len(), 1);
        assert_eq!(data.frames[0].event.kind, "action");
    }

    #[test]
    fn round_ended_ignores_terminal_blitzer_when_view_has_none() {
        let root = TempRoot::new();
        let mut round_over = transition(true, "round_over", 2, 4);
        round_over["observation_after"]["blitzer"] = Value::Null;
        let path = write_game(&root, &[round_over, game_end()]);

        let data = parse_game_file(path).expect("replay should parse");

        // The synthesized round_ended details mirror the frame view exactly:
        // a round whose recorded view has no blitzer (e.g. a stall) carries
        // null details even when the terminal record names a blitzer.
        assert_eq!(data.frames[1].view.blitzer, None);
        assert_eq!(data.frames[1].event.details["blitzer"], Value::Null);
        assert_eq!(
            data.frames
                .last()
                .expect("final frame")
                .view
                .blitzer
                .as_deref(),
            Some("p2")
        );
    }

    #[test]
    fn round_ended_details_match_view_when_values_conflict() {
        let root = TempRoot::new();
        let mut round_over = transition(true, "round_over", 2, 4);
        round_over["observation_after"]["blitzer"] = json!("p1");
        let path = write_game(&root, &[round_over, game_end()]);

        let data = parse_game_file(path).expect("replay should parse");

        assert_eq!(data.frames[1].event.details["blitzer"], "p1");
    }

    #[test]
    fn round_ended_has_null_blitzer_without_view_or_terminal_record() {
        let root = TempRoot::new();
        let mut round_over = transition(true, "round_over", 2, 4);
        round_over["observation_after"]["blitzer"] = Value::Null;
        let mut end = game_end();
        end["blitzer"] = Value::Null;
        let path = write_game(&root, &[round_over, end]);

        let data = parse_game_file(path).expect("replay should parse");

        // No actor fallback: the acting player (p2) must not be reported as
        // the blitzer of a round whose view records none.
        assert_eq!(data.frames[1].view.blitzer, None);
        assert_eq!(data.frames[1].event.details["blitzer"], Value::Null);
    }

    #[test]
    fn replay_candidates_drop_hidden_card_fields() {
        let root = TempRoot::new();
        let mut rejected = transition(false, "in_progress", 1, 2);
        rejected["candidates"]
            .as_array_mut()
            .expect("candidates")
            .push(json!({
                "label": "unseen option",
                "action": {
                    "type": "play_to_dutch",
                    "source": {"pile": "post", "index": 0},
                    "card_id": "p1:hidden:777",
                    "target_color": "blue",
                    "hand": ["p1:hidden:777"],
                },
            }));
        let path = write_game(&root, &[rejected]);

        let data = parse_game_file(path).expect("replay should parse");
        let candidates = data.frames[0].event.details["candidates"]
            .as_array()
            .expect("candidates should be an array");

        assert_eq!(candidates.len(), 2);
        let serialized = json!(candidates).to_string();
        assert!(!serialized.contains("p1:hidden:777"));
        assert!(!serialized.contains("card_id"));
        assert!(!serialized.contains("hand"));
        assert_eq!(candidates[0]["action"]["source"], json!({"pile": "blitz"}));
    }

    #[test]
    fn malformed_jsonl_is_replay_invalid() {
        let root = TempRoot::new();
        root.write("demo/manifest.json", &manifest(42, 1));
        root.write("demo/42-0.jsonl", "{not json\n");

        let error = parse_game_file(root.path.join("demo/42-0.jsonl"))
            .expect_err("malformed JSONL should fail");

        assert_eq!(status(error), StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[test]
    fn oversized_jsonl_is_replay_invalid() {
        let root = TempRoot::new();
        root.write("demo/manifest.json", &manifest(42, 1));
        let path = root.path.join("demo/42-0.jsonl");
        let file = fs::File::create(&path).expect("create oversized file");
        file.set_len(MAX_REPLAY_BYTES + 1)
            .expect("extend oversized file");

        let error = parse_game_file(path).expect_err("oversized file should fail");

        assert_eq!(status(error), StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[tokio::test]
    async fn load_game_parses_on_a_blocking_worker() {
        let root = TempRoot::new();
        write_game(&root, &[transition(true, "in_progress", 0, 4)]);

        let data = root
            .catalog()
            .load_game("demo", 0)
            .await
            .expect("game should load");

        assert_eq!(data.frames.len(), 1);
        assert_eq!(data.frames[0].event.kind, "action");
    }

    fn compressed_manifest(seed: u64, games: u32, summaries: Option<Value>) -> String {
        let mut value = json!({
            "seed": seed,
            "games": games,
            "players": 2,
            "target_score": 75,
            "compression": {"format": "zstd", "extension": ".jsonl.zst", "level": 10},
        });
        if let Some(summaries) = summaries {
            value["game_summaries"] = summaries;
        }
        value.to_string()
    }

    fn frame_key(data: &ReplayData) -> Vec<(u64, String, String, u64)> {
        data.frames
            .iter()
            .map(|frame| {
                (
                    frame.seq,
                    frame.event.kind.clone(),
                    frame.event.summary.clone(),
                    frame.state_version,
                )
            })
            .collect()
    }

    #[test]
    fn parse_compressed_game_file_matches_plain() {
        let root = TempRoot::new();
        let plain = write_game(
            &root,
            &[
                transition(true, "in_progress", 0, 4),
                transition(true, "in_progress", 5, 4),
            ],
        );
        let contents = fs::read_to_string(&plain).expect("read plain fixture");
        root.write_zst("demo/42-0.jsonl.zst", &contents);

        let plain_data = parse_game_file(plain).expect("plain replay should parse");
        let zst_data = parse_game_file(root.path.join("demo/42-0.jsonl.zst"))
            .expect("compressed replay should parse");

        assert_eq!(*zst_data.snapshot, *plain_data.snapshot);
        assert_eq!(frame_key(&zst_data), frame_key(&plain_data));
        assert_eq!(
            zst_data.game_end.as_ref().map(|event| event.kind.as_str()),
            plain_data
                .game_end
                .as_ref()
                .map(|event| event.kind.as_str())
        );
    }

    #[test]
    fn list_games_uses_manifest_summaries_for_compressed_run() {
        let root = TempRoot::new();
        let summaries = json!([
            {
                "index": 0,
                "file": "7-0.jsonl.zst",
                "records": 6,
                "steps": 4,
                "scores": [{"player_id": "p1", "name": "Alice", "score": 75, "round_score": 75}],
                "winners": ["p1"],
                "blitzer": "p1",
            },
            {
                "index": 1,
                "file": "7-1.jsonl.zst",
                "records": 11,
                "steps": 9,
                "scores": [{"player_id": "p2", "name": "Twin", "score": 80, "round_score": 80}],
                "winners": ["p2"],
                "blitzer": null,
            },
        ]);
        root.write(
            "demo/manifest.json",
            &compressed_manifest(7, 2, Some(summaries)),
        );
        // Garbage bytes prove listing never opens/decodes the game file.
        root.write("demo/7-0.jsonl.zst", "not a zstd stream");
        // 7-1.zst is absent entirely; its summary still lists.

        let games = root
            .catalog()
            .list_games_sync("demo")
            .expect("games should load");

        assert_eq!(games[0].file, "7-0.jsonl.zst");
        assert_eq!(games[0].size, "not a zstd stream".len() as u64);
        assert_eq!(games[0].steps, Some(4));
        assert_eq!(games[0].winner.as_deref(), Some("Alice"));
        assert_eq!(games[1].file, "7-1.jsonl.zst");
        assert_eq!(games[1].size, 0);
        assert_eq!(games[1].steps, Some(9));
        assert_eq!(games[1].winner.as_deref(), Some("Twin"));
    }

    #[test]
    fn compressed_listing_without_summaries_omits_tail_fields() {
        let root = TempRoot::new();
        root.write("demo/manifest.json", &compressed_manifest(7, 1, None));
        let step = json!({"kind": "transition", "step": 4}).to_string();
        let end = json!({
            "kind": "game_end",
            "winners": ["p1"],
            "scores": [{"player_id": "p1", "name": "Alice", "score": 75, "round_score": 75}],
        })
        .to_string();
        let contents = format!("{step}\n{end}\n");
        root.write_zst("demo/7-0.jsonl.zst", &contents);
        let size = fs::metadata(root.path.join("demo/7-0.jsonl.zst"))
            .expect("zst metadata")
            .len();

        let games = root
            .catalog()
            .list_games_sync("demo")
            .expect("games should load");

        assert_eq!(games[0].file, "7-0.jsonl.zst");
        assert_eq!(games[0].size, size);
        assert_eq!(
            games[0].steps, None,
            "compressed files cannot be tail-sought"
        );
        assert_eq!(games[0].winner, None);
    }

    #[test]
    fn resolve_game_prefers_declared_extension_and_falls_back() {
        let root = TempRoot::new();
        root.write("demo/manifest.json", &compressed_manifest(42, 1, None));
        root.write("demo/42-0.jsonl", "{}\n");
        root.write_zst("demo/42-0.jsonl.zst", "{}\n");

        let resolved = root
            .catalog()
            .resolve_game("demo", 0)
            .expect("declared zstd game should resolve");
        assert_eq!(
            resolved,
            root.path
                .join("demo")
                .join("42-0.jsonl.zst")
                .canonicalize()
                .expect("canonical file")
        );

        // Legacy manifest (no compression field) with only a .zst file on disk.
        let legacy = TempRoot::new();
        legacy.write("demo/manifest.json", &manifest(42, 1));
        legacy.write_zst("demo/42-0.jsonl.zst", "{}\n");
        let resolved = legacy
            .catalog()
            .resolve_game("demo", 0)
            .expect("legacy manifest should fall back to the .zst file");
        assert_eq!(
            resolved,
            legacy
                .path
                .join("demo")
                .join("42-0.jsonl.zst")
                .canonicalize()
                .expect("canonical file")
        );
    }

    #[tokio::test]
    async fn corrupt_compressed_game_file_is_replay_invalid() {
        let root = TempRoot::new();
        root.write("demo/42-0.jsonl.zst", "not a zstd stream\n");

        let status_code = status(
            parse_game_file(root.path.join("demo/42-0.jsonl.zst"))
                .expect_err("corrupt zstd should fail"),
        );
        let message = error_message(
            parse_game_file(root.path.join("demo/42-0.jsonl.zst"))
                .expect_err("corrupt zstd should fail"),
        )
        .await;

        assert_eq!(status_code, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(
            message.contains("zstd"),
            "corrupt-zstd error must name the format, got: {message}"
        );
    }

    #[tokio::test]
    async fn decompressed_size_guard_rejects_oversized_zstd() {
        let root = TempRoot::new();
        // Tiny on disk, far over a small decompressed limit once decoded.
        root.write_zst("demo/42-0.jsonl.zst", &"x".repeat(4096));

        let status_code = status(
            parse_game_file_with_limit(root.path.join("demo/42-0.jsonl.zst"), 16)
                .expect_err("oversized decompressed stream should fail"),
        );
        let message = error_message(
            parse_game_file_with_limit(root.path.join("demo/42-0.jsonl.zst"), 16)
                .expect_err("oversized decompressed stream should fail"),
        )
        .await;

        assert_eq!(status_code, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(
            message.contains("byte limit"),
            "oversized error must name the byte limit, got: {message}"
        );
        assert!(
            message.contains("decompressed") || message.contains("exceeds"),
            "oversized error must describe the decompressed cap, got: {message}"
        );
    }

    /// Round-1 item 5 boundary: a summaries-bearing manifest larger than the
    /// old fixed 1 MiB cap must still list (game cap is the coherent bound).
    #[test]
    fn summaries_manifest_over_old_cap_still_lists() {
        let root = TempRoot::new();
        let games = 4_000u32;
        let score = |id: &str, name: &str| json!({"player_id": id, "name": name, "score": 75, "round_score": 75});
        let summaries: Vec<Value> = (0..games)
            .map(|index| {
                json!({
                    "index": index,
                    "file": format!("7-{index}.jsonl.zst"),
                    "records": 12,
                    "steps": 10,
                    "scores": [
                        score("p1", "Alice"),
                        score("p2", "Twin"),
                        score("p3", "Carol"),
                        score("p4", "Dave"),
                    ],
                    "winners": ["p1"],
                    "blitzer": "p1",
                })
            })
            .collect();
        let text = compressed_manifest(7, games, Some(Value::Array(summaries)));
        assert!(
            text.len() as u64 > 1024 * 1024,
            "fixture manifest must exceed the old 1 MiB cap, got {} bytes",
            text.len()
        );
        root.write("demo/manifest.json", &text);

        let games_listed = root
            .catalog()
            .list_games_sync("demo")
            .expect("summaries manifest over the old cap should list");
        assert_eq!(games_listed.len(), games as usize);
        assert_eq!(games_listed[0].winner.as_deref(), Some("Alice"));
        assert_eq!(games_listed[0].steps, Some(10));
        assert_eq!(
            games_listed[games as usize - 1].file,
            format!("7-{}.jsonl.zst", games - 1)
        );
    }

    /// Round-1 item 5: more summaries than declared games is invalid.
    #[test]
    fn summaries_longer_than_games_is_rejected() {
        let root = TempRoot::new();
        let summaries = json!([
            {"index": 0, "file": "7-0.jsonl.zst", "steps": 1, "scores": [], "winners": []},
            {"index": 1, "file": "7-1.jsonl.zst", "steps": 2, "scores": [], "winners": []},
        ]);
        root.write(
            "demo/manifest.json",
            &compressed_manifest(7, 1, Some(summaries)),
        );

        let error = root
            .catalog()
            .list_games_sync("demo")
            .expect_err("summaries longer than games should fail");
        assert_eq!(status(error), StatusCode::UNPROCESSABLE_ENTITY);
    }

    /// Round-1 item 12a: a summary `file` with separators/dot segments must
    /// never resolve (or be echoed as) a path outside the run.
    #[test]
    fn traversal_summary_file_does_not_resolve_cross_run() {
        let root = TempRoot::new();
        let summaries = json!([
            {
                "index": 0,
                "file": "../other/42-0.jsonl.zst",
                "records": 2,
                "steps": 4,
                "scores": [{"player_id": "p1", "name": "Alice", "score": 75, "round_score": 75}],
                "winners": ["p1"],
                "blitzer": "p1",
            },
        ]);
        root.write(
            "demo/manifest.json",
            &compressed_manifest(42, 1, Some(summaries)),
        );
        root.write_zst("other/42-0.jsonl.zst", "{}\n");

        let error = root
            .catalog()
            .resolve_game("demo", 0)
            .expect_err("traversal summary file must not resolve cross-run");
        assert_eq!(status(error), StatusCode::NOT_FOUND);

        let games = root
            .catalog()
            .list_games_sync("demo")
            .expect("listing should fall back to canonical names");
        assert_eq!(games[0].file, "42-0.jsonl.zst");
        assert_eq!(games[0].size, 0, "the other run's file must not be statted");
    }

    /// Ticket 19: a v1 game file (header seat map, compact card tuples,
    /// omitted duplicate `observation_after`, seat-form `game_end`) must
    /// build exactly the same replay frames as its v0 twin.
    #[test]
    fn v1_game_builds_identical_frames_to_v0() {
        fn frame_key(frame: &ReplayFrame) -> Value {
            json!({
                "seq": frame.seq,
                "kind": frame.event.kind,
                "state_version": frame.event.state_version,
                "summary": frame.event.summary,
                "details": frame.event.details,
                "player": frame.event.player.as_ref().map(|p| p.id.clone()),
                "view": serde_json::to_value(&*frame.view).unwrap(),
            })
        }

        fn v0_view(version: u64) -> Value {
            json!({
                "game_id": "replay-game",
                "phase": "in_progress",
                "round": 1,
                "target_score": 75,
                "state_version": version,
                "started_at": "2026-11-20T12:34:56.789Z",
                "scores": [{"player_id": "p1", "name": "Alice", "score": 0, "round_score": 0}],
                "dutch_piles": {
                    "blue": [{
                        "cards": [{"id": "p1:blue:1", "owner": "p1", "color": "blue", "number": 1}],
                        "top": 1, "complete": false,
                    }],
                    "red": [], "yellow": [], "green": [],
                },
                "players": [{
                    "player_id": "p1", "name": "Alice", "seat": 0, "deck_design": "pump",
                    "post_piles": [
                        [{"id": "p1:red:2", "owner": "p1", "color": "red", "number": 2}],
                        [], [],
                    ],
                    "blitz_count": 1,
                    "blitz_top": {"id": "p1:yellow:4", "owner": "p1", "color": "yellow", "number": 4},
                    "wood_count": 1,
                    "wood_top": {"id": "p1:green:5", "owner": "p1", "color": "green", "number": 5},
                    "hand_count": 2,
                }],
                "blitzer": null,
                "winners": [],
            })
        }

        fn v1_view(version: u64) -> Value {
            json!({
                "game_id": "replay-game",
                "phase": "in_progress",
                "round": 1,
                "target_score": 75,
                "state_version": version,
                "started_at": "2026-11-20T12:34:56.789Z",
                "scores": [{"seat": 0, "name": "Alice", "score": 0, "round_score": 0}],
                "dutch_piles": {
                    "blue": [{"cards": [[0, "blue", 1]], "top": 1, "complete": false}],
                    "red": [], "yellow": [], "green": [],
                },
                "players": [{
                    "name": "Alice", "seat": 0, "deck_design": "pump",
                    "post_piles": [[[0, "red", 2]], [], []],
                    "blitz_count": 1,
                    "blitz_top": [0, "yellow", 4],
                    "wood_count": 1,
                    "wood_top": [0, "green", 5],
                    "hand_count": 2,
                }],
                "blitzer": null,
                "winners": [],
            })
        }

        fn transition(step: u64, before: Value, after: Option<Value>, v1: bool) -> Value {
            // Card-id-bearing actions (round-1 item 6 widening): step 0
            // plays the Blitz top to Dutch, step 1 moves the Wood top to
            // a Post pile. v1 stores seat-form card_ids.
            let (chosen, candidates): (Value, Value) = if v1 {
                if step == 0 {
                    (
                        json!({"type": "play_to_dutch", "source": {"pile": "blitz"},
                               "card_id": "0:yellow:4", "target_color": "yellow"}),
                        json!([
                            {"label": "play", "action": {"type": "play_to_dutch", "source": {"pile": "blitz"},
                               "card_id": "0:yellow:4", "target_color": "yellow"}},
                            {"label": "post", "action": {"type": "move_to_post", "source": {"pile": "wood"},
                               "card_id": "0:green:5", "target_post": 1}},
                        ]),
                    )
                } else {
                    (
                        json!({"type": "move_to_post", "source": {"pile": "wood"},
                               "card_id": "0:green:5", "target_post": 1}),
                        json!([
                            {"label": "play", "action": {"type": "play_to_dutch", "source": {"pile": "blitz"},
                               "card_id": "0:yellow:4", "target_color": "yellow"}},
                            {"label": "post", "action": {"type": "move_to_post", "source": {"pile": "wood"},
                               "card_id": "0:green:5", "target_post": 1}},
                        ]),
                    )
                }
            } else if step == 0 {
                (
                    json!({"type": "play_to_dutch", "source": {"pile": "blitz"},
                           "card_id": "p1:yellow:4", "target_color": "yellow"}),
                    json!([
                        {"label": "play", "action": {"type": "play_to_dutch", "source": {"pile": "blitz"},
                           "card_id": "p1:yellow:4", "target_color": "yellow"}},
                        {"label": "post", "action": {"type": "move_to_post", "source": {"pile": "wood"},
                           "card_id": "p1:green:5", "target_post": 1}},
                    ]),
                )
            } else {
                (
                    json!({"type": "move_to_post", "source": {"pile": "wood"},
                           "card_id": "p1:green:5", "target_post": 1}),
                    json!([
                        {"label": "play", "action": {"type": "play_to_dutch", "source": {"pile": "blitz"},
                           "card_id": "p1:yellow:4", "target_color": "yellow"}},
                        {"label": "post", "action": {"type": "move_to_post", "source": {"pile": "wood"},
                           "card_id": "p1:green:5", "target_post": 1}},
                    ]),
                )
            };
            let mut record = if v1 {
                json!({
                    "kind": "transition", "game_id": "replay-game", "seed": 42,
                    "round": 1, "step": step, "seat": 0, "policy": "simple",
                    "observation_before": before,
                    "candidates": candidates,
                    "chosen": chosen, "accepted": true,
                })
            } else {
                json!({
                    "kind": "transition", "game_id": "replay-game", "seed": 42,
                    "round": 1, "step": step, "player_id": "p1", "seat": 0, "policy": "simple",
                    "observation_before": before,
                    "candidates": candidates,
                    "chosen": chosen, "accepted": true,
                })
            };
            if let Some(after) = after {
                record["observation_after"] = after;
            }
            record
        }

        let v0_text = [
            transition(0, v0_view(1), Some(v0_view(2)), false).to_string(),
            transition(1, v0_view(2), Some(v0_view(3)), false).to_string(),
            json!({
                "kind": "game_end", "game_id": "replay-game", "seed": 42, "finished": true,
                "scores": [{"player_id": "p1", "name": "Alice", "score": 75, "round_score": 75}],
                "winners": ["p1"], "blitzer": "p1",
            })
            .to_string(),
        ]
        .join("\n")
            + "\n";

        let v1_text = [
            json!({
                "kind": "header", "format_version": 1, "game_id": "replay-game", "seed": 42,
                "players": [{"seat": 0, "player_id": "p1"}],
            })
            .to_string(),
            // Duplicate observation_after omitted; backfilled from the
            // next transition's observation_before.
            transition(0, v1_view(1), None, true).to_string(),
            transition(1, v1_view(2), Some(v1_view(3)), true).to_string(),
            json!({
                "kind": "game_end", "game_id": "replay-game", "seed": 42, "finished": true,
                "scores": [{"seat": 0, "name": "Alice", "score": 75, "round_score": 75}],
                "winners": [0], "blitzer": 0,
            })
            .to_string(),
        ]
        .join("\n")
            + "\n";

        let root = TempRoot::new();
        root.write("demo/42-0.jsonl", &v0_text);
        root.write("demo/42-1.jsonl", &v1_text);
        let v0 = parse_game_file(root.path.join("demo/42-0.jsonl")).expect("v0 game parses");
        let v1 = parse_game_file(root.path.join("demo/42-1.jsonl")).expect("v1 game parses");
        assert_eq!(
            v0.frames.iter().map(frame_key).collect::<Vec<_>>(),
            v1.frames.iter().map(frame_key).collect::<Vec<_>>(),
            "v1 frames must be identical to v0 frames"
        );
        assert_eq!(*v0.snapshot, *v1.snapshot);
    }

    /// Round-1 item 9: deleting step 1 from a v1 file makes step 0's
    /// omitted `observation_after` un-backfillable (step adjacency) —
    /// a clean replay-invalid error, never a fabricated view.
    #[test]
    fn v1_deleted_transition_line_fails_backfill() {
        let root = TempRoot::new();
        let text = [
            json!({
                "kind": "header", "format_version": 1, "game_id": "replay-game", "seed": 42,
                "players": [{"seat": 0, "player_id": "p1"}],
            })
            .to_string(),
            json!({
                "kind": "transition", "game_id": "replay-game", "seed": 42,
                "round": 1, "step": 0, "seat": 0, "policy": "simple",
                "observation_before": view("in_progress", 1),
                "candidates": [], "chosen": {"type": "deal_wood"}, "accepted": true,
            })
            .to_string(),
            json!({
                "kind": "transition", "game_id": "replay-game", "seed": 42,
                "round": 1, "step": 2, "seat": 0, "policy": "simple",
                "observation_before": view("in_progress", 3),
                "candidates": [], "chosen": {"type": "deal_wood"}, "accepted": true,
                "observation_after": view("in_progress", 4),
            })
            .to_string(),
        ]
        .join("\n")
            + "\n";
        root.write("demo/42-0.jsonl", &text);
        let error = parse_game_file(root.path.join("demo/42-0.jsonl"))
            .expect_err("deleted step must fail backfill");
        assert_eq!(status(error), StatusCode::UNPROCESSABLE_ENTITY);
    }

    /// Round-1 item 13: a manifest declaring an unsupported raw
    /// `format_version` is rejected; versions 0 and 1 list fine.
    #[test]
    fn manifest_with_unsupported_format_version_is_rejected() {
        let root = TempRoot::new();
        root.write(
            "demo/manifest.json",
            &json!({"seed": 42, "games": 1, "players": 2, "target_score": 75, "format_version": 2})
                .to_string(),
        );
        assert!(
            root.catalog()
                .list_runs_sync()
                .expect("runs should load")
                .is_empty(),
            "format_version 2 manifest must not list"
        );
        let error = root
            .catalog()
            .list_games_sync("demo")
            .expect_err("format_version 2 manifest must be invalid");
        assert_eq!(status(error), StatusCode::UNPROCESSABLE_ENTITY);
    }

    /// Round-1 item 14: the legacy tail reader resolves seat-form
    /// winners through seat-keyed scores, and an unresolved numeric
    /// winner falls back to a seat-derived display string.
    #[test]
    fn read_tail_resolves_v1_seat_winners_with_seat_fallback() {
        let root = TempRoot::new();
        let text = [
            json!({
                "kind": "transition", "game_id": "replay-game", "seed": 42,
                "round": 1, "step": 7, "seat": 1, "policy": "simple",
                "observation_before": {}, "candidates": [],
                "chosen": {"type": "deal_wood"}, "accepted": true,
            })
            .to_string(),
            json!({
                "kind": "game_end", "game_id": "replay-game", "seed": 42, "finished": true,
                "scores": [
                    {"seat": 0, "name": "Alice", "score": 10, "round_score": 10},
                    {"seat": 1, "name": "Bob", "score": 75, "round_score": 75},
                ],
                "winners": [1, 3], "blitzer": 1,
            })
            .to_string(),
        ]
        .join("\n")
            + "\n";
        root.write("demo/42-0.jsonl", &text);
        let info = read_tail(&root.path.join("demo/42-0.jsonl")).expect("tail read");
        assert_eq!(info.steps, Some(7));
        assert_eq!(
            info.winner.as_deref(),
            Some("Bob, seat 3"),
            "seat winner resolves by name; unresolved seat falls back visibly"
        );
    }

    /// Ticket 19: a run manifest carrying `format_version` (and legacy
    /// manifests without it) must still list.
    #[test]
    fn manifest_with_format_version_still_lists() {
        let root = TempRoot::new();
        root.write(
            "demo/manifest.json",
            &json!({"seed": 42, "games": 1, "players": 2, "target_score": 75, "format_version": 1})
                .to_string(),
        );
        let runs = root.catalog().list_runs_sync().expect("runs should load");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].name, "demo");
    }

    /// Round-1 item 6(c): the committed golden fixture twins (ml crate's
    /// `raw-run` v0 vs `raw-v1` Rust-encoder output, with card_id-bearing
    /// actions, RoundOver/Finished views, wood/post/Dutch cards) must
    /// build identical replay frames through this parser.
    #[test]
    fn golden_fixture_twins_build_identical_frames() {
        fn frame_key(frame: &ReplayFrame) -> Value {
            json!({
                "seq": frame.seq,
                "kind": frame.event.kind,
                "state_version": frame.event.state_version,
                "summary": frame.event.summary,
                "details": frame.event.details,
                "player": frame.event.player.as_ref().map(|p| p.id.clone()),
                "view": serde_json::to_value(&*frame.view).unwrap(),
            })
        }
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ml/tests/fixtures");
        for game in ["game-01", "game-02"] {
            let v0_path = fixtures.join(format!("raw-run/{game}.jsonl"));
            let v1_path = fixtures.join(format!("raw-v1/{game}.jsonl"));
            let v0 = parse_game_file(v0_path).expect("v0 golden fixture parses");
            let v1 = parse_game_file(v1_path).expect("v1 golden fixture parses");
            assert_eq!(
                v0.frames.iter().map(frame_key).collect::<Vec<_>>(),
                v1.frames.iter().map(frame_key).collect::<Vec<_>>(),
                "{game}: golden v1 frames must match v0 frames"
            );
            assert_eq!(*v0.snapshot, *v1.snapshot, "{game}: snapshots must match");
        }
    }

    /// Round-1 item 12b: an OS-level open failure on a `.zst` file is
    /// not-found, not a zstd-format error.
    #[cfg(unix)]
    #[test]
    fn unreadable_zstd_file_is_not_found_not_invalid() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = TempRoot::new();
        root.write_zst("demo/42-0.jsonl.zst", "{}\n");
        let path = root.path.join("demo/42-0.jsonl.zst");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000))
            .expect("make game file unreadable");

        let error =
            parse_game_file(path).expect_err("unreadable zstd file should fail as not-found");
        assert_eq!(status(error), StatusCode::NOT_FOUND);
    }
}
