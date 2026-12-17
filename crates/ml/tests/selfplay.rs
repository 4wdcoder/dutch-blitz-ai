//! End-to-end smoke test for experimental self-play fine-tuning (ticket 14).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use dutch_blitz_ml::dataset::split::GameSplit;
use dutch_blitz_ml::dataset::store::{write_jsonl, DatasetManifest, MANIFEST_FILENAME};
use dutch_blitz_ml::train::policy::{
    train_policy, PolicyArtifact, PolicyManifest, PolicyTrainConfig, POLICY_BEST_CHECKPOINT,
    POLICY_MANIFEST_FILE,
};
use dutch_blitz_ml::train::selfplay::{
    train_selfplay, RewardConfig, RlManifest, SelfPlayConfig, SelfPlayError, ShapingMode,
    RL_ALGORITHM, RL_MANIFEST_FILE, RL_TRAJECTORIES_FILE,
};
use dutch_blitz_ml::train::{train_autoencoder, TrainingConfig};
use dutch_blitz_ml::{RawCandidate, RawTransition, Sample, StateEncoder, TeacherSelection};
use dutch_blitz_protocol::{
    ActionSource, CardColor, DutchPileView, DutchPilesView, GameAction, GamePhase, PlayerView,
    PublicCard, PublicGameView,
};

fn make_view(seed: u64) -> PublicGameView {
    let mut dutch = DutchPilesView::empty();
    dutch.blue.push(DutchPileView {
        cards: vec![PublicCard {
            id: "p0:blue:1".to_owned(),
            owner: "p0".to_owned(),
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
                player_id: "p0".to_owned(),
                name: "P0".to_owned(),
                seat: 0,
                deck_design: dutch_blitz_protocol::DeckDesign::Pump,
                post_piles: vec![vec![]; 3],
                blitz_count: 1,
                blitz_top: Some(PublicCard {
                    id: "p0:red:1".to_owned(),
                    owner: "p0".to_owned(),
                    color: CardColor::Red,
                    number: 1,
                }),
                wood_count: 0,
                wood_top: None,
                hand_count: 4,
            },
            PlayerView {
                player_id: "p1".to_owned(),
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

fn candidates() -> Vec<GameAction> {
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
    let all: Vec<Sample> = (0..8).map(sample).collect();
    write_jsonl(&dir.join("train.jsonl"), &all[..6]).unwrap();
    write_jsonl(&dir.join("val.jsonl"), &all[6..7]).unwrap();
    write_jsonl(&dir.join("test.jsonl"), &all[7..]).unwrap();
    let split = GameSplit {
        train: vec!["train-0".to_owned()],
        val: vec!["val-0".to_owned()],
        test: vec!["test-0".to_owned()],
    };
    let manifest = DatasetManifest::new(
        "selfplay-it".to_owned(),
        42,
        vec![
            "data/raw/train-0.jsonl".to_owned(),
            "data/raw/val-0.jsonl".to_owned(),
            "data/raw/test-0.jsonl".to_owned(),
        ],
        &split,
        6,
        1,
        1,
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

fn raw_record(game: &str, version: u64, chosen_index: usize) -> RawTransition {
    let actions = candidates();
    RawTransition {
        kind: "transition".to_owned(),
        game_id: game.to_owned(),
        policy: "mid".to_owned(),
        observation_before: make_view(version),
        candidates: actions
            .iter()
            .enumerate()
            .map(|(index, action)| RawCandidate {
                label: format!("candidate-{index}"),
                action: action.clone(),
            })
            .collect(),
        chosen: actions[chosen_index].clone(),
        accepted: true,
    }
}

fn write_raw(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    let records = [
        raw_record("train-0", 1, 0),
        raw_record("train-0", 2, 1),
        raw_record("train-0", 3, 3),
        raw_record("val-0", 4, 2),
    ];
    let lines: Vec<String> = records
        .iter()
        .map(|record| serde_json::to_string(record).unwrap())
        .collect();
    fs::write(dir.join("00.jsonl"), format!("{}\n", lines.join("\n"))).unwrap();
}

fn supervised_artifact(tmp: &Path) -> (std::path::PathBuf, Vec<u8>) {
    let dataset = tmp.join("dataset");
    let raw = tmp.join("raw");
    let base = tmp.join("base");
    let source = tmp.join("supervised");
    write_dataset(&dataset);
    write_raw(&raw);
    train_autoencoder(&TrainingConfig {
        dataset: dataset.clone(),
        out: base,
        epochs: 2,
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
        base_encoder: tmp.join("base"),
        out: source.clone(),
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
    let before = fs::read(source.join(POLICY_BEST_CHECKPOINT)).unwrap();
    (source, before)
}

fn config(source: &Path, out: &Path) -> SelfPlayConfig {
    SelfPlayConfig {
        source_artifact: source.to_path_buf(),
        out: out.to_path_buf(),
        games: 1,
        updates: 1,
        batch_size: 16,
        learning_rate: 1e-3,
        temperature: 1.0,
        seed: 7,
        target_score: 3,
        freeze_encoder: true,
        max_steps_per_game: 2_000,
        max_rounds_per_game: 50,
        max_idle_polls: 500,
        ..SelfPlayConfig::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn selfplay_one_update_is_finite_and_writes_a_new_artifact() {
    let tmp = tempfile::tempdir().unwrap();
    let (source, before) = supervised_artifact(tmp.path());
    let out = tmp.path().join("rl");

    let report = train_selfplay(&config(&source, &out)).await.unwrap();
    assert_eq!(report.algorithm, RL_ALGORITHM);
    assert_eq!(report.metrics.games, 1);
    assert_eq!(report.metrics.updates, 1);
    assert!(report.metrics.decisions > 0);
    assert!(report.metrics.steps > 0);
    assert!(
        report.metrics.final_loss.is_finite(),
        "{:?}",
        report.metrics
    );
    assert!(report.metrics.baseline.is_finite());
    assert!(report.metrics.loss_finite);
    assert_eq!(report.source_dir, fs::canonicalize(&source).unwrap());

    // The supervised artifact was never touched.
    assert_eq!(
        fs::read(source.join(POLICY_BEST_CHECKPOINT)).unwrap(),
        before
    );
    let source_manifest: PolicyManifest =
        serde_json::from_str(&fs::read_to_string(source.join(POLICY_MANIFEST_FILE)).unwrap())
            .unwrap();
    assert!(
        source_manifest.rl.is_none(),
        "baseline must stay supervised"
    );

    // The RL artifact is loadable by the same inference API as the baseline.
    let artifact = PolicyArtifact::load(&out).unwrap();
    let view = make_view(11);
    let scores = artifact.score_candidates(&view, &candidates()).unwrap();
    assert_eq!(scores.len(), candidates().len());
    assert!(scores.iter().all(|value| value.is_finite()));
    assert!(scores.iter().all(|value| !value.is_nan()));

    let manifest: PolicyManifest =
        serde_json::from_str(&fs::read_to_string(out.join(POLICY_MANIFEST_FILE)).unwrap()).unwrap();
    let rl: RlManifest =
        serde_json::from_str(&fs::read_to_string(out.join(RL_MANIFEST_FILE)).unwrap()).unwrap();
    assert_eq!(rl.algorithm, RL_ALGORITHM);
    assert_eq!(rl.source_artifact, fs::canonicalize(&source).unwrap());
    assert_eq!(manifest.rl.as_ref(), Some(&rl));
    assert_eq!(rl.metrics.decisions, report.metrics.decisions);

    for name in [
        POLICY_BEST_CHECKPOINT,
        "last.bpk",
        "model.bpk",
        "model.mpk",
        POLICY_MANIFEST_FILE,
        RL_MANIFEST_FILE,
        RL_TRAJECTORIES_FILE,
    ] {
        let path = out.join(name);
        assert!(path.is_file(), "missing artifact {name}");
        assert!(
            fs::metadata(&path).unwrap().len() > 0,
            "empty artifact {name}"
        );
    }

    let trajectory_text = fs::read_to_string(out.join(RL_TRAJECTORIES_FILE)).unwrap();
    let line = trajectory_text.lines().next().unwrap();
    let value: serde_json::Value = serde_json::from_str(line).unwrap();
    assert!(!value["transitions"].as_array().unwrap().is_empty());
    assert!(!value["terminal"].is_null());
    let first = &value["transitions"][0];
    assert!(!first["state"].as_array().unwrap().is_empty());
    assert!(!first["candidate_actions"].as_array().unwrap().is_empty());
    assert!(!first["chosen_index"].is_null());
    assert!(!first["player_rewards"].is_null());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shaping_is_computed_for_each_deciding_player() {
    let tmp = tempfile::tempdir().unwrap();
    let (source, _) = supervised_artifact(tmp.path());
    let out = tmp.path().join("rl-shaped");
    let mut cfg = config(&source, &out);
    cfg.reward = RewardConfig {
        shaping: ShapingMode::RoundScore,
        // Weight 1 lets us read the shaping contribution directly as
        // `reward - player_rewards[seat]`.
        shaping_weight: 1.0,
        ..RewardConfig::default()
    };
    train_selfplay(&cfg).await.unwrap();

    let text = fs::read_to_string(out.join(RL_TRAJECTORIES_FILE)).unwrap();
    let trajectory: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    let mut by_seat: BTreeMap<u64, Vec<f32>> = BTreeMap::new();
    for transition in trajectory["transitions"].as_array().unwrap() {
        let seat = transition["seat"].as_u64().unwrap();
        let reward = transition["reward"].as_f64().unwrap() as f32;
        let rewards = transition["player_rewards"].as_array().unwrap();
        assert_eq!(rewards.len(), 4);
        let outcome = rewards[seat as usize].as_f64().unwrap() as f32;
        by_seat.entry(seat).or_default().push(reward - outcome);
    }
    assert!(by_seat.len() >= 2, "expected more than one seat to act");
    for (seat, values) in &by_seat {
        assert!(
            values.iter().all(|value| value.is_finite()),
            "seat {seat} got a non-finite shaping contribution"
        );
        assert!(
            values.iter().all(|value| (value - values[0]).abs() < 1e-5),
            "seat {seat} got inconsistent shaping across its decisions"
        );
    }
    // Distinct per-seat values are asserted deterministically by the
    // `reward_assignment_uses_each_transitions_own_player` unit test: with a
    // tiny target score the round-score shaping can clamp to 1.0 for every
    // seat, so cross-seat distinctness is not a reliable integration assertion.
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn selfplay_refuses_to_overwrite_the_source_artifact() {
    let tmp = tempfile::tempdir().unwrap();
    let (source, before) = supervised_artifact(tmp.path());
    let mut cfg = config(&source, &source);
    let err = train_selfplay(&cfg).await.err().unwrap();
    assert!(
        matches!(err, SelfPlayError::SourceArtifactCollision { .. }),
        "{err}"
    );
    assert_eq!(
        fs::read(source.join(POLICY_BEST_CHECKPOINT)).unwrap(),
        before
    );

    let alias = tmp.path().join("alias");
    std::os::unix::fs::symlink(fs::canonicalize(&source).unwrap(), &alias).unwrap();
    cfg.out = alias;
    let err = train_selfplay(&cfg).await.err().unwrap();
    assert!(matches!(err, SelfPlayError::SourceArtifactCollision { .. }));
}
