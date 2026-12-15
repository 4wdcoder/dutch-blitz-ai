//! Opt-in, replay-format game logging (issue #2).
//!
//! When the server is started with `--log-dir`, every hosted game is
//! recorded by a background thread into a collector-compatible run layout
//! under that directory: one main `<seed>-<index>.jsonl.zst` file per
//! finished game (zstd-compressed collector `transition`/`game_end`
//! records, so the replay catalog and the ML dataset builder can consume
//! it unchanged) plus a `<seed>-<index>.snapshots.jsonl.zst` sidecar
//! holding the full hidden state at round boundaries and lifecycle
//! metadata. Keeping hidden snapshots in the sidecar preserves the
//! collector format's no-hidden-ids invariant on the replayable file.
//! In-progress games stream to `.tmp` files that are renamed on finish
//! and removed on shutdown, so no temp files are left behind.
//!
//! Logging is fail-open and off the action path: emitters use `try_send`
//! into a bounded channel and never block or fail gameplay on IO errors.

use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::{
        mpsc::{Receiver, SyncSender, TrySendError},
        Arc, Mutex,
    },
    time::{SystemTime, UNIX_EPOCH},
};

use dutch_blitz_core::{HiddenGameState, PostRefill};
use dutch_blitz_protocol::{
    ActionSource, DeckDesign, GameAction, GamePhase, PlayerScoreView, PublicGameView,
};
use serde::Serialize;
use uuid::Uuid;

/// Bounded channel capacity between game slots and the logger thread.
const CHANNEL_CAPACITY: usize = 1024;
/// Compression provenance recorded in the run manifest. Keep these
/// spellings and the level in sync with the collector writer
/// (`crates/bot/src/bin/collect.rs`), the readers in
/// `crates/ml/src/dataset/raw_io.rs` and `crates/server/src/replay.rs`.
const COMPRESSION_FORMAT: &str = "zstd";
const COMPRESSION_EXTENSION: &str = ".jsonl.zst";
const COMPRESSION_LEVEL: i32 = 10;
/// Finished games per run directory before rotating to a fresh run (well
/// below the replay catalog's per-run caps).
const RUN_GAME_LIMIT: usize = 1000;

/// One candidate action as recorded in a transition (mirrors the
/// collector's candidate records: same labels as `policy::candidates`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GameLogCandidate {
    /// Human-readable label (`play_to_dutch blitz ...`, `deal_wood`, ...).
    pub label: String,
    /// The candidate action.
    pub action: GameAction,
}

/// Events emitted by game slots to the logger thread. Carries owned data
/// only; serialization happens on the logger thread.
#[derive(Clone)]
pub enum GameLogEvent {
    /// A game slot was created in the registry.
    GameCreated {
        /// Game identifier.
        game_id: Uuid,
        /// Resolved per-game seed.
        seed: u64,
        /// Configured player count.
        players: u8,
        /// Configured target score.
        target_score: u32,
        /// Refill mode the game runs under.
        post_refill: PostRefill,
    },
    /// A player joined the game.
    PlayerJoined {
        /// Game identifier.
        game_id: Uuid,
        /// Joining player identifier.
        player_id: Uuid,
        /// Display name.
        name: String,
        /// Zero-based seat.
        seat: u8,
        /// Assigned deck design.
        deck_design: DeckDesign,
    },
    /// A round was dealt (barrier released).
    RoundStart {
        /// Game identifier.
        game_id: Uuid,
        /// Round number.
        round: u32,
        /// Resolved per-game seed.
        seed: u64,
        /// Full hidden state after the deal.
        hidden: HiddenGameState,
        /// Public view after the deal.
        public_view: Arc<PublicGameView>,
    },
    /// An applied action (invalid no-ops never reach the log).
    Transition {
        /// Game identifier.
        game_id: Uuid,
        /// Resolved per-game seed.
        seed: u64,
        /// Round number.
        round: u32,
        /// Acting player identifier.
        player_id: String,
        /// Acting player's seat.
        seat: u8,
        /// Policy label recorded for the seat (`"server"`: the server does
        /// not know which client policy drove a seat).
        policy: String,
        /// Public view before the action.
        observation_before: Arc<PublicGameView>,
        /// Legal candidates for the acting player in the before view.
        candidates: Vec<GameLogCandidate>,
        /// The applied action.
        chosen: GameAction,
        /// Public view after the action.
        observation_after: Arc<PublicGameView>,
    },
    /// A round ended (blitz-out or stall), before any game-end handling.
    RoundEnd {
        /// Game identifier.
        game_id: Uuid,
        /// Round number.
        round: u32,
        /// Full hidden state at round end.
        hidden: HiddenGameState,
        /// Public view at round end.
        public_view: Arc<PublicGameView>,
    },
    /// The game finished; finalizes the game file and manifest entry.
    GameEnd {
        /// Game identifier.
        game_id: Uuid,
        /// Resolved per-game seed.
        seed: u64,
        /// Whether the game reached `Finished` (always true today).
        finished: bool,
        /// Final cumulative scores.
        scores: Vec<PlayerScoreView>,
        /// Winner player identifiers.
        winners: Vec<String>,
        /// Player who emptied their Blitz pile, if any.
        blitzer: Option<String>,
    },
    /// Internal sentinel: flush everything and stop the logger thread.
    Shutdown,
}

/// Background game logger. Cheap to clone (channel sender + shared join
/// handle); clones held by registry, slots, and `main` all feed the one
/// logger thread.
#[derive(Clone)]
pub struct GameLogger {
    tx: SyncSender<GameLogEvent>,
    handle: Arc<Mutex<Option<std::thread::JoinHandle<()>>>>,
    run_dir: PathBuf,
}

impl GameLogger {
    /// Starts a logger writing a fresh run directory under `dir`.
    ///
    /// Directory creation failure is traced and tolerated (fail-open):
    /// subsequent writes are likewise dropped with a warning, gameplay is
    /// never affected.
    pub fn start(dir: &Path, run_seed: u64, players: u8, target_score: u32) -> Self {
        let run_name = format!("server-{}-{}", std::process::id(), now_ms());
        let run_dir = dir.join(&run_name);
        if let Err(error) = std::fs::create_dir_all(&run_dir) {
            tracing::warn!(error = %error, dir = %run_dir.display(), "failed to create game log run directory");
        }
        let (tx, rx) = std::sync::mpsc::sync_channel(CHANNEL_CAPACITY);
        let state = WriterState::new(
            dir.to_path_buf(),
            run_dir.clone(),
            run_name,
            run_seed,
            players,
            target_score,
        );
        let handle = std::thread::Builder::new()
            .name("game-logger".to_owned())
            .spawn(move || run_logger(rx, state))
            .ok();
        if handle.is_none() {
            tracing::warn!("failed to spawn game logger thread; game logging disabled");
        }
        Self {
            tx,
            handle: Arc::new(Mutex::new(handle)),
            run_dir,
        }
    }

    /// Returns the run directory this logger writes into.
    pub fn run_dir(&self) -> &Path {
        &self.run_dir
    }

    /// Queues an event for the logger thread without ever blocking.
    /// Full/disconnected channels drop the event with a warning
    /// (fail-open: gameplay must not depend on logging).
    pub fn emit(&self, event: GameLogEvent) {
        match self.tx.try_send(event) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                tracing::warn!("game log channel full; dropping log event");
            }
            Err(TrySendError::Disconnected(_)) => {
                tracing::warn!("game logger stopped; dropping log event");
            }
        }
    }

    /// Flushes all writers and joins the logger thread. Idempotent:
    /// later calls are no-ops. Events emitted after `finish` are dropped
    /// with a warning via [`Self::emit`].
    pub fn finish(&self) {
        let _ = self.tx.send(GameLogEvent::Shutdown);
        let handle = self
            .handle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

// ---- Collector-format output records (v0 explicit form) ----

#[derive(Serialize)]
#[serde(tag = "kind")]
enum MainRecord {
    #[serde(rename = "transition")]
    Transition(TransitionOut),
    #[serde(rename = "game_end")]
    GameEnd(GameEndOut),
}

#[derive(Serialize)]
struct TransitionOut {
    game_id: String,
    seed: u64,
    round: u32,
    step: u64,
    player_id: String,
    seat: u8,
    policy: String,
    observation_before: Arc<PublicGameView>,
    candidates: Vec<GameLogCandidate>,
    chosen: GameAction,
    accepted: bool,
    observation_after: Arc<PublicGameView>,
}

#[derive(Serialize)]
struct GameEndOut {
    game_id: String,
    seed: u64,
    finished: bool,
    scores: Vec<PlayerScoreView>,
    winners: Vec<String>,
    blitzer: Option<String>,
}

#[derive(Serialize, Clone)]
struct SummaryOut {
    index: u32,
    file: String,
    records: usize,
    steps: Option<u64>,
    scores: Vec<PlayerScoreView>,
    winners: Vec<String>,
    blitzer: Option<String>,
}

#[derive(Serialize)]
struct ManifestCompressionOut {
    format: &'static str,
    extension: &'static str,
    level: i32,
}

#[derive(Serialize)]
struct ManifestOut {
    seed: u64,
    policy_mix: String,
    players: u8,
    target_score: u32,
    games: u32,
    records: u64,
    format_version: u32,
    compression: ManifestCompressionOut,
    game_summaries: Vec<SummaryOut>,
}

// ---- Logger thread state ----

struct GameWriter {
    run_dir: PathBuf,
    tmp_main: PathBuf,
    tmp_sidecar: PathBuf,
    main: BufWriter<zstd::stream::write::Encoder<'static, File>>,
    sidecar: BufWriter<zstd::stream::write::Encoder<'static, File>>,
    step: u64,
    records: u64,
}

#[derive(Default)]
struct RunState {
    next_index: u32,
    total_records: u64,
    summaries: Vec<SummaryOut>,
}

struct WriterState {
    root: PathBuf,
    run_name_base: String,
    run_seq: u32,
    current_run_dir: PathBuf,
    run_seed: u64,
    players: u8,
    target_score: u32,
    runs: HashMap<PathBuf, RunState>,
    games: HashMap<Uuid, GameWriter>,
}

impl WriterState {
    fn new(
        root: PathBuf,
        run_dir: PathBuf,
        run_name_base: String,
        run_seed: u64,
        players: u8,
        target_score: u32,
    ) -> Self {
        Self {
            root,
            run_name_base,
            run_seq: 0,
            current_run_dir: run_dir,
            run_seed,
            players,
            target_score,
            runs: HashMap::new(),
            games: HashMap::new(),
        }
    }

    fn run_state(&mut self, run_dir: &Path) -> &mut RunState {
        self.runs.entry(run_dir.to_path_buf()).or_default()
    }

    /// Rotates to a fresh run directory when the current one is full.
    /// In-flight writers keep their own (previous) run directory.
    fn maybe_rotate(&mut self) {
        let full = self
            .runs
            .get(&self.current_run_dir)
            .is_some_and(|run| run.summaries.len() >= RUN_GAME_LIMIT);
        if full {
            self.run_seq += 1;
            self.current_run_dir = self
                .root
                .join(format!("{}-{}", self.run_name_base, self.run_seq));
            if let Err(error) = std::fs::create_dir_all(&self.current_run_dir) {
                tracing::warn!(error = %error, dir = %self.current_run_dir.display(), "failed to create rotated game log run directory");
            }
        }
    }

    fn ensure_writer(&mut self, game_id: Uuid) -> Option<&mut GameWriter> {
        if !self.games.contains_key(&game_id) {
            self.maybe_rotate();
            let run_dir = self.current_run_dir.clone();
            if let Err(error) = std::fs::create_dir_all(&run_dir) {
                tracing::warn!(error = %error, dir = %run_dir.display(), "failed to create game log run directory");
                return None;
            }
            let tmp_main = run_dir.join(format!("{game_id}.jsonl.zst.tmp"));
            let tmp_sidecar = run_dir.join(format!("{game_id}.snapshots.jsonl.zst.tmp"));
            let main = open_writer(&tmp_main)?;
            let sidecar = open_writer(&tmp_sidecar)?;
            self.games.insert(
                game_id,
                GameWriter {
                    run_dir,
                    tmp_main,
                    tmp_sidecar,
                    main,
                    sidecar,
                    step: 0,
                    records: 0,
                },
            );
        }
        self.games.get_mut(&game_id)
    }

    fn write_main(&mut self, game_id: Uuid, record: MainRecord) {
        let Some(writer) = self.ensure_writer(game_id) else {
            return;
        };
        match serde_json::to_string(&record) {
            Ok(line) => {
                if let Err(error) = writer
                    .main
                    .write_all(line.as_bytes())
                    .and_then(|()| writer.main.write_all(b"\n"))
                {
                    tracing::warn!(error = %error, %game_id, "failed to write game log record");
                } else {
                    writer.records += 1;
                }
            }
            Err(error) => {
                tracing::warn!(error = %error, %game_id, "failed to serialize game log record")
            }
        }
    }

    fn write_sidecar(&mut self, game_id: Uuid, value: serde_json::Value) {
        let Some(writer) = self.ensure_writer(game_id) else {
            return;
        };
        match serde_json::to_string(&value) {
            Ok(line) => {
                if let Err(error) = writer
                    .sidecar
                    .write_all(line.as_bytes())
                    .and_then(|()| writer.sidecar.write_all(b"\n"))
                {
                    tracing::warn!(error = %error, %game_id, "failed to write game log snapshot");
                }
            }
            Err(error) => {
                tracing::warn!(error = %error, %game_id, "failed to serialize game log snapshot")
            }
        }
    }

    fn finalize(
        &mut self,
        game_id: Uuid,
        seed: u64,
        finished: bool,
        scores: Vec<PlayerScoreView>,
        winners: Vec<String>,
        blitzer: Option<String>,
    ) {
        // The terminal record is part of the game file (collector format).
        self.write_main(
            game_id,
            MainRecord::GameEnd(GameEndOut {
                game_id: game_id.to_string(),
                seed,
                finished,
                scores: scores.clone(),
                winners: winners.clone(),
                blitzer: blitzer.clone(),
            }),
        );
        let Some(writer) = self.games.remove(&game_id) else {
            return;
        };
        let run_dir = writer.run_dir.clone();
        let tmp_main = writer.tmp_main.clone();
        let tmp_sidecar = writer.tmp_sidecar.clone();
        let records = writer.records;
        let steps = (writer.step > 0).then_some(writer.step - 1);
        let GameWriter { main, sidecar, .. } = writer;
        finish_compressed(main, game_id);
        finish_compressed(sidecar, game_id);

        let (index, file) = {
            let run = self.run_state(&run_dir);
            let index = run.next_index;
            run.next_index += 1;
            run.total_records += records;
            (
                index,
                format!("{}-{index}{COMPRESSION_EXTENSION}", self.run_seed),
            )
        };
        let sidecar_file = format!("{}-{index}.snapshots{COMPRESSION_EXTENSION}", self.run_seed);
        if let Err(error) = std::fs::rename(&tmp_main, run_dir.join(&file)) {
            tracing::warn!(error = %error, %game_id, "failed to finalize game log file");
        }
        if let Err(error) = std::fs::rename(&tmp_sidecar, run_dir.join(&sidecar_file)) {
            tracing::warn!(error = %error, %game_id, "failed to finalize game log snapshots");
        }
        self.run_state(&run_dir).summaries.push(SummaryOut {
            index,
            file,
            records: records as usize,
            steps,
            scores,
            winners,
            blitzer,
        });
        self.write_manifest(&run_dir);
    }

    fn write_manifest(&mut self, run_dir: &Path) {
        let (seed, players, target_score) = (self.run_seed, self.players, self.target_score);
        let run = self.run_state(run_dir);
        let manifest = ManifestOut {
            seed,
            policy_mix: "server".to_owned(),
            players,
            target_score,
            games: run.summaries.len() as u32,
            records: run.total_records,
            format_version: 0,
            compression: ManifestCompressionOut {
                format: COMPRESSION_FORMAT,
                extension: COMPRESSION_EXTENSION,
                level: COMPRESSION_LEVEL,
            },
            game_summaries: run.summaries.clone(),
        };
        let Ok(text) = serde_json::to_string(&manifest) else {
            tracing::warn!(dir = %run_dir.display(), "failed to serialize game log manifest");
            return;
        };
        let tmp = run_dir.join("manifest.json.tmp");
        let target = run_dir.join("manifest.json");
        if let Err(error) = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, &target))
        {
            tracing::warn!(error = %error, dir = %run_dir.display(), "failed to write game log manifest");
        }
    }

    fn flush_all(&mut self) {
        for (game_id, writer) in &mut self.games {
            if let Err(error) = writer.main.flush().and_then(|()| writer.sidecar.flush()) {
                tracing::warn!(error = %error, %game_id, "failed to flush game log file");
            }
        }
    }

    /// Removes every remaining `.tmp` file (in-progress game files and
    /// transient manifest writes) from this logger's run directories.
    /// Called once, as the logger thread exits: finished games were
    /// already renamed into place, unfinished partials are discarded
    /// rather than left behind in the log folder.
    fn cleanup_tmp_files(&mut self) {
        self.games.clear();
        let mut run_dirs: Vec<PathBuf> = self.runs.keys().cloned().collect();
        if !run_dirs.contains(&self.current_run_dir) {
            run_dirs.push(self.current_run_dir.clone());
        }
        for run_dir in &run_dirs {
            let Ok(entries) = std::fs::read_dir(run_dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let is_tmp = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.ends_with(".tmp"));
                if is_tmp {
                    if let Err(error) = std::fs::remove_file(&path) {
                        tracing::warn!(error = %error, path = %path.display(), "failed to remove stale game log temp file");
                    }
                }
            }
            // A run left with no finished games is empty once its temp
            // files are gone; remove the directory itself (fails harmlessly
            // when finished files remain).
            let _ = std::fs::remove_dir(run_dir);
        }
    }
}

fn open_writer(path: &Path) -> Option<BufWriter<zstd::stream::write::Encoder<'static, File>>> {
    let file = match OpenOptions::new().create(true).append(true).open(path) {
        Ok(file) => file,
        Err(error) => {
            tracing::warn!(error = %error, path = %path.display(), "failed to open game log file");
            return None;
        }
    };
    match zstd::stream::write::Encoder::new(file, COMPRESSION_LEVEL) {
        Ok(encoder) => Some(BufWriter::new(encoder)),
        Err(error) => {
            tracing::warn!(error = %error, path = %path.display(), "failed to create game log compressor");
            None
        }
    }
}

fn finish_compressed(
    writer: BufWriter<zstd::stream::write::Encoder<'static, File>>,
    game_id: Uuid,
) {
    match writer.into_inner() {
        Ok(encoder) => {
            if let Err(error) = encoder.finish() {
                tracing::warn!(error = %error, %game_id, "failed to finish game log file");
            }
        }
        Err(error) => {
            tracing::warn!(error = %error, %game_id, "failed to flush game log file");
        }
    }
}

fn run_logger(rx: Receiver<GameLogEvent>, mut state: WriterState) {
    while let Ok(event) = rx.recv() {
        match event {
            GameLogEvent::Shutdown => break,
            GameLogEvent::GameCreated {
                game_id,
                seed,
                players,
                target_score,
                post_refill,
            } => {
                state.write_sidecar(
                    game_id,
                    serde_json::json!({
                        "kind": "game_created",
                        "game_id": game_id.to_string(),
                        "seed": seed,
                        "players": players,
                        "target_score": target_score,
                        "post_refill": if post_refill == PostRefill::Manual { "manual" } else { "automatic" },
                    }),
                );
            }
            GameLogEvent::PlayerJoined {
                game_id,
                player_id,
                name,
                seat,
                deck_design,
            } => {
                state.write_sidecar(
                    game_id,
                    serde_json::json!({
                        "kind": "player_joined",
                        "game_id": game_id.to_string(),
                        "player_id": player_id.to_string(),
                        "name": name,
                        "seat": seat,
                        "deck_design": deck_design,
                    }),
                );
            }
            GameLogEvent::RoundStart {
                game_id,
                round,
                seed,
                hidden,
                public_view,
            } => {
                state.write_sidecar(
                    game_id,
                    serde_json::json!({
                        "kind": "round_start",
                        "game_id": game_id.to_string(),
                        "round": round,
                        "seed": seed,
                        "hidden_state": hidden,
                        "public_view": public_view,
                    }),
                );
            }
            GameLogEvent::Transition {
                game_id,
                seed,
                round,
                player_id,
                seat,
                policy,
                observation_before,
                candidates,
                chosen,
                observation_after,
            } => {
                let step = state.games.get(&game_id).map_or(0, |writer| writer.step);
                state.write_main(
                    game_id,
                    MainRecord::Transition(TransitionOut {
                        game_id: game_id.to_string(),
                        seed,
                        round,
                        step,
                        player_id,
                        seat,
                        policy,
                        observation_before,
                        candidates,
                        chosen,
                        accepted: true,
                        observation_after,
                    }),
                );
                if let Some(writer) = state.games.get_mut(&game_id) {
                    writer.step += 1;
                }
            }
            GameLogEvent::RoundEnd {
                game_id,
                round,
                hidden,
                public_view,
            } => {
                state.write_sidecar(
                    game_id,
                    serde_json::json!({
                        "kind": "round_end",
                        "game_id": game_id.to_string(),
                        "round": round,
                        "hidden_state": hidden,
                        "public_view": public_view,
                    }),
                );
            }
            GameLogEvent::GameEnd {
                game_id,
                seed,
                finished,
                scores,
                winners,
                blitzer,
            } => {
                state.finalize(game_id, seed, finished, scores, winners, blitzer);
            }
        }
    }
    state.flush_all();
    state.cleanup_tmp_files();
}

/// Legal candidates for `player_id` in `view`, mirroring the bot crate's
/// `policy::candidates` ordering and labels (the server cannot depend on
/// the bot crate). Used only for log records.
pub fn candidates_for(player_id: &str, view: &PublicGameView) -> Vec<GameLogCandidate> {
    if view.phase != GamePhase::InProgress {
        return Vec::new();
    }
    let Some(me) = view.players.iter().find(|p| p.player_id == player_id) else {
        return Vec::new();
    };
    let dutch = &view.dutch_piles;
    let mut out = Vec::new();
    let dutch_candidate = |card: &dutch_blitz_protocol::PublicCard,
                           source: &ActionSource,
                           label: String,
                           out: &mut Vec<GameLogCandidate>| {
        if dutch.accepts(card.color, card.number) {
            out.push(GameLogCandidate {
                label,
                action: GameAction::PlayToDutch {
                    source: source.clone(),
                    card_id: card.id.clone(),
                    target_color: card.color,
                },
            });
        }
    };
    if let Some(card) = &me.blitz_top {
        dutch_candidate(
            card,
            &ActionSource::Blitz,
            format!("play_to_dutch blitz {}", card.id),
            &mut out,
        );
    }
    for (i, pile) in me.post_piles.iter().enumerate() {
        if let Some(card) = pile.last() {
            dutch_candidate(
                card,
                &ActionSource::Post { index: i as u8 },
                format!("play_to_dutch post {} {}", i, card.id),
                &mut out,
            );
        }
    }
    if let Some(card) = &me.wood_top {
        dutch_candidate(
            card,
            &ActionSource::Wood,
            format!("play_to_dutch wood {}", card.id),
            &mut out,
        );
    }
    if me.hand_count > 0 {
        out.push(GameLogCandidate {
            label: "deal_wood".to_owned(),
            action: GameAction::DealWood,
        });
    }
    if me.wood_count > 0 && me.hand_count == 0 {
        out.push(GameLogCandidate {
            label: "recycle_hand".to_owned(),
            action: GameAction::RecycleHand,
        });
    }
    if view.post_refill == PostRefill::Manual {
        if let Some(card) = &me.blitz_top {
            for (i, pile) in me.post_piles.iter().enumerate() {
                if pile.is_empty() {
                    out.push(GameLogCandidate {
                        label: format!("fill_post blitz {} -> post {}", card.id, i),
                        action: GameAction::MoveToPost {
                            source: ActionSource::Blitz,
                            card_id: card.id.clone(),
                            target_post: i as u8,
                        },
                    });
                }
            }
        }
    }
    let mut sources: Vec<(ActionSource, &dutch_blitz_protocol::PublicCard)> = Vec::new();
    if let Some(card) = &me.blitz_top {
        sources.push((ActionSource::Blitz, card));
    }
    for (i, pile) in me.post_piles.iter().enumerate() {
        if let Some(card) = pile.last() {
            sources.push((ActionSource::Post { index: i as u8 }, card));
        }
    }
    if let Some(card) = &me.wood_top {
        sources.push((ActionSource::Wood, card));
    }
    for (source, card) in &sources {
        for (target_post, target_pile) in me.post_piles.iter().enumerate() {
            if let ActionSource::Post { index } = source {
                if *index as usize == target_post {
                    continue;
                }
            }
            let Some(target_top) = target_pile.last() else {
                continue;
            };
            if card.number.checked_add(1) == Some(target_top.number)
                && card.color.gender() != target_top.color.gender()
            {
                out.push(GameLogCandidate {
                    label: format!(
                        "move_to_post {source:?} {} -> post {}",
                        card.id, target_post
                    ),
                    action: GameAction::MoveToPost {
                        source: source.clone(),
                        card_id: card.id.clone(),
                        target_post: target_post as u8,
                    },
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use dutch_blitz_protocol::{CardColor, DeckDesign, PlayerView};

    fn view_with(post_refill: PostRefill) -> PublicGameView {
        let mut view = PublicGameView::waiting("g-1", 75);
        view.phase = GamePhase::InProgress;
        view.post_refill = post_refill;
        view.players = vec![PlayerView {
            player_id: "p1".to_owned(),
            name: "Alice".to_owned(),
            seat: 0,
            deck_design: DeckDesign::Pump,
            post_piles: vec![
                vec![],
                vec![dutch_blitz_protocol::PublicCard {
                    id: "p1:yellow:6".to_owned(),
                    owner: "p1".to_owned(),
                    color: CardColor::Yellow,
                    number: 6,
                }],
            ],
            blitz_count: 3,
            blitz_top: Some(dutch_blitz_protocol::PublicCard {
                id: "p1:blue:5".to_owned(),
                owner: "p1".to_owned(),
                color: CardColor::Blue,
                number: 5,
            }),
            wood_count: 0,
            wood_top: None,
            hand_count: 0,
        }];
        view
    }

    #[test]
    fn candidates_include_fill_only_in_manual_mode() {
        let fill = GameAction::MoveToPost {
            source: ActionSource::Blitz,
            card_id: "p1:blue:5".to_owned(),
            target_post: 0,
        };
        let manual = candidates_for("p1", &view_with(PostRefill::Manual));
        assert!(manual.iter().any(|c| c.action == fill));
        assert!(manual
            .iter()
            .any(|c| c.label == "fill_post blitz p1:blue:5 -> post 0"));

        let automatic = candidates_for("p1", &view_with(PostRefill::Automatic));
        assert!(!automatic.iter().any(|c| c.action == fill));
        // The ordinary Blitz -> Post stack onto the non-empty pile (blue 5
        // onto yellow 6) is offered in both modes.
        let stack = GameAction::MoveToPost {
            source: ActionSource::Blitz,
            card_id: "p1:blue:5".to_owned(),
            target_post: 1,
        };
        assert!(manual.iter().any(|c| c.action == stack));
        assert!(automatic.iter().any(|c| c.action == stack));
    }
}
