//! X060 performance suite: the daemon's console ([`x32_sim::session::standalone`], real strip
//! blocks + FX rack + routing) under the worst-case scene, timed serial, hot and paced like the
//! live RT thread. Results and recommendations: `docs/perf.md`. CLI: `x32-perf` (this crate's
//! `src/bin/x32-perf.rs`); strict gate: `tests/perf.rs` (`perf_*`, `make perf`).
//!
//! Structure follows wing-simulator `apps/wing-render/src/perf.rs` (T070) in spirit; the scene
//! and the regimes are X32's.
//!
//! * [`fx_survey`]: CPU per stereo 64-sample block of every FX type at its defaults (the
//!   x32-blocks harness), used to load each slot with its heaviest type ([`heaviest_fx`]).
//! * [`worst_case_lines`]: every strip block on (32 ch: low cut, delay, gate + key filter,
//!   compressor + key filter, 4 EQ bands; 8 aux and 8 FX returns: 4 EQ bands; 16 bus, 6 matrices,
//!   main LR, M/C: compressor + 6 EQ bands), every send of every strip on at a non-zero level
//!   (zero gains are skipped by the send sums), FX 1-4 send effects fed from bus 13-16, FX 5-8
//!   inserted: FX5 on ch 1/2, FX6 on ch 3/4, FX7 on bus 1/2, FX8 on main LR (both halves: the
//!   longest node on the critical path). `linked` also links every channel / bus / matrix pair
//!   (each side then runs a stereo chain).
//! * [`Rig`]: one console fed with noise or a real multitrack ([`Input`]).
//! * Regimes: **serial** (0 workers), **hot** (cycles back to back, no RT policy: scaling) and
//!   **paced** (one cycle per period on a time-constraint thread joined to an audio work interval,
//!   RT workers, sleep between cycles: the production regime) ([`paced`]).
//! * [`Profile`]: per-node serial cost and the level-schedule lower bound.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;

use x32_blocks::fx::{harness, Registry, Topology, TypeSpec};
use x32_engine::{rt, ConsoleConfig, EngineConfig, TimeConstraint, WorkgroupMembership};
use x32_sim::session::{standalone, Recall, Standalone};
use x32_sim::workgroup::WorkInterval;

use crate::inputs::{InputPlan, InputReader, CARD_INPUTS};

/// Cost of one FX type (µs per stereo block of 64 at 48 kHz, defaults, noise input).
#[derive(Debug, Clone)]
pub struct FxCost {
    /// `.scn` token.
    pub token: &'static str,
    /// Offered in FX 1-4 / FX 5-8.
    pub slots: (bool, bool),
    /// Two independent halves.
    pub dual: bool,
    /// µs per block.
    pub us: f64,
}

/// Every FX type's cost, heaviest first (`blocks` blocks each, best of 5 batches).
pub fn fx_survey(blocks: usize) -> Vec<FxCost> {
    let mut v: Vec<FxCost> = TypeSpec::all()
        .iter()
        .map(|s| FxCost {
            token: s.token,
            slots: (s.allowed_in(1), s.allowed_in(5)),
            dual: Registry::topology(s.number) == Topology::Dual,
            us: harness::cpu_us_per_block(s.number, blocks),
        })
        .collect();
    v.sort_by(|a, b| b.us.total_cmp(&a.us));
    v
}

/// The heaviest distinct types for FX 1-4 (send effects) and FX 5-8 (inserts) from a survey.
pub fn heaviest_fx(survey: &[FxCost]) -> [&'static str; 8] {
    let mut out = [""; 8];
    let mut used = Vec::new();
    for (k, o) in out.iter_mut().enumerate() {
        let insert = k >= 4;
        if let Some(c) = survey
            .iter()
            .find(|c| (if insert { c.slots.1 } else { c.slots.0 }) && !used.contains(&c.token))
        {
            *o = c.token;
            used.push(c.token);
        }
    }
    out
}

/// The worst-case scene's store lines (module docs) with `fx` in slots 1-8.
pub fn worst_case_lines(fx: &[&str; 8], linked: bool) -> Vec<String> {
    let mut v = Vec::new();
    let mono_mix =
        |p: &str, v: &mut Vec<String>| v.push(format!("{p}/mix ON -10.0 ON +0 ON -10.0"));
    let sends = |p: &str, n: usize, skip: &dyn Fn(usize) -> bool, v: &mut Vec<String>| {
        for s in 1..=n {
            if skip(s) {
                v.push(format!("{p}/mix/{s:02} OFF -oo"));
            } else if s % 2 == 1 {
                v.push(format!("{p}/mix/{s:02} ON -20.0 +0 POST 0"));
            } else {
                v.push(format!("{p}/mix/{s:02} ON -20.0"));
            }
        }
    };
    let eq4 = |p: &str, v: &mut Vec<String>| {
        v.push(format!("{p}/eq ON"));
        for (b, f) in [(1, "120.0"), (2, "500.0"), (3, "2k00"), (4, "8k00")] {
            v.push(format!("{p}/eq/{b} PEQ {f} +3.00 1.5"));
        }
    };
    let none = |_| false;
    for ch in 1..=32 {
        let p = format!("/ch/{ch:02}");
        v.push(format!("{p}/preamp +0.0 OFF ON 24 80"));
        v.push(format!("{p}/delay ON 2.5"));
        v.push(format!("{p}/gate ON EXP3 -50.0 40.0 1 20 150 0"));
        v.push(format!("{p}/gate/filter ON 3.0 990.9"));
        v.push(format!(
            "{p}/dyn ON COMP RMS LOG -30.0 4.0 2 4.00 10 10 100 POST 0 100 OFF"
        ));
        v.push(format!("{p}/dyn/filter ON LC12 120.0"));
        eq4(&p, &mut v);
        mono_mix(&p, &mut v);
        sends(&p, 16, &none, &mut v);
    }
    for a in 1..=8 {
        let p = format!("/auxin/{a:02}");
        v.push(format!("{p}/preamp +0.0 OFF"));
        eq4(&p, &mut v);
        mono_mix(&p, &mut v);
        sends(&p, 16, &none, &mut v);
    }
    // FX returns feed every bus except the FX sources 13-16 (no feedback loops)
    for r in 1..=8 {
        let p = format!("/fxrtn/{r:02}");
        eq4(&p, &mut v);
        mono_mix(&p, &mut v);
        sends(&p, 16, &|s| s >= 13, &mut v);
    }
    let six = |p: &str, v: &mut Vec<String>| {
        // busses have a key source field, main / matrix do not
        let key = if p.starts_with("/bus") { "0 " } else { "" };
        v.push(format!(
            "{p}/dyn ON COMP RMS LOG -20.0 3.0 2 2.00 10 10 100 POST {key}100 OFF"
        ));
        v.push(format!("{p}/eq ON"));
        for b in 1..=6 {
            v.push(format!("{p}/eq/{b} PEQ 1k00 +2.00 1.0"));
        }
    };
    for b in 1..=16 {
        let p = format!("/bus/{b:02}");
        six(&p, &mut v);
        mono_mix(&p, &mut v);
        sends(&p, 6, &none, &mut v);
    }
    for m in 1..=6 {
        let p = format!("/mtx/{m:02}");
        six(&p, &mut v);
        v.push(format!("{p}/mix ON -10.0"));
    }
    for p in ["/main/st", "/main/m"] {
        six(p, &mut v);
        v.push(format!(
            "{p}/mix ON -10.0{}",
            if p == "/main/st" { " +0" } else { "" }
        ));
        sends(p, 6, &none, &mut v);
    }
    // FX 1-4: send effects fed from bus 13-16; FX 5-8: inserts
    for (k, t) in fx.iter().enumerate() {
        let n = k + 1;
        v.push(format!("/fx/{n} {t}"));
        if n <= 4 {
            v.push(format!("/fx/{n}/source MIX{:02} MIX{:02}", 12 + n, 12 + n));
        }
    }
    let ins =
        |p: &str, sel: String, v: &mut Vec<String>| v.push(format!("{p}/insert ON POST {sel}"));
    ins("/ch/01", "FX5L".into(), &mut v);
    ins("/ch/02", "FX5R".into(), &mut v);
    ins("/ch/03", "FX6L".into(), &mut v);
    ins("/ch/04", "FX6R".into(), &mut v);
    ins("/bus/01", "FX7L".into(), &mut v);
    ins("/bus/02", "FX7R".into(), &mut v);
    ins("/main/st", "FX8L".into(), &mut v);
    let link = if linked { "ON" } else { "OFF" };
    v.push(format!("/config/chlink {}", [link; 16].join(" ")));
    v.push(format!("/config/auxlink {}", [link; 4].join(" ")));
    v.push(format!("/config/fxlink {}", [link; 4].join(" ")));
    v.push(format!("/config/buslink {}", [link; 8].join(" ")));
    v.push(format!("/config/mtxlink {}", [link; 3].join(" ")));
    v.push("/config/linkcfg ON ON ON ON".into());
    v
}

/// What a scene recalls: a `.scn` file and/or store lines on top of the power-on state.
#[derive(Debug, Clone, Default)]
pub struct SceneSpec {
    /// Report name.
    pub name: String,
    /// Scene file.
    pub scene: Option<PathBuf>,
    /// Lines applied after it.
    pub lines: Vec<String>,
}

/// Card-input signal.
pub enum Input {
    /// Deterministic noise, about -18 dBFS RMS, on all 32 card inputs (and the aux jacks).
    Noise(Vec<Vec<f32>>),
    /// Preloaded multitrack audio (card in 1-32).
    Audio(Vec<Vec<f32>>),
}

impl Input {
    /// One second of noise per input.
    pub fn noise(rate: u32) -> Self {
        let mut rng = harness::Noise::new(60);
        Input::Noise(
            (0..CARD_INPUTS)
                .map(|_| {
                    let mut v = vec![0.0f32; rate as usize];
                    rng.fill(&mut v, 0.2);
                    v
                })
                .collect(),
        )
    }

    /// `seconds` of `plan` from timeline second `start_s`, read into memory.
    pub fn audio(plan: &InputPlan, rate: u32, start_s: f64, seconds: f64) -> Result<Self, String> {
        let n = (seconds * rate as f64) as usize;
        let mut r = InputReader::open(plan, rate, (start_s * rate as f64) as u64, 4)?;
        let mut card = vec![vec![0.0f32; n]; CARD_INPUTS];
        r.read(&mut card, n)?;
        Ok(Input::Audio(card))
    }

    fn lanes(&self) -> &[Vec<f32>] {
        match self {
            Input::Noise(v) | Input::Audio(v) => v,
        }
    }

    /// Short description.
    pub fn describe(&self) -> String {
        match self {
            Input::Noise(_) => "noise -18 dBFS RMS on card in 1-32 and aux in".into(),
            Input::Audio(v) => format!(
                "multitrack, {:.1} s preloaded on card in 1-32",
                v[0].len() as f64 / 48_000.0
            ),
        }
    }
}

/// Console settings of a measurement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RigConfig {
    /// Sample rate.
    pub rate: u32,
    /// Engine block.
    pub block: usize,
    /// Engine workers (`None`: the daemon's default, see [`EngineConfig::default`]).
    pub workers: Option<usize>,
    /// Time-constraint policy on the workers.
    pub rt_workers: bool,
    /// Adaptive worker count (the daemon's policy, `x32_engine::AdaptiveWorkers::default`):
    /// `workers` is then the pool size.
    pub adaptive: bool,
}

impl RigConfig {
    /// Cycle period (ns).
    pub fn period_ns(&self) -> u64 {
        self.block as u64 * 1_000_000_000 / self.rate as u64
    }
}

/// One console under test.
pub struct Rig {
    s: Standalone,
    input: Arc<Input>,
    pos: usize,
}

impl Rig {
    /// Build the daemon's console for `scene` (virtual soundcheck: card in 1-32 feed ch 1-32).
    pub fn new(
        scene: &SceneSpec,
        cfg: RigConfig,
        input: Arc<Input>,
        workgroup: Option<x32_engine::RawWorkgroup>,
    ) -> Result<Self, String> {
        let mut engine = EngineConfig {
            rt_workers: cfg.rt_workers,
            workgroup,
            ..EngineConfig::default()
        };
        if let Some(w) = cfg.workers {
            engine.workers = w;
        }
        let recall = Recall {
            scene: scene.scene.as_deref(),
            lines: &scene.lines,
        };
        let mut s = standalone(
            &recall,
            true,
            ConsoleConfig {
                sample_rate: cfg.rate,
                block: cfg.block,
                engine,
                ..ConsoleConfig::default()
            },
        )?;
        if cfg.adaptive {
            s.console
                .engine_mut()
                .set_adaptive_workers(Some(x32_engine::AdaptiveWorkers::default()));
        }
        // aux jacks + USB player: noise too (persists across cycles)
        if let Input::Noise(n) = &*input {
            for (k, lane) in n.iter().take(8).enumerate() {
                let b = s.console.aux_in_mut(k);
                let len = b.len();
                b.copy_from_slice(&lane[1000..1000 + len]);
            }
        }
        let mut r = Self { s, input, pos: 0 };
        // the store recall lands within a few cycles; fades (FX type switches 5 ms, insert fades)
        // and the LPT claim order settle within ~0.5 s
        for _ in 0..400 {
            r.cycle();
        }
        Ok(r)
    }

    /// One console cycle on the next input block; returns the engine time.
    #[inline]
    pub fn cycle(&mut self) -> Duration {
        let lanes = self.input.lanes();
        let n = self.s.console.block();
        if self.pos + n > lanes[0].len() {
            self.pos = 0;
        }
        let pos = self.pos;
        self.pos += n;
        self.s.console.cycle(
            |ch, b| b.copy_from_slice(&lanes[ch][pos..pos + n]),
            |_, b| {
                std::hint::black_box(b[0]);
            },
        )
    }

    /// The console.
    pub fn console(&mut self) -> &mut x32_engine::Console {
        &mut self.s.console
    }

    /// Per-node serial cost: the minimum over 5 rounds of `cycles / 5` cycles each of the node's
    /// mean (preemption by other processes only ever adds time), after a warm-up round.
    pub fn profile(&mut self, cycles: usize) -> Profile {
        const ROUNDS: usize = 5;
        let per = (cycles / ROUNDS).max(1);
        let eng = self.s.console.engine_mut();
        let n = eng.graph().num_nodes();
        let mut ns = vec![0u64; n];
        let mut best = vec![f64::INFINITY; n];
        for round in 0..=ROUNDS {
            ns.fill(0);
            for _ in 0..per {
                eng.process_cycle_profiled(&mut ns);
            }
            if round > 0 {
                for (b, &t) in best.iter_mut().zip(&ns) {
                    *b = b.min(t as f64 / per as f64);
                }
            }
        }
        let g = eng.graph();
        let nodes = g
            .schedule()
            .zip(best.iter())
            .map(|(id, &t)| NodeCost {
                name: g.name_of(id).to_string(),
                level: g.level_of(id),
                ns: t,
            })
            .collect();
        Profile { nodes }
    }
}

/// One node's serial cost.
#[derive(Debug, Clone)]
pub struct NodeCost {
    /// Graph node name.
    pub name: String,
    /// Level.
    pub level: u32,
    /// Mean ns per cycle.
    pub ns: f64,
}

/// Per-node serial costs of one scene.
#[derive(Debug, Clone)]
pub struct Profile {
    /// Every node, schedule order.
    pub nodes: Vec<NodeCost>,
}

impl Profile {
    /// Total serial work (ns).
    pub fn total_ns(&self) -> f64 {
        self.nodes.iter().map(|n| n.ns).sum()
    }

    /// Per level: (node count, sum ns, longest node ns, longest node name).
    pub fn levels(&self) -> Vec<(usize, f64, f64, String)> {
        let nl = self
            .nodes
            .iter()
            .map(|n| n.level)
            .max()
            .map_or(0, |l| l + 1) as usize;
        let mut v = vec![(0usize, 0.0f64, 0.0f64, String::new()); nl];
        for n in &self.nodes {
            let e = &mut v[n.level as usize];
            e.0 += 1;
            e.1 += n.ns;
            if n.ns > e.2 {
                e.2 = n.ns;
                e.3 = n.name.clone();
            }
        }
        v
    }

    /// Level-schedule lower bound with `threads` threads: sum over levels of max(longest node,
    /// level sum / threads) (ns).
    pub fn bound_ns(&self, threads: usize) -> f64 {
        self.levels()
            .iter()
            .map(|&(_, sum, max, _)| max.max(sum / threads.max(1) as f64))
            .sum()
    }

    /// The `k` most expensive nodes.
    pub fn top(&self, k: usize) -> Vec<NodeCost> {
        let mut v = self.nodes.clone();
        v.sort_by(|a, b| b.ns.total_cmp(&a.ns));
        v.truncate(k);
        v
    }
}

/// Distribution of cycle times.
#[derive(Debug, Clone, Copy, Default)]
pub struct Timing {
    /// Cycles.
    pub n: usize,
    /// Period (ns).
    pub period_ns: u64,
    /// Mean, percentiles and max (ns).
    pub mean: f64,
    /// Median.
    pub p50: f64,
    /// 99th percentile.
    pub p99: f64,
    /// 99.9th percentile.
    pub p999: f64,
    /// Longest.
    pub max: f64,
    /// Cycles longer than the period.
    pub over: usize,
    /// Paced only: deadlines the loop woke up after (the previous cycle + sleep overran).
    pub late: usize,
}

impl Timing {
    /// From raw ns samples.
    pub fn from(mut v: Vec<u64>, period_ns: u64, late: usize) -> Self {
        v.sort_unstable();
        let n = v.len();
        let at = |p: f64| v[((n - 1) as f64 * p).round() as usize] as f64;
        Self {
            n,
            period_ns,
            mean: v.iter().sum::<u64>() as f64 / n as f64,
            p50: at(0.5),
            p99: at(0.99),
            p999: at(0.999),
            max: at(1.0),
            over: v.iter().filter(|&&x| x > period_ns).count(),
            late,
        }
    }

    /// `x` ns as % of the period.
    pub fn pct(&self, x: f64) -> f64 {
        x / self.period_ns as f64 * 100.0
    }

    /// One table row: mean / p50 / p99 / p99.9 / max in µs and %.
    pub fn row(&self) -> String {
        format!(
            "{:.1} / {:.1} / {:.1} / {:.1} / {:.1} | {:.1} % / {:.1} % / {:.1} % | {} over, {} late",
            self.mean / 1e3,
            self.p50 / 1e3,
            self.p99 / 1e3,
            self.p999 / 1e3,
            self.max / 1e3,
            self.pct(self.p50),
            self.pct(self.p99),
            self.pct(self.max),
            self.over,
            self.late
        )
    }
}

/// `cycles` cycles back to back (after `cycles / 10` warm-up), no RT policy.
pub fn hot(rig: &mut Rig, cycles: usize, period_ns: u64) -> Timing {
    for _ in 0..cycles / 10 {
        rig.cycle();
    }
    let v = (0..cycles).map(|_| rig.cycle().as_nanos() as u64).collect();
    Timing::from(v, period_ns, 0)
}

/// Paced regime options.
#[derive(Debug, Clone, Copy)]
pub struct Paced {
    /// Cycles measured.
    pub cycles: usize,
    /// Join an audio work interval (driver + workers) and bracket each burst with it, as the
    /// daemon does.
    pub workgroup: bool,
    /// Time-constraint policy on the driver thread.
    pub rt: bool,
    /// Frames per wake-up (0 = one engine block, the dummy clock): the driver-mode pattern, a
    /// burst of `burst / block` cycles back to back per HAL IO cycle, then sleep.
    pub burst: usize,
    /// Work-interval deadline as a fraction of the burst period (before X060 the daemon used
    /// 1.0); `None`: the daemon's rule, [`x32_sim::workgroup::interval_deadline_ns`].
    pub deadline: Option<f64>,
}

impl Default for Paced {
    fn default() -> Self {
        Self {
            cycles: 3000,
            workgroup: true,
            rt: true,
            burst: 0,
            deadline: None,
        }
    }
}

/// Result of a paced run.
#[derive(Debug, Clone, Copy)]
pub struct PacedResult {
    /// Engine cycle times (period = one engine block).
    pub cycles: Timing,
    /// Whole bursts, from wake-up to the end of the last cycle (period = the burst).
    pub bursts: Timing,
    /// Workers taking part at the end of the run (adaptive count).
    pub active_workers: usize,
}

/// Build a rig on a dedicated RT thread and run it paced: per period of `opts.burst` frames, a
/// burst of cycles back to back, then sleep until the next period (one cycle per block at
/// `burst = 0`, sleeping the last 200 µs in a spin like the dummy-clock daemon; longer bursts
/// sleep the whole gap like a driver wake-up).
pub fn paced(
    scene: &SceneSpec,
    cfg: RigConfig,
    input: Arc<Input>,
    opts: Paced,
) -> Result<PacedResult, String> {
    x32_shm::clock::init();
    let scene = scene.clone();
    std::thread::Builder::new()
        .name("x32-perf-rt".into())
        .spawn(move || {
            let wi = if opts.workgroup {
                WorkInterval::create("x32-perf")
            } else {
                None
            };
            let mut rig = Rig::new(&scene, cfg, input, wi.as_ref().map(|w| w.raw()))?;
            let period = cfg.period_ns();
            let per_burst = (opts.burst / cfg.block).max(1);
            let burst_ns = period * per_burst as u64;
            if opts.rt {
                let _ =
                    rt::set_current_thread_time_constraint(TimeConstraint::for_period(burst_ns));
            }
            let membership = wi
                .as_ref()
                .and_then(|w| WorkgroupMembership::join(w.raw()).ok());
            let ticks = x32_shm::clock::ns_to_ticks(burst_ns);
            let dl_ns = match opts.deadline {
                Some(f) => (burst_ns as f64 * f) as u64,
                None => x32_sim::workgroup::interval_deadline_ns(burst_ns),
            };
            let dl_ticks = x32_shm::clock::ns_to_ticks(dl_ns);
            let bursts = opts.cycles.div_ceil(per_burst);
            let mut v = Vec::with_capacity(bursts * per_burst);
            let mut vb = Vec::with_capacity(bursts);
            let mut late = 0;
            let warm = bursts / 10 + 200 / per_burst + 1;
            let mut next = x32_shm::clock::now_ticks() + ticks;
            for i in 0..warm + bursts {
                let t0 = x32_shm::clock::now_ticks();
                let interval =
                    membership.is_some() && wi.as_ref().is_some_and(|w| w.start(t0, t0 + dl_ticks));
                for _ in 0..per_burst {
                    let dt = rig.cycle();
                    if i >= warm {
                        v.push(dt.as_nanos() as u64);
                    }
                }
                if interval {
                    if let Some(w) = &wi {
                        w.finish();
                    }
                }
                let now = x32_shm::clock::now_ticks();
                if i >= warm {
                    vb.push(x32_shm::clock::ticks_to_ns(now - t0));
                    late += (now > next) as usize;
                }
                if now > next {
                    next = now + ticks;
                } else {
                    let rest = x32_shm::clock::ticks_to_ns(next - now);
                    if per_burst > 1 {
                        std::thread::sleep(Duration::from_nanos(rest));
                    } else {
                        if rest > 300_000 {
                            std::thread::sleep(Duration::from_nanos(rest - 200_000));
                        }
                        while x32_shm::clock::now_ticks() < next {
                            std::hint::spin_loop();
                        }
                    }
                    next += ticks;
                }
            }
            drop(membership);
            let active_workers = rig.console().engine().active_workers();
            drop(rig);
            drop(wi);
            Ok(PacedResult {
                cycles: Timing::from(v, period, late),
                bursts: Timing::from(vb, burst_ns, late),
                active_workers,
            })
        })
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|_| "paced thread panicked".to_string())?
}

/// Background CPU load: `n` threads spinning at normal priority until dropped (simulates other
/// processes competing for cores; the real machine load is reported separately).
pub struct Stress {
    stop: Arc<AtomicBool>,
    handles: Vec<std::thread::JoinHandle<()>>,
}

impl Stress {
    /// Start `n` real-time competitors: time-constraint threads (period 2.9 ms, unrelated to
    /// ours) each busy for `busy_pct` % of every period, like other audio processes' RT threads
    /// (a second simulator's workers, a DAW's audio threads).
    pub fn start_rt(n: usize, busy_pct: u32) -> Self {
        const PERIOD_NS: u64 = 2_900_000;
        let busy = PERIOD_NS * u64::from(busy_pct.min(90)) / 100;
        x32_shm::clock::init();
        let stop = Arc::new(AtomicBool::new(false));
        let handles = (0..n)
            .map(|_| {
                let s = stop.clone();
                std::thread::spawn(move || {
                    let _ = rt::set_current_thread_time_constraint(TimeConstraint {
                        period_ns: PERIOD_NS,
                        computation_ns: busy.max(100_000),
                        constraint_ns: PERIOD_NS,
                        preemptible: true,
                    });
                    let mut x = 1u64;
                    let p = x32_shm::clock::ns_to_ticks(PERIOD_NS);
                    let b = x32_shm::clock::ns_to_ticks(busy);
                    let mut next = x32_shm::clock::now_ticks();
                    while !s.load(Relaxed) {
                        let end = next + b;
                        while x32_shm::clock::now_ticks() < end {
                            x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
                        }
                        std::hint::black_box(x);
                        next += p;
                        let now = x32_shm::clock::now_ticks();
                        if next > now {
                            std::thread::sleep(Duration::from_nanos(x32_shm::clock::ticks_to_ns(
                                next - now,
                            )));
                        } else {
                            next = now;
                        }
                    }
                })
            })
            .collect();
        Self { stop, handles }
    }

    /// Start `n` spinning threads.
    pub fn start(n: usize) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let handles = (0..n)
            .map(|_| {
                let s = stop.clone();
                std::thread::spawn(move || {
                    let mut x = 1u64;
                    while !s.load(Relaxed) {
                        for _ in 0..10_000 {
                            x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
                        }
                        std::hint::black_box(x);
                    }
                })
            })
            .collect();
        Self { stop, handles }
    }
}

impl Drop for Stress {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        for h in self.handles.drain(..) {
            let _ = h.join();
        }
    }
}

/// The 1-minute load average (`uptime`'s first number), if available.
pub fn load_avg() -> Option<f64> {
    #[cfg(unix)]
    {
        let mut l = [0f64; 3];
        // SAFETY: writes up to 3 doubles into `l`.
        let n = unsafe { libc_getloadavg(l.as_mut_ptr(), 3) };
        (n >= 1).then_some(l[0])
    }
    #[cfg(not(unix))]
    {
        None
    }
}

#[cfg(unix)]
extern "C" {
    #[link_name = "getloadavg"]
    fn libc_getloadavg(loadavg: *mut f64, nelem: i32) -> i32;
}

/// The real multitrack session (`$X32_MULTITRACK`, the `.RPP` or its folder; else
/// `fixtures/2025-10-13 (GRACE:ELLY)/` of this checkout), if present.
pub fn multitrack_session() -> Option<PathBuf> {
    let p = std::env::var_os("X32_MULTITRACK")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/2025-10-13 (GRACE:ELLY)")
        });
    if p.is_file() {
        return Some(p);
    }
    std::fs::read_dir(&p)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|f| f.extension().is_some_and(|x| x.eq_ignore_ascii_case("rpp")))
}

/// Repository root (for fixtures).
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worst_case_lines_apply_cleanly() {
        let st = x32_model::power_on();
        let fx = ["HALL", "VRM", "MODD", "ENH", "ULC2", "ENH2", "LIM", "FAC"];
        for linked in [false, true] {
            for l in worst_case_lines(&fx, linked) {
                st.apply_line(&l, 0)
                    .unwrap_or_else(|e| panic!("{l}: {e:?}"));
            }
        }
    }

    #[test]
    fn profile_bound() {
        let p = Profile {
            nodes: vec![
                NodeCost {
                    name: "a".into(),
                    level: 0,
                    ns: 100.0,
                },
                NodeCost {
                    name: "b".into(),
                    level: 0,
                    ns: 100.0,
                },
                NodeCost {
                    name: "c".into(),
                    level: 1,
                    ns: 50.0,
                },
            ],
        };
        assert_eq!(p.total_ns(), 250.0);
        assert_eq!(p.bound_ns(1), 250.0);
        assert_eq!(p.bound_ns(2), 150.0);
        assert_eq!(p.bound_ns(8), 150.0);
        let t = Timing::from(vec![1, 2, 3, 4, 2000], 1000, 0);
        assert_eq!((t.p50, t.max, t.over), (3.0, 2000.0, 1));
    }
}
