//! Public-API tests for the compact dataset loader/batcher (ticket 07).

use dutch_blitz_ml::dataset::loader::{
    binary_target_len, card_target_len, input_dim, load_shards, load_split, numeric_target_len,
    Batch, Batcher, Sample, Shards, Split, CARD_DIM,
};
use dutch_blitz_ml::dataset::split::GameSplit;
use dutch_blitz_ml::dataset::store::{DatasetManifest, MANIFEST_FILENAME};
use dutch_blitz_ml::{EncodedState, FeatureSchema, StateEncoder};
use dutch_blitz_protocol::{DutchPilesView, GamePhase, PlayerView, PublicGameView};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

/// Distinct game ids of `samples`, sorted (fixture manifest derivation).
fn game_ids_of(samples: &[Sample]) -> Vec<String> {
    let mut ids: Vec<String> = samples.iter().map(|s| s.game_id.clone()).collect();
    ids.sort();
    ids.dedup();
    ids
}

/// Write a valid dataset manifest into `dir` derived from the shards
/// actually written (ticket 21 round 1: counts are shard lengths, game ids
/// are the samples' game ids, provenance names each distinct source game).
fn write_manifest_for(dir: &Path, shards: &Shards) {
    let split = GameSplit {
        train: game_ids_of(&shards.train),
        val: game_ids_of(&shards.val),
        test: game_ids_of(&shards.test),
    };
    let mut games: Vec<String> = Vec::new();
    for sample in shards.train.iter().chain(&shards.val).chain(&shards.test) {
        if !games.contains(&sample.game_id) {
            games.push(sample.game_id.clone());
        }
    }
    let source_files: Vec<String> = games
        .iter()
        .map(|game| format!("data/raw/{game}.jsonl"))
        .collect();
    let manifest = DatasetManifest::new(
        "loader-it".to_owned(),
        42,
        source_files,
        &split,
        shards.train.len(),
        shards.val.len(),
        shards.test.len(),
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

fn encoded_sample(game_id: &str, state_version: u64) -> (Sample, EncodedState) {
    let view = PublicGameView {
        game_id: game_id.to_owned(),
        phase: GamePhase::InProgress,
        round: (state_version % 5) as u32,
        target_score: 75,
        post_refill: dutch_blitz_protocol::PostRefill::Manual,
        state_version,
        started_at: None,
        scores: vec![],
        dutch_piles: DutchPilesView::empty(),
        players: vec![PlayerView {
            player_id: "p0".to_owned(),
            name: "P0".to_owned(),
            seat: 0,
            deck_design: dutch_blitz_protocol::DeckDesign::Pump,
            post_piles: vec![vec![]; 3],
            blitz_count: state_version as usize,
            blitz_top: None,
            wood_count: 0,
            wood_top: None,
            hand_count: 1,
        }],
        blitzer: None,
        winners: vec![],
    };
    let encoded = StateEncoder::encode(&view);
    let sample = Sample {
        game_id: game_id.to_owned(),
        state_version,
        round: view.round,
        card_classes: encoded.card_classes.clone(),
        numeric: encoded.numeric.clone(),
        binary: encoded.binary.clone(),
    };
    (sample, encoded)
}

fn same_type<T>(_a: &T, _b: &T) {}

#[test]
fn sample_is_canonical_and_expands_without_game_logic() {
    let (sample, encoded) = encoded_sample("g", 1);
    // `loader::Sample`, `dataset::Sample`, and the ticket-06 aliases are one type.
    same_type(&sample, &dutch_blitz_ml::dataset::Sample::default());
    same_type(&sample, &dutch_blitz_ml::dataset::CompactRecord::default());
    same_type(&sample, &dutch_blitz_ml::Sample::default());
    assert_eq!(sample.to_dense(), encoded.to_dense());
    assert_eq!(sample.to_dense().len(), FeatureSchema::v1().input_dim);
    assert_eq!(
        input_dim(),
        CARD_DIM + numeric_target_len() + binary_target_len()
    );
}

#[test]
fn batcher_yields_all_samples_and_expands_correctly() {
    let samples: Vec<Sample> = (0..7)
        .map(|i| encoded_sample(&format!("g{i}"), i + 1).0)
        .collect();
    let batcher = Batcher::new(&samples, Split::Train, 3, 1234);
    let batches: Vec<Batch> = batcher.batches(0);
    assert_eq!(
        batches.iter().map(Batch::len).collect::<Vec<_>>(),
        [3, 3, 1]
    );

    let mut seen = Vec::new();
    for batch in batches {
        assert_eq!(batch.dense_inputs.len(), batch.batch_size * input_dim());
        assert_eq!(
            batch.card_targets.len(),
            batch.batch_size * card_target_len()
        );
        assert_eq!(
            batch.numeric_targets.len(),
            batch.batch_size * numeric_target_len()
        );
        assert_eq!(
            batch.binary_targets.len(),
            batch.batch_size * binary_target_len()
        );
        for row in 0..batch.batch_size {
            let idx = batch.indices[row];
            assert_eq!(batch.dense_row(row), samples[idx].to_dense());
            assert_eq!(batch.dense_row(row), batch.samples[row].to_dense());
            assert_eq!(
                batch.card_row(row),
                &batch.card_indices()[row * card_target_len()..(row + 1) * card_target_len()]
            );
            seen.push(idx);
        }
    }
    seen.sort_unstable();
    assert_eq!(seen, (0..samples.len()).collect::<Vec<_>>());
}

#[test]
fn epoch_order_is_reproducible_and_reshuffles() {
    let samples: Vec<Sample> = (0..10)
        .map(|i| encoded_sample(&format!("g{i}"), i + 1).0)
        .collect();
    let a = Batcher::new(&samples, Split::TRAIN, 4, 42);
    let b = Batcher::new(&samples, Split::Train, 4, 42);
    assert_eq!(a.batches(1), b.batches(1));
    assert_ne!(a.epoch_order(0), a.epoch_order(1));

    let mut via_epochs = a
        .epochs()
        .take(2)
        .map(|epoch| epoch.flat_map(|batch| batch.indices).collect::<Vec<_>>());
    assert_eq!(via_epochs.next().unwrap(), a.epoch_order(0));
    assert_eq!(via_epochs.next().unwrap(), a.epoch_order(1));

    a.reset();
    assert_eq!(
        a.next_epoch().flat_map(|b| b.indices).collect::<Vec<_>>(),
        a.epoch_order(0)
    );
}

#[test]
fn loads_train_val_and_test_shards_from_disk() {
    let tmp = TempDir::new().unwrap();
    let mut shards = Shards::default();
    for (i, split) in Split::ALL.into_iter().enumerate() {
        let split_samples: Vec<Sample> = (0..(i + 2))
            .map(|j| encoded_sample(&format!("{split}-{j}"), j as u64 + 1).0)
            .collect();
        match split {
            Split::Train => shards.train = split_samples,
            Split::Val => shards.val = split_samples,
            Split::Test => shards.test = split_samples,
        }
    }
    for split in Split::ALL {
        let dir = tmp.path().join(split.as_str());
        fs::create_dir_all(&dir).unwrap();
        for other in Split::ALL {
            let samples = shards.get(other);
            dutch_blitz_ml::dataset::write_jsonl(&dir.join(other.file_name()), samples).unwrap();
        }
        write_manifest_for(&dir, &shards);
        let batcher = Batcher::from_dir(&dir, split, 2, 7).unwrap();
        let expected = shards.get(split).len();
        assert_eq!(batcher.len(), expected);
        let count: usize = batcher.epoch(0).map(|b| b.len()).sum();
        assert_eq!(count, expected);
    }
}

/// Ticket 21: loading a directory without (or with an invalid) `manifest.json`
/// must fail with an explicit manifest error from every public entry point,
/// even when the shard files themselves are valid.
#[test]
fn missing_or_invalid_manifest_fails_at_every_public_entry_point() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("dataset");
    fs::create_dir_all(&dir).unwrap();
    for split in Split::ALL {
        let sample = encoded_sample("g", 1).0;
        dutch_blitz_ml::dataset::write_jsonl(&dir.join(split.file_name()), &[sample]).unwrap();
    }

    // Missing manifest.
    let shards_err = load_shards(&dir).unwrap_err();
    let split_err = load_split(&dir, Split::Train).unwrap_err();
    let batcher_err = Batcher::from_dir(&dir, Split::Train, 2, 7).unwrap_err();
    let load_err = Batcher::load(&dir, Split::Train, 2, 7).unwrap_err();
    for err in [&shards_err, &split_err, &batcher_err, &load_err] {
        assert!(err.to_string().contains("manifest.json"), "{err}");
        assert!(err.to_string().contains("missing"), "{err}");
        assert!(
            err.to_string().contains(&dir.display().to_string()),
            "{err}"
        );
    }

    // Invalid-JSON manifest.
    fs::write(dir.join(MANIFEST_FILENAME), "{ not json").unwrap();
    let manifest_path = dir.join(MANIFEST_FILENAME);
    let shards_err = load_shards(&dir).unwrap_err();
    let split_err = load_split(&dir, Split::Train).unwrap_err();
    let batcher_err = Batcher::from_dir(&dir, Split::Train, 2, 7).unwrap_err();
    let load_err = Batcher::load(&dir, Split::Train, 2, 7).unwrap_err();
    for err in [&shards_err, &split_err, &batcher_err, &load_err] {
        assert!(err.to_string().contains("manifest.json"), "{err}");
        assert!(err.to_string().contains("invalid"), "{err}");
        assert!(
            err.to_string().contains(&dir.display().to_string()),
            "{err}"
        );
        assert!(
            err.to_string()
                .contains(&manifest_path.display().to_string()),
            "{err}"
        );
    }
}
