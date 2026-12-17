//! Dataset storage, splitting, loading, and batching.

pub mod builder;
pub mod integrity;
pub mod loader;
pub mod policy;
pub mod raw_io;
pub mod split;
pub mod store;

pub use builder::{build_dataset, BuildDatasetConfig, BuildDatasetError, BuildDatasetReport};
pub use integrity::check_record as validate_record;
pub use integrity::{
    check_class_range, check_dataset, check_finite, check_record, check_split_disjoint,
    check_split_nonempty, check_vector_lengths, IntegrityError,
};
pub use integrity::{check_dataset as check_integrity, check_dataset as validate_dataset};
pub use loader::{
    load_shard, load_shards, load_split, Batch, BatchIter, Batcher, DatasetSplit, Epochs, Sample,
    Shards, Split,
};
pub use policy::{
    load_policy_dataset, PolicyDataError, PolicyDataset, PolicyFilterCounts, PolicySample,
    RawCandidate, RawTransition, TeacherSelection,
};
pub use raw_io::{
    encode_raw_records_v1, RawFormatError, RawRecordError, RawRecordReader, RAW_FORMAT_V0,
    RAW_FORMAT_V1,
};
pub use split::{split, split_game_ids, split_game_ids_str, split_games, GameSplit};
pub use store::{
    read_jsonl, write_jsonl, CompactRecord, DatasetManifest, DatasetRecord, DatasetSample,
    ShardRecord, SplitGameIds, SplitSampleCounts, TrainingSample, MANIFEST_FILENAME,
};
