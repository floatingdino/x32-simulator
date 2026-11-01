//! Lock-free engine statistics: written by the driver thread once per cycle, read from any
//! control thread via [`StatsHandle::snapshot`].
//!
//! Besides the running mean / peak, every cycle lands in a cumulative log-scale histogram
//! ([`CYCLE_HIST_BUCKETS`] buckets, 8 per octave of the cycle time in µs: about 9 % wide), so a
//! monitor can compute percentiles over any window by differencing two
//! [`StatsHandle::cycle_histogram`] reads (X061 soak). One plain load + store per cycle (single
//! writer), no allocation.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct Stats {
    cycles: AtomicU64,
    last_ns: AtomicU64,
    max_ns: AtomicU64,
    total_ns: AtomicU64,
    xruns: AtomicU64,
    period_ns: AtomicU64,
    /// Workers taking part in cycles (the adaptive worker count, X060).
    active_workers: AtomicU32,
    /// Cumulative cycle-time histogram (X061), see [`cycle_hist_bucket`].
    hist: CycleHist,
}

/// Buckets of the cycle-time histogram: 8 linear ones below 8 µs, then 8 per octave up to
/// about 2^26 µs (67 s).
pub const CYCLE_HIST_BUCKETS: usize = 8 + 23 * 8;

struct CycleHist([AtomicU64; CYCLE_HIST_BUCKETS]);

impl Default for CycleHist {
    fn default() -> Self {
        Self(std::array::from_fn(|_| AtomicU64::new(0)))
    }
}

/// Histogram bucket of a cycle of `ns` nanoseconds (time in units of 1.024 µs: `ns >> 10`).
#[inline]
pub fn cycle_hist_bucket(ns: u64) -> usize {
    let v = ns >> 10;
    if v < 8 {
        return v as usize;
    }
    let e = 63 - v.leading_zeros() as usize; // >= 3
    let m = ((v >> (e - 3)) & 7) as usize;
    (8 + (e - 3) * 8 + m).min(CYCLE_HIST_BUCKETS - 1)
}

/// Lower edge (ns) of histogram bucket `i` (the inverse of [`cycle_hist_bucket`]).
pub fn cycle_hist_lower_ns(i: usize) -> u64 {
    if i < 8 {
        return (i as u64) << 10;
    }
    let e = (i - 8) / 8 + 3;
    let m = ((i - 8) % 8) as u64;
    ((8 + m) << (e - 3)) << 10
}

impl Stats {
    /// Record one completed cycle. Called only by the driver thread (single writer).
    #[inline]
    pub(crate) fn record_cycle(&self, ns: u64) {
        self.cycles.fetch_add(1, Relaxed);
        self.last_ns.store(ns, Relaxed);
        self.total_ns.fetch_add(ns, Relaxed);
        if ns > self.max_ns.load(Relaxed) {
            self.max_ns.store(ns, Relaxed);
        }
        // single writer: a plain load + store (no locked read-modify-write)
        let b = &self.hist.0[cycle_hist_bucket(ns)];
        b.store(b.load(Relaxed) + 1, Relaxed);
    }

    #[inline]
    pub(crate) fn record_xrun(&self) {
        self.xruns.fetch_add(1, Relaxed);
    }

    pub(crate) fn set_period_ns(&self, ns: u64) {
        self.period_ns.store(ns, Relaxed);
    }

    pub(crate) fn set_active_workers(&self, n: usize) {
        self.active_workers.store(n as u32, Relaxed);
    }

    pub(crate) fn period_ns(&self) -> u64 {
        self.period_ns.load(Relaxed)
    }
}

/// Point-in-time copy of the engine statistics. Fields are read individually (not as one
/// atomic unit), which is fine for monitoring.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StatsSnapshot {
    /// Cycles processed since start/reset.
    pub cycles: u64,
    /// Duration of the most recent cycle (ns).
    pub last_cycle_ns: u64,
    /// Longest cycle since start/reset (ns).
    pub max_cycle_ns: u64,
    /// Mean cycle duration (ns).
    pub avg_cycle_ns: u64,
    /// Nominal cycle period, `block_size / sample_rate` (ns).
    pub period_ns: u64,
    /// Number of xruns (cycles over deadline in live mode, plus host-reported ones).
    pub xruns: u64,
}

impl StatsSnapshot {
    /// Load of the last cycle in percent of the period.
    pub fn load_pct(&self) -> f64 {
        pct(self.last_cycle_ns, self.period_ns)
    }

    /// Average load in percent of the period.
    pub fn avg_load_pct(&self) -> f64 {
        pct(self.avg_cycle_ns, self.period_ns)
    }

    /// Peak load in percent of the period.
    pub fn peak_load_pct(&self) -> f64 {
        pct(self.max_cycle_ns, self.period_ns)
    }
}

fn pct(ns: u64, period: u64) -> f64 {
    if period == 0 {
        0.0
    } else {
        ns as f64 * 100.0 / period as f64
    }
}

/// Cloneable, thread-safe handle for reading engine statistics.
#[derive(Clone)]
pub struct StatsHandle(pub(crate) Arc<Stats>);

impl StatsHandle {
    /// Read the current statistics.
    pub fn snapshot(&self) -> StatsSnapshot {
        let s = &self.0;
        let cycles = s.cycles.load(Relaxed);
        let total = s.total_ns.load(Relaxed);
        StatsSnapshot {
            cycles,
            last_cycle_ns: s.last_ns.load(Relaxed),
            max_cycle_ns: s.max_ns.load(Relaxed),
            avg_cycle_ns: total.checked_div(cycles).unwrap_or(0),
            period_ns: s.period_ns.load(Relaxed),
            xruns: s.xruns.load(Relaxed),
        }
    }

    /// Report an xrun detected outside the engine (e.g. by the host/driver).
    pub fn record_xrun(&self) {
        self.0.record_xrun();
    }

    /// Workers currently taking part in cycles (all of them unless the engine adapts the count,
    /// `Engine::set_adaptive_workers`).
    pub fn active_workers(&self) -> usize {
        self.0.active_workers.load(Relaxed) as usize
    }

    /// The cumulative cycle-time histogram since start: count per bucket ([`cycle_hist_bucket`],
    /// lower edges [`cycle_hist_lower_ns`]). Allocates; control threads only.
    pub fn cycle_histogram(&self) -> Vec<u64> {
        self.0.hist.0.iter().map(|b| b.load(Relaxed)).collect()
    }

    /// Reset the peak cycle time (racy with the writer by design; monitoring only).
    pub fn reset_peak(&self) {
        self.0.max_ns.store(0, Relaxed);
    }
}

impl std::fmt::Debug for StatsHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.snapshot().fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hist_buckets_are_monotonic_and_invert() {
        let mut last = 0;
        for i in 0..CYCLE_HIST_BUCKETS {
            let lo = cycle_hist_lower_ns(i);
            assert!(i == 0 || lo > last, "bucket {i}");
            assert_eq!(cycle_hist_bucket(lo), i, "lower edge of {i}");
            if i + 1 < CYCLE_HIST_BUCKETS {
                assert_eq!(cycle_hist_bucket(cycle_hist_lower_ns(i + 1) - 1), i);
            }
            last = lo;
        }
        // resolution: at most 1/8 of the value above 8 µs
        for ns in [10_000u64, 80_000, 1_333_000, 20_000_000] {
            let i = cycle_hist_bucket(ns);
            let w = cycle_hist_lower_ns(i + 1) - cycle_hist_lower_ns(i);
            assert!(w * 8 <= cycle_hist_lower_ns(i) + 1024, "{ns}");
        }
        assert_eq!(cycle_hist_bucket(u64::MAX), CYCLE_HIST_BUCKETS - 1);
    }

    #[test]
    fn cycles_land_in_the_histogram() {
        let h = StatsHandle(Arc::new(Stats::default()));
        for ns in [50_000u64, 50_500, 900_000] {
            h.0.record_cycle(ns);
        }
        let v = h.cycle_histogram();
        assert_eq!(v.len(), CYCLE_HIST_BUCKETS);
        assert_eq!(v.iter().sum::<u64>(), 3);
        assert_eq!(v[cycle_hist_bucket(50_000)], 2);
        assert_eq!(v[cycle_hist_bucket(900_000)], 1);
        assert_eq!(h.snapshot().cycles, 3);
    }
}
