//! Integration tests for opt-in server game logging (issue #2).

use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use dutch_blitz_core::GameConfig;
use dutch_blitz_protocol::GameAction;
use dutch_blitz_server::{GameLogger, GameRegistry, ReplayCatalog};
use serde_json::Value;

fn temp_root(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("dbz-{tag}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    root
}

fn read_text_decompressed(path: &Path) -> String {
    use std::io::Read;
    let file = fs::File::open(path).expect("log file should be readable");
    let mut decoder = zstd::stream::read::Decoder::new(file).expect("zstd decoder should init");
    let mut text = String::new();
    decoder
        .read_to_string(&mut text)
        .expect("compressed log should decode");
    text
}

fn read_lines(path: &Path) -> Vec<Value> {
    let text = read_text_decompressed(path);
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("log line should be JSON"))
        .collect()
}

/// Joins two players, releases the start barrier, applies one DealWood per
/// the returned slot, and force-finishes the game (test-util helper).
async fn play_started_game(registry: &GameRegistry, seed: u64) -> uuid::Uuid {
    let stored = registry.create(
        GameConfig::new(2, 3, Some(seed)).expect("valid game config"),
        None,
    );
    let slot = registry
        .get_slot(stored.game_id())
        .expect("slot should exist");
    let alice = slot.join("Alice".to_owned()).expect("alice joins");
    let bob = slot.join("Bob".to_owned()).expect("bob joins");
    tokio::join!(
        async {
            slot.start(alice.token, Duration::from_secs(5))
                .await
                .expect("alice starts")
        },
        async {
            slot.start(bob.token, Duration::from_secs(5))
                .await
                .expect("bob starts")
        },
    );
    slot.apply_action(alice.player_id, format!("log-{seed}"), GameAction::DealWood)
        .expect("deal should be accepted");
    slot.finish_for_testing();
    stored.game_id()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn logging_disabled_writes_nothing() {
    let root = temp_root("logging-off");
    // No logger attached (the --log-dir omitted case): gameplay works and
    // the would-be log directory is never created.
    let registry = GameRegistry::new();
    play_started_game(&registry, 7).await;
    assert!(!root.exists(), "nothing written without a logger");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn enabled_logging_writes_replayable_run_with_hidden_sidecar() {
    let root = temp_root("logging-on");
    let logger = GameLogger::start(&root, 4242, 2, 3);
    let run_dir = logger.run_dir().to_path_buf();
    let registry = GameRegistry::new().with_game_logger(logger.clone());
    play_started_game(&registry, 7).await;
    play_started_game(&registry, 8).await;
    logger.finish();

    // Manifest: two finished games, collector-compatible summaries.
    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(run_dir.join("manifest.json")).expect("manifest"))
            .expect("manifest should parse");
    assert_eq!(manifest["games"], 2);
    assert_eq!(manifest["format_version"], 0);
    assert_eq!(manifest["compression"]["format"], "zstd");
    assert_eq!(manifest["compression"]["extension"], ".jsonl.zst");
    assert_eq!(manifest["compression"]["level"], 10);
    let summaries = manifest["game_summaries"].as_array().expect("summaries");
    assert_eq!(summaries.len(), 2);
    assert_eq!(summaries[0]["index"], 0);
    assert_eq!(summaries[0]["file"], "4242-0.jsonl.zst");
    assert_eq!(summaries[1]["file"], "4242-1.jsonl.zst");

    // No temp files are left behind once the logger has finished.
    let leftovers: Vec<String> = fs::read_dir(&run_dir)
        .expect("run dir readable")
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.ends_with(".tmp"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "no .tmp files left behind: {leftovers:?}"
    );

    // Main file: collector transition + game_end records only.
    let main_path = run_dir.join("4242-0.jsonl.zst");
    let main_text = read_text_decompressed(&main_path);
    let records = read_lines(&main_path);
    let kinds: Vec<&str> = records
        .iter()
        .map(|r| r["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds.last(), Some(&"game_end"));
    let transition = records
        .iter()
        .find(|r| r["kind"] == "transition")
        .expect("transition");
    assert_eq!(transition["chosen"]["type"], "deal_wood");
    assert_eq!(transition["accepted"], true);
    assert!(
        transition["candidates"]
            .as_array()
            .is_some_and(|c| !c.is_empty()),
        "transition carries the candidate list"
    );
    assert_eq!(transition["seed"], 7);

    // Sidecar: lifecycle + hidden snapshots, including buried Blitz ids
    // that must NOT leak into the replayable main file.
    let sidecar_path = run_dir.join("4242-0.snapshots.jsonl.zst");
    let sidecar = read_lines(&sidecar_path);
    let sidecar_kinds: Vec<&str> = sidecar.iter().filter_map(|r| r["kind"].as_str()).collect();
    for expected in ["game_created", "player_joined", "round_start", "round_end"] {
        assert!(
            sidecar_kinds.contains(&expected),
            "sidecar should contain {expected}, got {sidecar_kinds:?}"
        );
    }
    let round_start = sidecar
        .iter()
        .find(|r| r["kind"] == "round_start")
        .expect("round_start snapshot");
    let hidden_blitz: Vec<String> = round_start["hidden_state"]["players"][0]["blitz"]
        .as_array()
        .expect("hidden blitz pile")
        .iter()
        .map(|card| card["id"].as_str().expect("card id").to_owned())
        .collect();
    assert_eq!(hidden_blitz.len(), 10);
    for buried_id in &hidden_blitz[..hidden_blitz.len() - 1] {
        assert!(
            !main_text.contains(buried_id),
            "buried blitz id {buried_id} leaked into the replayable log file"
        );
    }

    // Replayable immediately: the catalog rooted at the log directory
    // lists the run and loads the game into frames.
    let catalog = ReplayCatalog::new(&root);
    let runs = catalog.list_runs().await.expect("list runs");
    let run_name = run_dir
        .file_name()
        .expect("run name")
        .to_str()
        .expect("utf8 run name");
    assert!(
        runs.iter()
            .any(|run| run.name == run_name && run.games == 2),
        "catalog should list the logged run with 2 games: {runs:?}"
    );
    let games = catalog.list_games(run_name).await.expect("list games");
    assert_eq!(games.len(), 2);
    let data = catalog.load_game(run_name, 0).await.expect("load game 0");
    assert!(!data.frames.is_empty(), "replay frames built from the log");

    let _ = fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn logging_is_fail_open_when_log_dir_unwritable() {
    let root = temp_root("logging-bad");
    fs::create_dir_all(&root).expect("create temp root");
    let blocker = root.join("blocker");
    fs::write(&blocker, b"not a directory").expect("write blocker file");
    let bad_log_dir = blocker.join("logs");

    let logger = GameLogger::start(&bad_log_dir, 1, 2, 3);
    let registry = GameRegistry::new().with_game_logger(logger.clone());
    // Gameplay (join/start/deal/finish) succeeds despite the broken logger.
    play_started_game(&registry, 9).await;
    tokio::time::timeout(Duration::from_secs(5), async { logger.finish() })
        .await
        .expect("logger finish should not hang on IO failure");

    let _ = fs::remove_dir_all(&root);
}
