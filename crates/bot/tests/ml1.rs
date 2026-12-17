//! Integration test for `bot-ml1`: a tiny artifact drives one in-process round.
//!
//! The artifact is generated in a temp directory from `dutch_blitz_ml`'s public
//! training APIs, so the test does not depend on a checked-in model (or on a
//! direct Burn dependency in the bot crate).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use axum::serve;
use dutch_blitz_bot::ml1::{FallbackMode, Ml1Policy};
use dutch_blitz_bot::policy;
use dutch_blitz_ml::dataset::split::GameSplit;
use dutch_blitz_ml::dataset::store::{write_jsonl, DatasetManifest, MANIFEST_FILENAME};
use dutch_blitz_ml::train::{
    train_autoencoder, train_policy, PolicyArtifact, PolicyTrainConfig, TrainingConfig,
};
use dutch_blitz_ml::{RawCandidate, RawTransition, Sample, StateEncoder, TeacherSelection};
use dutch_blitz_protocol::{
    ActionSource, CardColor, DutchPileView, DutchPilesView, GameAction, GamePhase, PlayerView,
    PublicCard, PublicGameView,
};
use dutch_blitz_server::{build_app, AppState, GameRegistry, ServerConfig};
use tokio::net::TcpListener;
use uuid::Uuid;

fn make_view(seed: u64) -> PublicGameView {
    let p0 = "p0".to_owned();
    let p1 = "p1".to_owned();
    let mut dutch = DutchPilesView::empty();
    dutch.blue.push(DutchPileView {
        cards: vec![PublicCard {
            id: format!("{p0}:blue:1"),
            owner: p0.clone(),
            color: CardColor::Blue,
            number: 1,
        }],
        top: Some(1),
        complete: false,
    });
    PublicGameView {
        game_id: "test-game".to_owned(),
        phase: GamePhase::InProgress,
        round: (seed % 7) as u32 + 1,
        target_score: 75,
        post_refill: dutch_blitz_protocol::PostRefill::Manual,
        state_version: seed + 1,
        started_at: None,
        scores: vec![],
        dutch_piles: dutch,
        players: vec![
            PlayerView {
                player_id: p0.clone(),
                name: "P0".to_owned(),
                seat: 0,
                deck_design: dutch_blitz_protocol::DeckDesign::Pump,
                post_piles: vec![vec![]; 3],
                blitz_count: 1,
                blitz_top: Some(PublicCard {
                    id: format!("{p0}:red:1"),
                    owner: p0.clone(),
                    color: CardColor::Red,
                    number: 1,
                }),
                wood_count: 0,
                wood_top: None,
                hand_count: 4,
            },
            PlayerView {
                player_id: p1.clone(),
                name: "P1".to_owned(),
                seat: 1,
                deck_design: dutch_blitz_protocol::DeckDesign::Carriage,
                post_piles: vec![vec![]; 3],
                blitz_count: 0,
                blitz_top: None,
                wood_count: 0,
                wood_top: None,
                hand_count: 5,
            },
        ],
        blitzer: None,
        winners: vec![],
    }
}

fn actions() -> Vec<GameAction> {
    vec![
        GameAction::PlayToDutch {
            source: ActionSource::Blitz,
            card_id: "p0:red:1".to_owned(),
            target_color: CardColor::Red,
        },
        GameAction::DealWood,
        GameAction::MoveToPost {
            source: ActionSource::Wood,
            card_id: "p0:blue:5".to_owned(),
            target_post: 1,
        },
        GameAction::RecycleHand,
    ]
}

fn sample(index: usize) -> Sample {
    let view = make_view(index as u64);
    let encoded = StateEncoder::encode(&view);
    Sample {
        game_id: format!("game-{index}"),
        state_version: view.state_version,
        round: view.round,
        card_classes: encoded.card_classes,
        numeric: encoded.numeric,
        binary: encoded.binary,
    }
}

fn write_dataset(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    let all: Vec<Sample> = (0..10).map(sample).collect();
    write_jsonl(&dir.join("train.jsonl"), &all[..6]).unwrap();
    write_jsonl(&dir.join("val.jsonl"), &all[6..8]).unwrap();
    write_jsonl(&dir.join("test.jsonl"), &all[8..]).unwrap();
    let split = GameSplit {
        train: vec!["train-0".to_owned()],
        val: vec!["val-0".to_owned()],
        test: vec!["test-0".to_owned()],
    };
    let manifest = DatasetManifest::new(
        "ml1-it".to_owned(),
        42,
        vec![
            "data/raw/train-0.jsonl".to_owned(),
            "data/raw/val-0.jsonl".to_owned(),
            "data/raw/test-0.jsonl".to_owned(),
        ],
        &split,
        6,
        2,
        2,
        0,
        BTreeMap::new(),
        0,
        0,
    );
    fs::write(
        dir.join(MANIFEST_FILENAME),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
}

fn raw_record(game: &str, chosen_index: usize, version: u64) -> RawTransition {
    let list = actions();
    RawTransition {
        kind: "transition".to_owned(),
        game_id: game.to_owned(),
        policy: "mid".to_owned(),
        observation_before: make_view(version),
        candidates: list
            .iter()
            .enumerate()
            .map(|(index, action)| RawCandidate {
                label: format!("candidate-{index}"),
                action: action.clone(),
            })
            .collect(),
        chosen: list[chosen_index].clone(),
        accepted: true,
    }
}

fn write_raw(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    let records = [
        raw_record("train-0", 0, 1),
        raw_record("train-0", 1, 2),
        raw_record("train-0", 3, 3),
        raw_record("val-0", 2, 6),
    ];
    let lines: Vec<String> = records
        .iter()
        .map(|record| serde_json::to_string(record).unwrap())
        .collect();
    fs::write(dir.join("00.jsonl"), format!("{}\n", lines.join("\n"))).unwrap();
}

/// Generate a small but valid policy artifact entirely through ML crate APIs.
fn write_tiny_artifact(root: &Path) -> std::path::PathBuf {
    let dataset = root.join("dataset");
    let raw = root.join("raw");
    let base = root.join("base");
    let out = root.join("policy");
    write_dataset(&dataset);
    write_raw(&raw);
    train_autoencoder(&TrainingConfig {
        dataset: dataset.clone(),
        out: base.clone(),
        epochs: 1,
        batch_size: 4,
        learning_rate: 0.02,
        latent_dim: 2,
        seed: 7,
        patience: None,
    })
    .unwrap();
    train_policy(&PolicyTrainConfig {
        raw,
        dataset,
        base_encoder: base,
        out: out.clone(),
        epochs: 1,
        batch_size: 2,
        learning_rate: 0.02,
        seed: 7,
        head_hidden: vec![8],
        freeze_encoder: false,
        patience: None,
        teacher: TeacherSelection::Mixed,
    })
    .unwrap();
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::zombie_processes)]
async fn ml1_bot_plays_a_round_using_the_artifact() {
    let tmp = tempfile::tempdir().unwrap();
    let model_dir = write_tiny_artifact(tmp.path());

    let registry = GameRegistry::new();
    let config = ServerConfig::from_parts(
        "127.0.0.1:0".parse().unwrap(),
        Some(std::path::PathBuf::from("logs")),
        Some(1234),
        30_000,
        1_000,
        2,
    )
    .expect("valid config");
    let app = build_app(AppState::new(config, registry.clone()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let _ = serve(listener, app).await;
    });

    let mut ready = false;
    for _ in 0..50 {
        if ureq_ok(&format!("http://127.0.0.1:{port}/healthz")) {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready, "server did not become ready");

    let server_url = format!("http://127.0.0.1:{port}");
    let out_path = std::env::temp_dir().join(format!("dbz-ml1-{}.out", std::process::id()));
    let err_path = std::env::temp_dir().join(format!("dbz-ml1-{}.err", std::process::id()));
    let mut ml1 = Command::new(env!("CARGO_BIN_EXE_bot-ml1"))
        .args([
            "--server",
            &server_url,
            "--name",
            "Mia",
            "--apm",
            "0",
            "--join-id",
            "ml1",
            "--poll-ms",
            "100",
            "--rounds",
            "1",
            "--model-dir",
            model_dir.to_str().unwrap(),
        ])
        .stdout(fs::File::create(&out_path).unwrap())
        .stderr(fs::File::create(&err_path).unwrap())
        .spawn()
        .expect("spawn bot-ml1");

    let simple_out = std::env::temp_dir().join(format!("dbz-ml1-mid-{}.out", std::process::id()));
    let simple_err = std::env::temp_dir().join(format!("dbz-ml1-mid-{}.err", std::process::id()));
    let mut simple = Command::new(env!("CARGO_BIN_EXE_bot-mid"))
        .args([
            "--server",
            &server_url,
            "--name",
            "Sam",
            "--apm",
            "0",
            "--join-id",
            "ml1-mid",
            "--poll-ms",
            "100",
            "--rounds",
            "1",
        ])
        .stdout(fs::File::create(&simple_out).unwrap())
        .stderr(fs::File::create(&simple_err).unwrap())
        .spawn()
        .expect("spawn bot-mid");

    let timeout = Duration::from_secs(90);
    // A tiny, untrained artifact can leave both bots cycling deal/recycle while
    // the simulator still considers an unuseful post move legal, so a full
    // round is not guaranteed to terminate. After enough model decisions have
    // been submitted, end the round with the server's test-only helper so bot
    // shutdown and the final output can still be asserted deterministically.
    let finish_after = Duration::from_secs(5);
    let start = std::time::Instant::now();
    let mut ml1_status = None;
    let mut simple_status = None;
    let mut forced_finish = false;
    while ml1_status.is_none() || simple_status.is_none() {
        if start.elapsed() > timeout {
            let out = fs::read_to_string(&out_path).unwrap_or_default();
            let err = fs::read_to_string(&err_path).unwrap_or_default();
            let _ = ml1.kill();
            let _ = ml1.wait();
            let _ = simple.kill();
            let _ = simple.wait();
            panic!("bots did not finish within timeout\n--- ml1 out ---\n{out}\n--- ml1 err ---\n{err}");
        }
        if !forced_finish && start.elapsed() > finish_after {
            let out = fs::read_to_string(&out_path).unwrap_or_default();
            if let Some(slot) = parse_game_id(&out).and_then(|id| registry.get_slot(id)) {
                slot.finish_for_testing();
                forced_finish = true;
            }
        }
        if ml1_status.is_none() {
            ml1_status = ml1.try_wait().unwrap();
        }
        if simple_status.is_none() {
            simple_status = simple.try_wait().unwrap();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let ml1_status = ml1_status.unwrap();
    let simple_status = simple_status.unwrap();
    let out = fs::read_to_string(&out_path).unwrap_or_default();
    let err = fs::read_to_string(&err_path).unwrap_or_default();
    assert!(
        ml1_status.success(),
        "bot-ml1 exited non-zero ({ml1_status})\n--- out ---\n{out}\n--- err ---\n{err}"
    );
    assert!(
        simple_status.success(),
        "bot-mid exited non-zero ({simple_status})"
    );

    // Runner output is unchanged: JOINED / START / SCORES still present.
    assert!(out.contains("JOINED:"), "missing JOINED line: {out}");
    assert!(out.contains("START:"), "missing START line: {out}");
    assert!(out.contains("SCORES:"), "missing SCORES line: {out}");

    let game_id = parse_game_id(&out).expect("game id in ml1 output");
    let slot = registry.get_slot(game_id).expect("registry slot");
    let view = slot.view();
    assert!(
        view.phase == GamePhase::RoundOver || view.phase == GamePhase::Finished,
        "expected round_over/finished, got {:?}",
        view.phase
    );

    let player_id = out
        .lines()
        .find_map(|line| line.strip_prefix("JOINED: "))
        .and_then(|rest| {
            rest.split_whitespace()
                .find_map(|part| part.strip_prefix("player_id="))
        })
        .expect("player id in ml1 output");

    let artifact = PolicyArtifact::load(&model_dir).expect("generated artifact loads");
    let submitted = slot
        .action_records()
        .into_iter()
        .filter(|record| record.player_id == player_id)
        .collect::<Vec<_>>();
    assert!(!submitted.is_empty(), "ml1 submitted no actions");

    let model_chosen = submitted.iter().filter(|record| {
        let candidates = policy::candidates(player_id, &record.observation_before, false);
        let actions: Vec<GameAction> = candidates.iter().map(|c| c.action.clone()).collect();
        let Ok(Some(chosen)) = artifact.choose_action(&record.observation_before, &actions) else {
            return false;
        };
        chosen == record.requested
            && policy::mid::choose(&policy::Observation {
                you: player_id.to_owned(),
                view: (*record.observation_before).clone(),
                candidates,
            }) != Some(record.requested.clone())
    });
    assert!(
        model_chosen.count() > 0,
        "no submitted action matched the model's argmax (distinct from the mid fallback)"
    );

    // Startup validation comes from the artifact loader: a schema mismatch must
    // be an actionable error, never a silent load or a panic.
    let manifest_path = model_dir.join("manifest.json");
    let original = fs::read(&manifest_path).unwrap();
    let mut value: serde_json::Value = serde_json::from_slice(&original).unwrap();
    value["feature_schema_version"] = serde_json::json!("not-a-schema");
    fs::write(&manifest_path, serde_json::to_vec(&value).unwrap()).unwrap();
    let err = Ml1Policy::new(Some(model_dir.clone()), FallbackMode::Mid)
        .expect_err("tampered manifest must fail startup");
    assert!(
        err.to_string().contains("feature schema"),
        "error should name the incompatible field: {err}"
    );
    fs::write(&manifest_path, &original).unwrap();

    // The loader checks the artifact's own base/policy normalization agreement;
    // startup must additionally compare it with the compiled encoder. Tamper
    // both copies identically so only the new check can reject the artifact.
    let mut value: serde_json::Value = serde_json::from_slice(&original).unwrap();
    value["normalization"]["max_round"] = serde_json::json!(99.0);
    value["base_encoder"]["normalization"]["max_round"] = serde_json::json!(99.0);
    fs::write(&manifest_path, serde_json::to_vec(&value).unwrap()).unwrap();
    let err = Ml1Policy::new(Some(model_dir.clone()), FallbackMode::Mid)
        .expect_err("tampered normalization must fail startup");
    assert!(
        err.to_string().contains("compiled encoder normalization"),
        "error should name the compiled normalization mismatch: {err}"
    );
    fs::write(&manifest_path, &original).unwrap();
}

fn parse_game_id(output: &str) -> Option<Uuid> {
    output
        .lines()
        .find_map(|line| line.strip_prefix("JOINED: game_id="))
        .and_then(|rest| Uuid::parse_str(rest.split_whitespace().next()?).ok())
}

fn ureq_ok(url: &str) -> bool {
    ureq::get(url)
        .timeout(Duration::from_secs(2))
        .call()
        .map(|response| response.status() == 200)
        .unwrap_or(false)
}
