//! Snapshot ingestion aliases (ticket 03).
//!
//! Re-exports the validation module's ingestion and validation API so callers
//! can use either `features::snapshot` or `features::validation`.

pub use super::validation::*;
