//! Action pacing for bots.

use std::thread;
use std::time::Duration;

use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

/// Paces bot actions using an actions-per-minute rate and jitter.
pub struct Pacer {
    apm: u32,
    jitter_pct: u32,
    rng: StdRng,
}

impl Pacer {
    /// Creates a new pacer. A seed makes jitter reproducible.
    pub fn new(apm: u32, jitter_pct: u32, seed: Option<u64>) -> Self {
        let rng = match seed {
            Some(value) => StdRng::seed_from_u64(value),
            None => StdRng::from_entropy(),
        };
        Self {
            apm,
            jitter_pct,
            rng,
        }
    }

    /// Returns the sleep duration in milliseconds for the next action.
    pub fn gap_ms(&mut self) -> u64 {
        if self.apm == 0 {
            return 0;
        }
        let base = 60_000u64 / self.apm as u64;
        if self.jitter_pct == 0 {
            return base;
        }
        let jitter = i64::from(self.jitter_pct);
        let delta = self.rng.gen_range(-jitter..=jitter);
        let numerator = base as i64 * (100 + delta);
        let gap = numerator / 100;
        if gap < 0 {
            0
        } else {
            u64::try_from(gap).unwrap_or(0)
        }
    }

    /// Sleeps for the computed gap.
    pub fn pace(&mut self) {
        let gap = self.gap_ms();
        if gap > 0 {
            thread::sleep(Duration::from_millis(gap));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_apm_disables_sleep() {
        let mut pacer = Pacer::new(0, 50, Some(1));
        assert_eq!(pacer.gap_ms(), 0);
    }

    #[test]
    fn zero_jitter_returns_base() {
        let mut pacer = Pacer::new(30, 0, Some(1));
        assert_eq!(pacer.gap_ms(), 60_000 / 30);
    }

    #[test]
    fn high_apm_yields_zero_base() {
        let mut pacer = Pacer::new(100_000, 50, Some(1));
        assert_eq!(pacer.gap_ms(), 0);
    }

    #[test]
    fn gap_within_jitter_bounds_for_apm_30() {
        let base = 60_000u64 / 30;
        for seed in 0u64..50 {
            let mut pacer = Pacer::new(30, 50, Some(seed));
            let gap = pacer.gap_ms();
            assert!(gap <= base * 3 / 2, "gap {gap} exceeds +50%");
            assert!(gap >= base / 2, "gap {gap} below -50%");
        }
    }

    #[test]
    fn large_jitter_never_negative() {
        for seed in 0u64..200 {
            let mut pacer = Pacer::new(30, 150, Some(seed));
            let gap = pacer.gap_ms();
            assert!(gap < 60_000, "gap should be clamped/reasonable");
            // gap is u64 so non-negative by type; ensure no panic occurred.
        }
    }

    #[test]
    fn reproducible_with_seed() {
        let mut a = Pacer::new(30, 50, Some(7));
        let mut b = Pacer::new(30, 50, Some(7));
        assert_eq!(a.gap_ms(), b.gap_ms());
    }
}
