//! Soak test logic (X061, `docs/soak.md`): the per-interval sample row and its CSV form, cycle-time
//! percentiles from the daemon's cumulative histogram (`x32-sim` control command `cycles`), the
//! pass / fail evaluation and the Markdown summary. The orchestration (simulated HAL driver,
//! X32-Edit clients, control-socket events, process sampling) is the `x32-soak` binary
//! (`src/bin/x32-soak.rs`); this module is the part that is unit-tested on every platform.
//!
//! Idea follows wing-simulator `apps/wing-sim/examples/soak.rs` @ 957b406 (T071); the X32 version
//! drives the shipped release daemon as a separate process instead of an in-process service.

use serde_json::Value;
use x32_engine::{cycle_hist_bucket, cycle_hist_lower_ns, CYCLE_HIST_BUCKETS};

/// A dense cycle-time histogram (counts per [`cycle_hist_bucket`]).
pub type Hist = Vec<u64>;

/// Parse the `hist` array of a `cycles` reply (`[[lower_ns, count], ..]`) into a dense histogram.
pub fn hist_from_json(v: &Value) -> Hist {
    let mut h = vec![0u64; CYCLE_HIST_BUCKETS];
    if let Some(a) = v.get("hist").and_then(Value::as_array) {
        for e in a {
            if let (Some(lo), Some(n)) = (
                e.get(0).and_then(Value::as_u64),
                e.get(1).and_then(Value::as_u64),
            ) {
                h[cycle_hist_bucket(lo)] += n;
            }
        }
    }
    h
}

/// `b - a` per bucket (a later read minus an earlier one; saturating: a new audio session
/// restarts the counters).
pub fn hist_delta(a: &[u64], b: &[u64]) -> Hist {
    b.iter()
        .enumerate()
        .map(|(i, &n)| n.saturating_sub(a.get(i).copied().unwrap_or(0)))
        .collect()
}

/// Upper edge (µs) of the bucket holding quantile `q` (0..=1) of `h`: a conservative percentile
/// (at most one bucket, ~12 %, above the true value). 0 for an empty histogram.
pub fn hist_quantile_us(h: &[u64], q: f64) -> f64 {
    let total: u64 = h.iter().sum();
    if total == 0 {
        return 0.0;
    }
    let rank = ((q * total as f64).ceil() as u64).clamp(1, total);
    let mut acc = 0;
    for (i, &n) in h.iter().enumerate() {
        acc += n;
        if acc >= rank {
            return cycle_hist_lower_ns(i + 1) as f64 / 1e3;
        }
    }
    0.0
}

/// Upper edge (µs) of the highest non-empty bucket.
pub fn hist_max_us(h: &[u64]) -> f64 {
    h.iter()
        .rposition(|&n| n > 0)
        .map_or(0.0, |i| cycle_hist_lower_ns(i + 1) as f64 / 1e3)
}

/// Cycles at or above `ns` (bucket lower edges; the bucket holding `ns` counts).
pub fn hist_count_from(h: &[u64], ns: u64) -> u64 {
    h[cycle_hist_bucket(ns)..].iter().sum()
}

/// Quantile `q` of `v` (nearest rank; sorts `v`). 0 when empty.
pub fn quantile(v: &mut [f64], q: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    let k = ((q * v.len() as f64).ceil() as usize).clamp(1, v.len()) - 1;
    v[k]
}

/// Least-squares slope of `(x, y)` points (0 for fewer than 2 distinct x).
pub fn slope(p: &[(f64, f64)]) -> f64 {
    let n = p.len() as f64;
    if p.len() < 2 {
        return 0.0;
    }
    let mx = p.iter().map(|q| q.0).sum::<f64>() / n;
    let my = p.iter().map(|q| q.1).sum::<f64>() / n;
    let sxx: f64 = p.iter().map(|q| (q.0 - mx) * (q.0 - mx)).sum();
    let sxy: f64 = p.iter().map(|q| (q.0 - mx) * (q.1 - my)).sum();
    if sxx == 0.0 {
        0.0
    } else {
        sxy / sxx
    }
}

/// One sample (every `--interval-secs`). Counters named `*_total` are cumulative since the
/// harness started; the others cover the interval since the previous row.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    /// Seconds since the harness started.
    pub t_s: f64,
    /// Still in the warm-up (excluded from the verdict).
    pub warmup: bool,
    /// Scene currently loaded (`a` / `b`).
    pub scene: String,
    /// Daemon resident set (MB).
    pub rss_mb: f64,
    /// Daemon physical footprint (MB, what Activity Monitor shows as "Memory").
    pub footprint_mb: f64,
    pub fds: u32,
    pub threads: u32,
    /// Daemon CPU over the interval (% of one core).
    pub cpu_pct: f64,
    /// Engine cycles in the interval.
    pub cycles: u64,
    pub cycle_p50_us: f64,
    pub cycle_p99_us: f64,
    pub cycle_max_us: f64,
    /// Cycles longer than the engine period in the interval.
    pub cycles_over: u64,
    /// Engine workers taking part (adaptive).
    pub workers: u32,
    /// Driver underruns (blocks the HAL read before the daemon delivered them), cumulative.
    pub underruns_total: u64,
    /// Daemon input overruns (fell more than half a ring behind), cumulative.
    pub overruns_total: u64,
    /// Xruns not explained by the harness's own HAL thread being late, cumulative.
    pub xr_engine_total: u64,
    /// Xruns right after a late HAL wake-up (the harness, not the daemon), cumulative.
    pub xr_harness_total: u64,
    /// HAL cycles whose input was not the daemon's output alone (the driver in loopback or
    /// crossfading: daemon heartbeat lost, a late block, a reconnect before the driver's
    /// recovery; X069), cumulative.
    pub loopback_total: u64,
    /// Latest HAL wake-up in the interval (µs after its deadline).
    pub hal_late_max_us: f64,
    /// HAL cycles that had no program audio ready (feeder behind), cumulative.
    pub feed_starved_total: u64,
    /// Smallest margin in the interval (frames) by which the daemon's output was ahead of the
    /// block the HAL read, beyond one IO buffer (X067: comparable across buffer sizes; the
    /// driver's input delay while the daemon keeps up): stable over the run = no drift, no
    /// growing latency (0: not attached).
    pub lead_frames: i64,
    /// OSC sets sent by client A / B in the interval.
    pub osc_sets_a: u64,
    pub osc_sets_b: u64,
    /// Change notifications client B received (`/xremote` fan-out) in the interval.
    pub fanout_rx: u64,
    /// OSC query round trip (ms) over the interval's probes.
    pub osc_lat_p50_ms: f64,
    pub osc_lat_max_ms: f64,
    /// Probes without a reply within 1 s, cumulative.
    pub osc_lost_total: u64,
    /// `/meters/0` packets received in the interval.
    pub meter_pkts: u64,
    /// Longest gap between `/meters/0` packets in the interval (ms).
    pub meter_gap_max_ms: f64,
    /// Share of meter packets whose content changed from the previous one (%).
    pub meter_changed_pct: f64,
    /// Events, cumulative.
    pub scene_loads_total: u64,
    pub ab_toggles_total: u64,
    pub fx_switches_total: u64,
    pub rec_starts_total: u64,
    pub loud_polls_total: u64,
    /// Recording on at sample time.
    pub rec_on: bool,
    /// Integrated loudness (LUFS) of the loudness meter, if measurable.
    pub lufs_i: Option<f64>,
    /// Loudness analyser laps (fell behind), daemon total.
    pub loud_lapped: u64,
    /// Recorder frames dropped (writer behind), daemon total.
    pub rec_dropped: u64,
    /// Control commands answered `err` or not at all, cumulative.
    pub ctl_errors_total: u64,
    /// Driver IO buffer at sample time (frames) and IO restarts so far (X067).
    pub hal_buffer: u32,
    pub io_restarts_total: u64,
    /// An IO restart ended less than [`SETTLE_S`] before the sample (the bridges re-prime).
    pub settling: bool,
    /// Host bridges reported by the daemon and how many of them are `Running` (X067).
    pub br_count: u32,
    pub br_running: u32,
    /// Bridge underruns / resyncs / clock skews, summed over the bridges (daemon totals).
    pub br_underruns_total: u64,
    pub br_resyncs_total: u64,
    pub br_skews_total: u64,
    /// Mean drift estimate of the bridges (ppm) and the largest correction (|ppm|).
    pub br_drift_ppm: f64,
    pub br_corr_ppm: f64,
    /// Largest bridge latency engine -> device output (ms; 0: none running).
    pub br_latency_ms: f64,
}

/// Seconds from the start of an IO restart (the harness's StopIO pause included) in which a
/// bridge may still be priming.
pub const SETTLE_S: f64 = 3.0;

impl Row {
    /// Fill the bridge columns from the daemon's `status` (`audio.bridges`).
    pub fn set_bridges(&mut self, status: &Value) {
        let Some(bs) = status.pointer("/audio/bridges").and_then(Value::as_array) else {
            return;
        };
        let f = |b: &Value, k: &str| b.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        let u = |b: &Value, k: &str| b.get(k).and_then(Value::as_u64).unwrap_or(0);
        self.br_count = bs.len() as u32;
        self.br_running = bs
            .iter()
            .filter(|b| b.get("state").and_then(Value::as_str) == Some("Running"))
            .count() as u32;
        self.br_underruns_total = bs.iter().map(|b| u(b, "underruns")).sum();
        self.br_resyncs_total = bs.iter().map(|b| u(b, "resyncs")).sum();
        self.br_skews_total = bs.iter().map(|b| u(b, "clock_skews")).sum();
        if !bs.is_empty() {
            self.br_drift_ppm = bs.iter().map(|b| f(b, "drift_ppm")).sum::<f64>() / bs.len() as f64;
        }
        self.br_corr_ppm = bs
            .iter()
            .map(|b| f(b, "correction_ppm").abs())
            .fold(0.0, f64::max);
        self.br_latency_ms = bs.iter().map(|b| f(b, "latency_ms")).fold(0.0, f64::max);
    }
}

/// CSV header of [`Row::csv`].
pub const CSV_HEADER: &str = "t_s,warmup,scene,rss_mb,footprint_mb,fds,threads,cpu_pct,cycles,\
cycle_p50_us,cycle_p99_us,cycle_max_us,cycles_over,workers,underruns_total,overruns_total,\
xr_engine_total,xr_harness_total,loopback_total,hal_late_max_us,feed_starved_total,lead_frames,\
osc_sets_a,osc_sets_b,fanout_rx,osc_lat_p50_ms,osc_lat_max_ms,osc_lost_total,meter_pkts,\
meter_gap_max_ms,meter_changed_pct,scene_loads_total,ab_toggles_total,fx_switches_total,\
rec_starts_total,loud_polls_total,rec_on,lufs_i,loud_lapped,rec_dropped,ctl_errors_total,\
hal_buffer,io_restarts_total,settling,br_count,br_running,br_underruns_total,br_resyncs_total,\
br_skews_total,br_drift_ppm,br_corr_ppm,br_latency_ms";

impl Row {
    /// One CSV line (no newline), columns as [`CSV_HEADER`].
    pub fn csv(&self) -> String {
        format!(
            "{:.1},{},{},{:.2},{:.2},{},{},{:.1},{},{:.1},{:.1},{:.1},{},{},{},{},{},{},{},{:.0},{},{},\
             {},{},{},{:.2},{:.2},{},{},{:.0},{:.0},{},{},{},{},{},{},{},{},{},{},\
             {},{},{},{},{},{},{},{},{:.2},{:.2},{:.2}",
            self.t_s,
            u8::from(self.warmup),
            self.scene,
            self.rss_mb,
            self.footprint_mb,
            self.fds,
            self.threads,
            self.cpu_pct,
            self.cycles,
            self.cycle_p50_us,
            self.cycle_p99_us,
            self.cycle_max_us,
            self.cycles_over,
            self.workers,
            self.underruns_total,
            self.overruns_total,
            self.xr_engine_total,
            self.xr_harness_total,
            self.loopback_total,
            self.hal_late_max_us,
            self.feed_starved_total,
            self.lead_frames,
            self.osc_sets_a,
            self.osc_sets_b,
            self.fanout_rx,
            self.osc_lat_p50_ms,
            self.osc_lat_max_ms,
            self.osc_lost_total,
            self.meter_pkts,
            self.meter_gap_max_ms,
            self.meter_changed_pct,
            self.scene_loads_total,
            self.ab_toggles_total,
            self.fx_switches_total,
            self.rec_starts_total,
            self.loud_polls_total,
            u8::from(self.rec_on),
            self.lufs_i.map_or(String::new(), |v| format!("{v:.1}")),
            self.loud_lapped,
            self.rec_dropped,
            self.ctl_errors_total,
            self.hal_buffer,
            self.io_restarts_total,
            u8::from(self.settling),
            self.br_count,
            self.br_running,
            self.br_underruns_total,
            self.br_resyncs_total,
            self.br_skews_total,
            self.br_drift_ppm,
            self.br_corr_ppm,
            self.br_latency_ms,
        )
    }
}

/// Pass / fail limits.
#[derive(Debug, Clone, PartialEq)]
pub struct Limits {
    /// Most xruns attributable to the engine after the warm-up.
    pub max_engine_xruns: u64,
    /// Most RSS growth (%) over the measured run. Runs under [`Limits::trend_min_s`]: median
    /// of the last vs the first [`Limits::window_s`] after the warm-up. Longer runs (X067):
    /// the least-squares RSS trend over the second half of the run, which may grow at most at
    /// the rate this limit allows for the whole run (half of it over half the run), so the
    /// daemon's start-up settling (allocator, page-touched buffers: +4.5 % in the first 1.5 h
    /// of the X061 8 h run, flat afterwards) cannot fail it but a steady leak does.
    pub max_rss_growth_pct: f64,
    /// Measured span (s) from which the memory check judges the tail trend.
    pub trend_min_s: f64,
    /// Window for the memory / fd / thread baselines (s).
    pub window_s: f64,
    /// Most growth of the fd and thread floors (minimum over the window) from the first to the
    /// last window.
    pub max_fd_growth: i64,
    pub max_thread_growth: i64,
    /// Cycle p99 over the whole run, % of the engine period.
    pub max_cycle_p99_pct: f64,
    /// Longest meter gap (ms).
    pub max_meter_gap_ms: f64,
    /// OSC round trip p99 (ms) over all probes.
    pub max_osc_p99_ms: f64,
    /// Most lost OSC probes (% of probes).
    pub max_osc_lost_pct: f64,
    /// Most change of the daemon's output margin (frames, either way) between the first and
    /// the last window: drift / growing latency (the harness sets one IO buffer).
    pub max_lead_change_frames: i64,
    /// Host bridges the daemon must report (0: no bridge, not evaluated; X067).
    pub bridges: u32,
    /// The drift estimate the bridges must find (ppm; a device faster by P ppm: about -P).
    pub bridge_ppm: f64,
    /// Most deviation of the drift estimate from `bridge_ppm` (median of the last window).
    pub max_bridge_drift_err_ppm: f64,
    /// Most spread of the bridge latency over the measured run (ms, settled samples).
    pub max_bridge_latency_spread_ms: f64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_engine_xruns: 0,
            max_rss_growth_pct: 5.0,
            trend_min_s: 3600.0,
            window_s: 300.0,
            max_fd_growth: 0,
            max_thread_growth: 0,
            max_cycle_p99_pct: 50.0,
            max_meter_gap_ms: 1000.0,
            max_osc_p99_ms: 50.0,
            max_osc_lost_pct: 0.1,
            max_lead_change_frames: 512,
            bridges: 0,
            bridge_ppm: 0.0,
            max_bridge_drift_err_ppm: 20.0,
            max_bridge_latency_spread_ms: 5.0,
        }
    }
}

/// Run-wide totals the rows do not carry.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Totals {
    /// Measured cycle histogram (after the warm-up).
    pub hist: Hist,
    /// Engine period (ns).
    pub period_ns: u64,
    /// All OSC round trips after the warm-up (ms).
    pub osc_lat_ms: Vec<f64>,
    /// OSC probes sent after the warm-up.
    pub osc_probes: u64,
    /// The daemon exited by itself (crash) before the end.
    pub daemon_died: bool,
    /// Exit status / how the daemon ended.
    pub daemon_exit: String,
    /// The run was cut short (Ctrl-C).
    pub interrupted: bool,
    /// Free-form description lines (configuration).
    pub config: Vec<String>,
}

/// One verdict line.
#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    pub name: &'static str,
    /// `None`: informational (not evaluated).
    pub pass: Option<bool>,
    pub detail: String,
}

/// The evaluated run.
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub checks: Vec<Check>,
    pub pass: bool,
}

fn median(mut v: Vec<f64>) -> f64 {
    quantile(&mut v, 0.5)
}

/// RSS trend over the second half of a long run (see [`Limits::max_rss_growth_pct`]).
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryTrend {
    /// Hours the trend covers (the second half of the measured run).
    pub span_h: f64,
    /// Least-squares slope (MB/h).
    pub slope_mb_h: f64,
    /// Growth over `span_h` at that slope (% of the tail's median RSS).
    pub growth_pct: f64,
    /// Allowed growth over `span_h` (the run's limit, pro rata).
    pub limit_pct: f64,
}

/// The tail trend of a run measured for at least [`Limits::trend_min_s`]; `None` for shorter
/// runs (judged on the first / last window instead).
pub fn memory_trend(run: &[&Row], lim: &Limits) -> Option<MemoryTrend> {
    let (t0, t1) = (run.first()?.t_s, run.last()?.t_s);
    let span = t1 - t0;
    if span < lim.trend_min_s || span <= 0.0 {
        return None;
    }
    let mid = t1 - span / 2.0;
    let tail: Vec<(f64, f64)> = run
        .iter()
        .filter(|r| r.t_s >= mid)
        .map(|r| (r.t_s / 3600.0, r.rss_mb))
        .collect();
    let level = median(tail.iter().map(|p| p.1).collect());
    let span_h = (t1 - mid) / 3600.0;
    let slope_mb_h = slope(&tail);
    Some(MemoryTrend {
        span_h,
        slope_mb_h,
        growth_pct: if level > 0.0 {
            slope_mb_h * span_h / level * 100.0
        } else {
            0.0
        },
        limit_pct: lim.max_rss_growth_pct * (t1 - mid) / span,
    })
}

/// Evaluate `rows` (all of them, warm-up flagged) against `lim`.
pub fn evaluate(rows: &[Row], tot: &Totals, lim: &Limits) -> Summary {
    let run: Vec<&Row> = rows.iter().filter(|r| !r.warmup).collect();
    let mut checks = Vec::new();
    let first = run.first().copied();
    let last = run.last().copied();
    let base = rows
        .iter()
        .rev()
        .find(|r| r.warmup)
        .or(first)
        .cloned()
        .unwrap_or_default();
    let span_s = match (first, last) {
        (Some(a), Some(b)) => b.t_s - a.t_s,
        _ => 0.0,
    };
    checks.push(Check {
        name: "duration",
        pass: Some(!tot.interrupted && !run.is_empty()),
        detail: format!(
            "{:.1} min measured after the warm-up ({} samples){}",
            span_s / 60.0,
            run.len(),
            if tot.interrupted { ", interrupted" } else { "" }
        ),
    });
    checks.push(Check {
        name: "daemon",
        pass: Some(!tot.daemon_died),
        detail: tot.daemon_exit.clone(),
    });

    // xruns
    let d = |f: fn(&Row) -> u64| last.map_or(0, f).saturating_sub(f(&base));
    let (eng, harn) = (d(|r| r.xr_engine_total), d(|r| r.xr_harness_total));
    let (und, ovr, lb) = (
        d(|r| r.underruns_total),
        d(|r| r.overruns_total),
        d(|r| r.loopback_total),
    );
    checks.push(Check {
        name: "xruns (engine)",
        pass: Some(eng + lb <= lim.max_engine_xruns),
        detail: format!(
            "{eng} attributable to the engine, {harn} after a late harness HAL wake-up \
             ({und} driver underruns, {ovr} daemon overruns); {lb} HAL cycles in driver \
             loopback / crossfade (daemon heartbeat lost, late or reconnecting); limit {}",
            lim.max_engine_xruns
        ),
    });

    // cycle times
    let period_us = tot.period_ns as f64 / 1e3;
    let cycles: u64 = tot.hist.iter().sum();
    let p99 = hist_quantile_us(&tot.hist, 0.99);
    let pct = |us: f64| {
        if period_us > 0.0 {
            us / period_us * 100.0
        } else {
            0.0
        }
    };
    let over = hist_count_from(&tot.hist, tot.period_ns.max(1));
    let worst_p99 = run.iter().map(|r| r.cycle_p99_us).fold(0.0, f64::max);
    checks.push(Check {
        name: "cycle time",
        pass: Some(cycles > 0 && pct(p99) <= lim.max_cycle_p99_pct),
        detail: format!(
            "{cycles} cycles of {period_us:.0} µs: p50 {:.0} / p99 {p99:.0} ({:.1} %) / p99.9 {:.0} / \
             max {:.0} µs ({:.1} %); worst 10 s p99 {worst_p99:.0} µs; {over} cycles at or over \
             the period (bucket resolution ~12 %); p99 limit {} %",
            hist_quantile_us(&tot.hist, 0.5),
            pct(p99),
            hist_quantile_us(&tot.hist, 0.999),
            hist_max_us(&tot.hist),
            pct(hist_max_us(&tot.hist)),
            lim.max_cycle_p99_pct
        ),
    });

    // memory / fds / threads: windows at both ends of the measured span
    let t0 = first.map_or(0.0, |r| r.t_s);
    let t1 = last.map_or(0.0, |r| r.t_s);
    let w = lim.window_s.min(span_s / 3.0);
    let head: Vec<&&Row> = run.iter().filter(|r| r.t_s <= t0 + w).collect();
    let tail: Vec<&&Row> = run.iter().filter(|r| r.t_s >= t1 - w).collect();
    let enough = !head.is_empty() && !tail.is_empty() && span_s >= 600.0;
    let rss0 = median(head.iter().map(|r| r.rss_mb).collect());
    let rss1 = median(tail.iter().map(|r| r.rss_mb).collect());
    let growth = if rss0 > 0.0 {
        (rss1 - rss0) / rss0 * 100.0
    } else {
        0.0
    };
    let pts: Vec<(f64, f64)> = run.iter().map(|r| (r.t_s / 3600.0, r.rss_mb)).collect();
    let fp0 = median(head.iter().map(|r| r.footprint_mb).collect());
    let fp1 = median(tail.iter().map(|r| r.footprint_mb).collect());
    let rss_max = run.iter().map(|r| r.rss_mb).fold(0.0, f64::max);
    let ends = format!(
        "RSS {rss0:.1} MB (median of the first {:.0} min) -> {rss1:.1} MB (last {:.0} min): \
         {growth:+.2} %",
        w / 60.0,
        w / 60.0
    );
    let trend = memory_trend(&run, lim);
    let (pass, verdict) = match &trend {
        // long run: judged on the tail trend, the ends comparison is informational
        Some(t) => (
            enough.then_some(t.growth_pct < t.limit_pct),
            format!(
                "trend over the last {:.1} h {:+.3} MB/h = {:+.2} % (limit < {:.2} %, i.e. {} % \
                 over the run); {ends} (settling included, not judged)",
                t.span_h, t.slope_mb_h, t.growth_pct, t.limit_pct, lim.max_rss_growth_pct
            ),
        ),
        None => (
            enough.then_some(growth < lim.max_rss_growth_pct),
            format!(
                "{ends} (limit < {} %), trend {:+.2} MB/h",
                lim.max_rss_growth_pct,
                slope(&pts)
            ),
        ),
    };
    checks.push(Check {
        name: "memory",
        pass,
        detail: format!(
            "{verdict}; max {rss_max:.1} MB; footprint {fp0:.1} -> {fp1:.1} MB{}",
            if enough {
                ""
            } else {
                " (not evaluated: under 10 min measured)"
            }
        ),
    });
    let floor = |v: &[&&Row], f: fn(&Row) -> u32| v.iter().map(|r| f(r)).min().unwrap_or(0) as i64;
    let peak = |f: fn(&Row) -> u32| run.iter().map(|r| f(r)).max().unwrap_or(0);
    let (fd0, fd1) = (floor(&head, |r| r.fds), floor(&tail, |r| r.fds));
    let (th0, th1) = (floor(&head, |r| r.threads), floor(&tail, |r| r.threads));
    checks.push(Check {
        name: "file descriptors",
        pass: enough.then_some(fd1 - fd0 <= lim.max_fd_growth),
        detail: format!(
            "floor {fd0} -> {fd1} (minimum over the first / last window), max {}",
            peak(|r| r.fds)
        ),
    });
    checks.push(Check {
        name: "threads",
        pass: enough.then_some(th1 - th0 <= lim.max_thread_growth),
        detail: format!("floor {th0} -> {th1}, max {}", peak(|r| r.threads)),
    });

    // latency (the daemon's output lead over the HAL read position)
    let lead0 = median(head.iter().map(|r| r.lead_frames as f64).collect());
    let lead1 = median(tail.iter().map(|r| r.lead_frames as f64).collect());
    let lead_max = run.iter().map(|r| r.lead_frames).max().unwrap_or(0);
    let lead_min = run.iter().map(|r| r.lead_frames).min().unwrap_or(0);
    checks.push(Check {
        name: "latency / drift",
        pass: enough.then_some(((lead1 - lead0) as i64).abs() <= lim.max_lead_change_frames),
        detail: format!(
            "daemon output margin over the HAL read {lead0:.0} -> {lead1:.0} frames (median of \
             the 10 s minima, first / last window), range {lead_min}..{lead_max} (limit ±{})",
            lim.max_lead_change_frames
        ),
    });

    // host bridges (X067): Running whenever settled, no underruns / clock skews, the drift
    // estimate finds the device clock, latency bounded
    if lim.bridges > 0 {
        let settled: Vec<&&Row> = run.iter().filter(|r| !r.settling).collect();
        let down = settled
            .iter()
            .filter(|r| r.br_count != lim.bridges || r.br_running != lim.bridges)
            .count();
        let (bu, bs, bk) = (
            d(|r| r.br_underruns_total),
            d(|r| r.br_resyncs_total),
            d(|r| r.br_skews_total),
        );
        let drift = median(tail.iter().map(|r| r.br_drift_ppm).collect());
        let corr_max = settled.iter().map(|r| r.br_corr_ppm).fold(0.0, f64::max);
        let lats: Vec<f64> = settled.iter().map(|r| r.br_latency_ms).collect();
        let lat_min = lats.iter().copied().fold(f64::INFINITY, f64::min);
        let lat_max = lats.iter().copied().fold(0.0, f64::max);
        let spread = if lats.is_empty() {
            0.0
        } else {
            lat_max - lat_min
        };
        let drift_ok = (drift - lim.bridge_ppm).abs() <= lim.max_bridge_drift_err_ppm;
        let restarts = d(|r| r.io_restarts_total);
        checks.push(Check {
            name: "host bridge",
            pass: Some(
                !settled.is_empty()
                    && down == 0
                    && bu == 0
                    && bk == 0
                    && drift_ok
                    && spread <= lim.max_bridge_latency_spread_ms,
            ),
            detail: format!(
                "{} bridges on simulated devices: {down} of {} settled samples not all Running; {bu} \
                 underruns, {bk} clock skews, {bs} resyncs; drift estimate {drift:+.1} ppm \
                 (expected {:+.1} ±{}), largest correction {corr_max:.1} ppm; \
                 latency {lat_min:.1}..{lat_max:.1} ms (spread limit {} ms); {restarts} driver IO \
                 restarts",
                lim.bridges,
                settled.len(),
                lim.bridge_ppm,
                lim.max_bridge_drift_err_ppm,
                lim.max_bridge_latency_spread_ms,
            ),
        });
    }

    // OSC and meters
    let mut lat = tot.osc_lat_ms.clone();
    let lost = d(|r| r.osc_lost_total);
    let lost_pct = if tot.osc_probes > 0 {
        lost as f64 / tot.osc_probes as f64 * 100.0
    } else {
        0.0
    };
    let p99_ms = quantile(&mut lat, 0.99);
    checks.push(Check {
        name: "OSC latency",
        pass: Some(
            tot.osc_probes > 0 && p99_ms <= lim.max_osc_p99_ms && lost_pct <= lim.max_osc_lost_pct,
        ),
        detail: format!(
            "{} probes: p50 {:.2} / p99 {p99_ms:.2} / max {:.2} ms, {lost} lost ({lost_pct:.2} %); \
             limits p99 {} ms, lost {} %",
            tot.osc_probes,
            quantile(&mut lat, 0.5),
            lat.last().copied().unwrap_or(0.0),
            lim.max_osc_p99_ms,
            lim.max_osc_lost_pct
        ),
    });
    let gap = run.iter().map(|r| r.meter_gap_max_ms).fold(0.0, f64::max);
    let pkts: u64 = run.iter().map(|r| r.meter_pkts).sum();
    let changed = if run.is_empty() {
        0.0
    } else {
        run.iter().map(|r| r.meter_changed_pct).sum::<f64>() / run.len() as f64
    };
    checks.push(Check {
        name: "meter freshness",
        pass: Some(pkts > 0 && gap <= lim.max_meter_gap_ms),
        detail: format!(
            "{pkts} /meters/0 packets, longest gap {gap:.0} ms (limit {} ms), {changed:.0} % of \
             packets changed",
            lim.max_meter_gap_ms
        ),
    });
    let sets: u64 = run.iter().map(|r| r.osc_sets_a + r.osc_sets_b).sum();
    let fan: u64 = run.iter().map(|r| r.fanout_rx).sum();
    let ev = |f: fn(&Row) -> u64| d(f);
    checks.push(Check {
        name: "load applied",
        pass: Some(ev(|r| r.ctl_errors_total) == 0),
        detail: format!(
            "{sets} OSC sets ({fan} change notifications to client B), {} scene loads, {} A/B \
             toggles, {} FX type switches, {} recordings, {} loudness polls; {} control errors; \
             recorder dropped {} frames, loudness analyser lapped {} times",
            ev(|r| r.scene_loads_total),
            ev(|r| r.ab_toggles_total),
            ev(|r| r.fx_switches_total),
            ev(|r| r.rec_starts_total),
            ev(|r| r.loud_polls_total),
            ev(|r| r.ctl_errors_total),
            last.map_or(0, |r| r.rec_dropped),
            last.map_or(0, |r| r.loud_lapped),
        ),
    });
    let starved = d(|r| r.feed_starved_total);
    let late = run.iter().map(|r| r.hal_late_max_us).fold(0.0, f64::max);
    checks.push(Check {
        name: "harness",
        pass: None,
        detail: format!(
            "HAL thread latest wake-up {late:.0} µs after its deadline; {starved} HAL cycles \
             without program audio ready"
        ),
    });
    let pass = checks.iter().all(|c| c.pass != Some(false));
    Summary { checks, pass }
}

impl Summary {
    /// Markdown section (`### title`, configuration list, verdict table).
    pub fn markdown(&self, title: &str, tot: &Totals) -> String {
        let mut s = format!(
            "### {title}: **{}**\n\n",
            if self.pass { "PASS" } else { "FAIL" }
        );
        for c in &tot.config {
            s.push_str(&format!("* {c}\n"));
        }
        s.push_str("\n| check | result | detail |\n|---|---|---|\n");
        for c in &self.checks {
            let r = match c.pass {
                Some(true) => "pass",
                Some(false) => "**FAIL**",
                None => "info",
            };
            s.push_str(&format!("| {} | {r} | {} |\n", c.name, c.detail));
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hist_percentiles() {
        let mut h = vec![0u64; CYCLE_HIST_BUCKETS];
        h[cycle_hist_bucket(50_000)] = 990;
        h[cycle_hist_bucket(400_000)] = 10;
        let p50 = hist_quantile_us(&h, 0.5);
        assert!((50.0..=57.0).contains(&p50), "{p50}");
        assert!(hist_quantile_us(&h, 0.99) < 60.0);
        assert!(hist_quantile_us(&h, 0.999) >= 400.0);
        assert!((400.0..460.0).contains(&hist_max_us(&h)));
        assert_eq!(hist_count_from(&h, 400_000), 10);
        assert_eq!(hist_quantile_us(&[0; 4], 0.5), 0.0);
        let j =
            serde_json::json!({"hist": [[cycle_hist_lower_ns(cycle_hist_bucket(50_000)), 990]]});
        let a = hist_from_json(&j);
        assert_eq!(a[cycle_hist_bucket(50_000)], 990);
        assert_eq!(hist_delta(&a, &h)[cycle_hist_bucket(400_000)], 10);
        assert_eq!(hist_delta(&h, &a)[cycle_hist_bucket(400_000)], 0);
    }

    #[test]
    fn quantile_and_slope() {
        let mut v = vec![3.0, 1.0, 2.0, 4.0];
        assert_eq!(quantile(&mut v, 0.5), 2.0);
        assert_eq!(quantile(&mut v, 1.0), 4.0);
        assert_eq!(slope(&[(0.0, 1.0), (1.0, 3.0), (2.0, 5.0)]), 2.0);
        assert_eq!(slope(&[(1.0, 1.0)]), 0.0);
    }

    fn rows(n: usize, f: impl Fn(usize, &mut Row)) -> Vec<Row> {
        (0..n)
            .map(|i| {
                let mut r = Row {
                    t_s: i as f64 * 10.0,
                    warmup: i < 3,
                    rss_mb: 100.0,
                    fds: 20,
                    threads: 30,
                    meter_pkts: 200,
                    meter_gap_max_ms: 60.0,
                    lead_frames: 384,
                    ..Row::default()
                };
                f(i, &mut r);
                r
            })
            .collect()
    }

    fn totals() -> Totals {
        let mut hist = vec![0u64; CYCLE_HIST_BUCKETS];
        hist[cycle_hist_bucket(80_000)] = 100_000;
        Totals {
            hist,
            period_ns: 1_333_333,
            osc_lat_ms: vec![0.2; 100],
            osc_probes: 100,
            daemon_exit: "exit 0".into(),
            ..Totals::default()
        }
    }

    #[test]
    fn steady_run_passes() {
        let r = rows(200, |_, _| {});
        let s = evaluate(&r, &totals(), &Limits::default());
        assert!(s.pass, "{s:#?}");
        let md = s.markdown("t", &totals());
        assert!(
            md.contains("PASS") && md.contains("| memory | pass |"),
            "{md}"
        );
        assert!(r[0].csv().split(',').count() == CSV_HEADER.split(',').count());
    }

    #[test]
    fn bridge_check() {
        let lim = Limits {
            bridges: 2,
            bridge_ppm: -40.0,
            ..Limits::default()
        };
        let ok = |i: usize, r: &mut Row| {
            r.br_count = 2;
            r.br_running = 2;
            r.br_drift_ppm = -38.0 - (i % 3) as f64;
            r.br_latency_ms = 14.0 + (i % 2) as f64;
            r.br_underruns_total = u64::from(i > 1); // during the warm-up only
        };
        let bridge = |r: &[Row]| {
            let s = evaluate(r, &totals(), &lim);
            s.checks
                .into_iter()
                .find(|c| c.name == "host bridge")
                .unwrap()
        };
        let c = bridge(&rows(200, ok));
        assert_eq!(c.pass, Some(true), "{}", c.detail);
        // priming right after an IO restart is fine, elsewhere not
        let c = bridge(&rows(200, |i, r| {
            ok(i, r);
            if i == 100 {
                r.br_running = 1;
                r.settling = true;
            }
        }));
        assert_eq!(c.pass, Some(true), "{}", c.detail);
        let c = bridge(&rows(200, |i, r| {
            ok(i, r);
            r.br_running -= u32::from(i == 100);
        }));
        assert_eq!(c.pass, Some(false));
        // an underrun after the warm-up, a wrong drift estimate, growing latency
        assert_eq!(
            bridge(&rows(200, |i, r| {
                ok(i, r);
                r.br_underruns_total += u64::from(i > 150);
            }))
            .pass,
            Some(false)
        );
        assert_eq!(
            bridge(&rows(200, |i, r| {
                ok(i, r);
                r.br_drift_ppm = 40.0;
            }))
            .pass,
            Some(false)
        );
        assert_eq!(
            bridge(&rows(200, |i, r| {
                ok(i, r);
                r.br_latency_ms += i as f64 * 0.1;
            }))
            .pass,
            Some(false)
        );
        // no bridge configured: no check
        let s = evaluate(&rows(200, |_, _| {}), &totals(), &Limits::default());
        assert!(s.checks.iter().all(|c| c.name != "host bridge"));
        let mut r = Row::default();
        r.set_bridges(&serde_json::json!({"audio": {"bridges": [
            {"state": "Running", "underruns": 1, "drift_ppm": 30.0, "correction_ppm": -5.0, "latency_ms": 12.0},
            {"state": "Priming", "underruns": 2, "drift_ppm": 50.0, "correction_ppm": 9.0, "latency_ms": null},
        ]}}));
        assert_eq!((r.br_count, r.br_running, r.br_underruns_total), (2, 1, 3));
        assert_eq!(
            (r.br_drift_ppm, r.br_corr_ppm, r.br_latency_ms),
            (40.0, 9.0, 12.0)
        );
    }

    #[test]
    fn leaks_and_engine_xruns_fail() {
        let lim = Limits::default();
        // 10 % RSS growth
        let r = rows(200, |i, r| r.rss_mb = 100.0 + i as f64 * 0.05);
        let s = evaluate(&r, &totals(), &lim);
        assert!(!s.pass);
        assert_eq!(
            s.checks.iter().find(|c| c.name == "memory").unwrap().pass,
            Some(false)
        );
        // one fd more at the end, transient extra fds don't count
        let r = rows(200, |i, r| {
            r.fds = if i > 150 {
                21
            } else if i % 7 == 0 {
                25
            } else {
                20
            }
        });
        assert!(!evaluate(&r, &totals(), &lim).pass);
        let r = rows(200, |i, r| r.fds = if i % 7 == 0 { 25 } else { 20 });
        assert!(evaluate(&r, &totals(), &lim).pass);
        // an xrun during the warm-up doesn't count, one after does; harness ones don't
        let r = rows(200, |i, r| {
            r.xr_engine_total = u64::from(i >= 1);
            r.xr_harness_total = i as u64;
        });
        assert!(evaluate(&r, &totals(), &lim).pass);
        let r = rows(200, |i, r| r.xr_engine_total = u64::from(i >= 100));
        assert!(!evaluate(&r, &totals(), &lim).pass);
        // a long run (2 h): start-up settling (+8 % in the first 30 min, flat after) passes,
        // a steady leak of 10 % over the run fails although its tail alone grows only 5 %
        let long = |f: fn(f64) -> f64| {
            (0..760)
                .map(|i| Row {
                    t_s: i as f64 * 10.0,
                    warmup: i < 40,
                    rss_mb: f(i as f64 * 10.0),
                    fds: 20,
                    threads: 30,
                    meter_pkts: 200,
                    meter_gap_max_ms: 60.0,
                    lead_frames: 384,
                    ..Row::default()
                })
                .collect::<Vec<_>>()
        };
        let mem = |r: &[Row]| {
            let s = evaluate(r, &totals(), &lim);
            s.checks.into_iter().find(|c| c.name == "memory").unwrap()
        };
        let settle = long(|t| 100.0 + 8.0 * (t / 1800.0).min(1.0));
        let c = mem(&settle);
        assert_eq!(c.pass, Some(true), "{}", c.detail);
        assert!(
            c.detail.contains("trend over the last 1.0 h"),
            "{}",
            c.detail
        );
        let leak = long(|t| 100.0 + 10.0 * t / 7600.0);
        let c = mem(&leak);
        assert_eq!(c.pass, Some(false), "{}", c.detail);
        let slow = long(|t| 100.0 + 3.0 * t / 7600.0);
        assert_eq!(mem(&slow).pass, Some(true));
        let run: Vec<&Row> = leak.iter().filter(|r| !r.warmup).collect();
        let t = memory_trend(&run, &lim).unwrap();
        assert!(
            (t.slope_mb_h - 10.0 / 7600.0 * 3600.0).abs() < 1e-6,
            "{t:?}"
        );
        assert!((t.limit_pct - 2.5).abs() < 1e-9);
        assert!(memory_trend(&run[..300], &lim).is_none(), "under an hour");
        // a short run doesn't evaluate memory
        let r = rows(30, |i, r| r.rss_mb = 100.0 + i as f64);
        let s = evaluate(&r, &totals(), &lim);
        assert_eq!(
            s.checks.iter().find(|c| c.name == "memory").unwrap().pass,
            None
        );
    }
}
