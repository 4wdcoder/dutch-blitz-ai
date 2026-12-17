//! End-to-end tests for the supervised candidate-scoring policy (ticket 11).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use burn::module::{Module, ModuleVisitor, Param};
use burn::tensor::Tensor;
use dutch_blitz_ml::dataset::split::GameSplit;
use dutch_blitz_ml::dataset::store::{write_jsonl, DatasetManifest, MANIFEST_FILENAME};
use dutch_blitz_ml::model::autoencoder::cpu_device;
use dutch_blitz_ml::train::artifact::Artifact;
use dutch_blitz_ml::train::policy::{
    build_policy, load_policy_checkpoint, train_policy, PolicyArtifact, PolicyArtifactError,
    PolicyManifest, PolicyTrainConfig, PolicyTrainError, POLICY_BEST_CHECKPOINT,
    POLICY_LAST_CHECKPOINT, POLICY_MANIFEST_FILE,
};
use dutch_blitz_ml::train::{train_autoencoder, TrainingConfig};
use dutch_blitz_ml::{RawCandidate, RawTransition, Sample, StateEncoder, TeacherSelection};
use dutch_blitz_protocol::{
    ActionSource, CardColor, DutchPileView, DutchPilesView, GameAction, GamePhase, PlayerView,
    PublicCard, PublicGameView,
};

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

/// A dataset directory usable by both the base autoencoder and policy trainer.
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
        "policy-it".to_owned(),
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

fn raw_record(
    game: &str,
    policy: &str,
    accepted: bool,
    chosen_index: usize,
    version: u64,
) -> RawTransition {
    let actions = candidates();
    RawTransition {
        kind: "transition".to_owned(),
        game_id: game.to_owned(),
        policy: policy.to_owned(),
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
        accepted,
    }
}

fn write_raw(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    let records = [
        // Kept: train games, mid, accepted, chosen is a candidate.
        raw_record("train-0", "mid", true, 0, 1),
        raw_record("train-0", "mid", true, 1, 2),
        raw_record("train-0", "mid", true, 3, 3),
        // Dropped: wrong policy, rejected, or chosen action not in candidates.
        raw_record("train-0", "simple", true, 2, 4),
        raw_record("train-0", "mid", false, 2, 5),
        {
            let mut wrong = raw_record("train-0", "mid", true, 3, 8);
            wrong.candidates.truncate(3); // chosen RecycleHand is no longer a candidate
            wrong
        },
        // Kept: validation game.
        raw_record("val-0", "mid", true, 2, 6),
        // Dropped: test game is not part of the policy splits.
        raw_record("test-0", "mid", true, 1, 7),
    ];
    let lines: Vec<String> = records
        .iter()
        .map(|record| serde_json::to_string(record).unwrap())
        .collect();
    fs::write(dir.join("00.jsonl"), format!("{}\n", lines.join("\n"))).unwrap();
}

fn train_base(dir: &Path, out: &Path) {
    train_autoencoder(&TrainingConfig {
        dataset: dir.to_path_buf(),
        out: out.to_path_buf(),
        epochs: 2,
        batch_size: 4,
        learning_rate: 0.02,
        latent_dim: 2,
        seed: 7,
        patience: None,
    })
    .unwrap();
}

#[derive(Default)]
struct WeightSnapshot(Vec<Vec<f32>>);

impl ModuleVisitor for WeightSnapshot {
    fn visit_float<const D: usize>(&mut self, param: &Param<Tensor<D>>) {
        self.0.push(
            param
                .val()
                .to_data()
                .as_slice::<f32>()
                .expect("f32 parameter")
                .to_vec(),
        );
    }
}

fn weights(module: &impl Module) -> Vec<Vec<f32>> {
    let mut snapshot = WeightSnapshot::default();
    module.visit(&mut snapshot);
    snapshot.0
}

fn base_encoder_weights(base: &Path) -> Vec<Vec<f32>> {
    let artifact = Artifact::load(base).unwrap();
    weights(&artifact.model.encoder)
}

fn policy_encoder_weights(out: &Path) -> Vec<Vec<f32>> {
    let manifest: PolicyManifest =
        serde_json::from_str(&fs::read_to_string(out.join(POLICY_MANIFEST_FILE)).unwrap()).unwrap();
    let device = cpu_device();
    let mut model = build_policy(&manifest.model, &device).unwrap();
    load_policy_checkpoint(&mut model, &out.join(POLICY_BEST_CHECKPOINT)).unwrap();
    weights(&model.encoder)
}

fn config(dataset: &Path, raw: &Path, base: &Path, out: &Path) -> PolicyTrainConfig {
    PolicyTrainConfig {
        raw: raw.to_path_buf(),
        dataset: dataset.to_path_buf(),
        base_encoder: base.to_path_buf(),
        out: out.to_path_buf(),
        epochs: 2,
        batch_size: 2,
        learning_rate: 0.02,
        seed: 7,
        head_hidden: vec![8],
        freeze_encoder: false,
        patience: None,
        teacher: TeacherSelection::Mixed,
    }
}

#[test]
fn train_policy_end_to_end_artifact_and_inference() {
    let tmp = tempfile::tempdir().unwrap();
    let dataset = tmp.path().join("dataset");
    let raw = tmp.path().join("raw");
    let base = tmp.path().join("base");
    let out = tmp.path().join("policy");
    write_dataset(&dataset);
    write_raw(&raw);
    train_base(&dataset, &base);

    let report = train_policy(&config(&dataset, &raw, &base, &out)).unwrap();
    assert_eq!(report.epochs_completed, 2);
    assert_eq!(report.train_samples, 3);
    assert_eq!(report.val_samples, 1);
    assert!(report.best_val_nll.is_finite());

    let manifest_path = out.join(POLICY_MANIFEST_FILE);
    let manifest: PolicyManifest =
        serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
    assert_eq!(manifest.model_version, "ml-candidate-policy-v1");
    assert_eq!(
        manifest.feature_schema_version,
        dutch_blitz_ml::FeatureSchema::VERSION
    );
    assert_eq!(manifest.base_encoder.latent_dim, 2);
    assert!(!manifest.base_encoder.artifact_dir.as_os_str().is_empty());
    assert_eq!(manifest.train_samples, 3);
    assert_eq!(manifest.val_samples, 1);
    assert_eq!(manifest.filter_counts.skipped_not_teacher, 1);
    assert_eq!(manifest.config.teacher, TeacherSelection::Mixed);
    assert_eq!(manifest.filter_counts.skipped_not_accepted, 1);
    assert_eq!(manifest.filter_counts.skipped_unknown_game, 1);
    assert_eq!(manifest.filter_counts.skipped_chosen_not_in_candidates, 1);
    assert_eq!(manifest.epochs_completed, 2);
    assert!(manifest.best_validation.overall.samples >= 1);
    let by_type = &manifest.best_validation.by_action_type;
    assert_eq!(
        by_type.play_to_dutch.samples
            + by_type.move_to_post.samples
            + by_type.deal_wood.samples
            + by_type.recycle_hand.samples,
        manifest.best_validation.overall.samples
    );
    assert!(manifest.best_validation.overall.random_baseline > 0.0);

    let metrics_text = fs::read_to_string(out.join("metrics.jsonl")).unwrap();
    assert_eq!(metrics_text.lines().count(), 2);
    for name in [
        POLICY_BEST_CHECKPOINT,
        POLICY_LAST_CHECKPOINT,
        "model.bpk",
        "model.mpk",
        "best_optimizer.bpk",
        "last_optimizer.bpk",
        "config.json",
    ] {
        let path = out.join(name);
        assert!(path.is_file(), "missing artifact {name}");
        assert!(
            fs::metadata(&path).unwrap().len() > 0,
            "empty artifact {name}"
        );
    }

    let artifact = PolicyArtifact::load(&out).unwrap();
    assert_eq!(artifact.checkpoint, POLICY_BEST_CHECKPOINT);
    PolicyArtifact::load_with_dataset(&out, &dataset).unwrap();
    let last = PolicyArtifact::load_checkpoint(&out, POLICY_LAST_CHECKPOINT).unwrap();
    assert_eq!(last.checkpoint, POLICY_LAST_CHECKPOINT);

    let view = make_view(11);
    let actions = candidates();
    let scores = artifact.score_candidates(&view, &actions).unwrap();
    assert_eq!(scores.len(), actions.len());
    assert!(scores.iter().all(|value| value.is_finite()));
    assert_eq!(scores, artifact.score_candidates(&view, &actions).unwrap());

    let choice = artifact.choose_action(&view, &actions).unwrap().unwrap();
    let best = scores
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.total_cmp(b))
        .map(|(index, _)| index)
        .unwrap();
    assert_eq!(choice, actions[best]);

    // Varying candidate counts produce one logit each.
    for n in 1..=actions.len() {
        let subset = &actions[..n];
        assert_eq!(artifact.score_candidates(&view, subset).unwrap().len(), n);
    }

    // Empty lists are rejected by the scoring API but give None for choice.
    assert!(matches!(
        artifact.score_candidates(&view, &[]),
        Err(PolicyArtifactError::EmptyCandidates)
    ));
    assert_eq!(artifact.choose_action(&view, &[]).unwrap(), None);
}

#[test]
fn frozen_encoder_trains_and_loads() {
    let tmp = tempfile::tempdir().unwrap();
    let dataset = tmp.path().join("dataset");
    let raw = tmp.path().join("raw");
    let base = tmp.path().join("base");
    let out = tmp.path().join("policy-frozen");
    write_dataset(&dataset);
    write_raw(&raw);
    train_base(&dataset, &base);

    let before = base_encoder_weights(&base);
    let mut cfg = config(&dataset, &raw, &base, &out);
    cfg.freeze_encoder = true;
    cfg.epochs = 1;
    train_policy(&cfg).unwrap();

    let after = policy_encoder_weights(&out);
    assert_eq!(
        after, before,
        "freezing must leave encoder weights untouched"
    );

    // Control run: without freezing the same data must change the encoder, so
    // the equality assertion above is proving something.
    let control_out = tmp.path().join("policy-trainable");
    let mut control = config(&dataset, &raw, &base, &control_out);
    control.freeze_encoder = false;
    control.epochs = 1;
    train_policy(&control).unwrap();
    assert_ne!(
        policy_encoder_weights(&control_out),
        before,
        "an unfrozen encoder must change during training"
    );

    let manifest: PolicyManifest =
        serde_json::from_str(&fs::read_to_string(out.join(POLICY_MANIFEST_FILE)).unwrap()).unwrap();
    assert!(manifest.base_encoder.frozen);
    assert!(manifest.config.freeze_encoder);
    assert_eq!(manifest.base_encoder.normalization, manifest.normalization);
    let artifact = PolicyArtifact::load(&out).unwrap();
    let view = make_view(3);
    assert_eq!(
        artifact
            .score_candidates(&view, &candidates())
            .unwrap()
            .len(),
        candidates().len()
    );
}

#[test]
fn mismatched_base_dataset_normalization_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let dataset = tmp.path().join("dataset");
    let raw = tmp.path().join("raw");
    let base = tmp.path().join("base");
    write_dataset(&dataset);
    write_raw(&raw);
    train_base(&dataset, &base);

    // Base artifact keeps the default normalization; poison only the dataset.
    let path = dataset.join(MANIFEST_FILENAME);
    let mut dataset_manifest: DatasetManifest =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    dataset_manifest.normalization.max_round = 7.5;
    fs::write(&path, serde_json::to_string(&dataset_manifest).unwrap()).unwrap();

    let err = train_policy(&config(&dataset, &raw, &base, &tmp.path().join("policy"))).unwrap_err();
    assert!(
        matches!(
            err,
            PolicyTrainError::BaseEncoderNormalizationMismatch { .. }
        ),
        "{err}"
    );
    assert!(
        err.to_string().contains("base encoder normalization"),
        "{err}"
    );
}

#[test]
fn artifact_rejects_base_normalization_mismatch() {
    let tmp = tempfile::tempdir().unwrap();
    let dataset = tmp.path().join("dataset");
    let raw = tmp.path().join("raw");
    let base = tmp.path().join("base");
    let out = tmp.path().join("policy");
    write_dataset(&dataset);
    write_raw(&raw);
    train_base(&dataset, &base);
    train_policy(&config(&dataset, &raw, &base, &out)).unwrap();
    PolicyArtifact::load(&out).unwrap();

    // A tampered base reference must be rejected at load time.
    let path = out.join(POLICY_MANIFEST_FILE);
    let original = fs::read(&path).unwrap();
    let mut value: serde_json::Value = serde_json::from_slice(&original).unwrap();
    value["base_encoder"]["normalization"]["max_round"] = serde_json::json!(99.0);
    fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
    let err = PolicyArtifact::load(&out).err().unwrap();
    assert!(
        matches!(
            err,
            PolicyArtifactError::BaseEncoderNormalizationMismatch { .. }
        ),
        "{err}"
    );
    fs::write(&path, &original).unwrap();

    // A dataset whose normalization differs from the base reference is also
    // rejected by `load_with_dataset`.
    let dataset_path = dataset.join(MANIFEST_FILENAME);
    let mut dataset_manifest: DatasetManifest =
        serde_json::from_str(&fs::read_to_string(&dataset_path).unwrap()).unwrap();
    dataset_manifest.normalization.max_round = 7.5;
    fs::write(
        &dataset_path,
        serde_json::to_string(&dataset_manifest).unwrap(),
    )
    .unwrap();
    let err = PolicyArtifact::load_with_dataset(&out, &dataset)
        .err()
        .unwrap();
    assert!(
        matches!(
            err,
            PolicyArtifactError::BaseEncoderNormalizationMismatch {
                context: "dataset",
                ..
            }
        ),
        "{err}"
    );
}

#[test]
fn incompatible_manifest_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let dataset = tmp.path().join("dataset");
    let raw = tmp.path().join("raw");
    let base = tmp.path().join("base");
    let out = tmp.path().join("policy");
    write_dataset(&dataset);
    write_raw(&raw);
    train_base(&dataset, &base);
    train_policy(&config(&dataset, &raw, &base, &out)).unwrap();

    let path: PathBuf = out.join(POLICY_MANIFEST_FILE);
    let original = fs::read(&path).unwrap();
    let mut value: serde_json::Value = serde_json::from_slice(&original).unwrap();
    value["candidate_schema_version"] = serde_json::json!("not-a-schema");
    fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
    let err = PolicyArtifact::load(&out).err().unwrap();
    assert!(err.to_string().contains("candidate schema"), "{err}");
    fs::write(&path, &original).unwrap();

    let mut value: serde_json::Value = serde_json::from_slice(&original).unwrap();
    value["model"]["candidate_dim"] = serde_json::json!(1);
    fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
    let err = PolicyArtifact::load(&out).err().unwrap();
    assert!(err.to_string().contains("candidate dimension"), "{err}");
}
