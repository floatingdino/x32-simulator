//! The daemon's audio service: runs the X32 [`Console`] on a real-time thread, clocked either
//! by the HAL driver through the shared-memory ring ([`DriverService`]) or by an internal timer
//! ([`DummyService`], for tests and machines without the driver).
//!
//! Driver mode (structure follows wing-sim `audio/driver.rs` @ 957b406):
//! * **control thread** (the caller): attach to `/x32sim.audio.v1` (retry every second while no
//!   driver exists), build the console at the driver's rate, spawn the RT thread, check segment
//!   currency every second, rebuild on a sample-rate change, log a status line.
//! * **`x32-audio-rt`**: time-constraint policy sized to the driver's IO buffer, member of the
//!   daemon's audio work interval (the engine workers join it too). Loop: heartbeat ->
//!   `DaemonLink::wait` (woken by the driver's cycle) -> for every complete engine block the
//!   driver has written ([`service`]): card in 1-32 -> [`Console::cycle`] -> card out 1-32 ->
//!   commit -> host bridges ([`HostRouter::push_block`], X022); once per burst the router adopts
//!   a reconfigured feed set ([`HostRouter::poll`]) and stamps the bridges. No allocation,
//!   locks, logging or syscalls besides the wait and the interval calls.
//!
//! The control side is a step function ([`DriverService::poll`], [`DummyService::poll`]) called
//! by the daemon's main loop between control-socket requests; it attaches the host outputs
//! ([`HostIo::attach`]) to every new session.
//!
//! Dummy-clock mode: the RT thread runs one engine cycle per `block / rate` period from
//! `mach_absolute_time` deadlines (sleeping in between), card in 1-2 (`--dummy-tone`) carry a
//! -20 dBFS 1 kHz tone, card outs go to the host bridges only. Used to exercise the engine with RT policy and
//! workgroup without the driver installed (and for the manual host-output check: route
//! `card/1-2` to a device to hear the tone).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use x32_engine::meters::LevelBank;
use x32_engine::rt::{set_current_thread_time_constraint, TimeConstraint};
use x32_engine::{Console, ConsoleConfig, EngineConfig, WorkgroupMembership};
use x32_hostio::HostRouter;
use x32_shm::{DaemonLink, OpenOptions, Segment, WakeMode};

use crate::control::AudioReport;
use crate::hostio::HostIo;
use crate::workgroup::WorkInterval;
use x32_sim::console_host::ConsoleHost;
pub use x32_sim::session::{service, WARM_UP_CYCLES};

/// RT thread wait timeout before re-checking its flags.
pub const WAIT_TIMEOUT: Duration = Duration::from_millis(10);
/// Attach retry interval.
pub const RETRY: Duration = Duration::from_secs(1);

/// Audio options.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioOptions {
    /// shm name.
    pub shm_name: String,
    /// Engine block.
    pub block: usize,
    /// Engine workers (`None`: default for this machine).
    pub workers: Option<usize>,
    /// Time-constraint policy + work interval.
    pub rt: bool,
    /// Sample rate for dummy-clock mode.
    pub dummy_rate: u32,
    /// Status line interval.
    pub status_every: Duration,
    /// Dummy-clock mode: card inputs (bit *n* = card in *n* + 1) carrying the -20 dBFS 1 kHz
    /// test tone (default card in 1-2).
    pub dummy_tone: u32,
    /// Meter bank every console of this service publishes into (X013).
    pub meters: Option<MeterBank>,
}

/// The engine's meter bank, shared with the OSC meter source (compares by identity).
#[derive(Debug, Clone)]
pub struct MeterBank(pub Arc<LevelBank>);

impl PartialEq for MeterBank {
    fn eq(&self, o: &Self) -> bool {
        Arc::ptr_eq(&self.0, &o.0)
    }
}

impl Default for AudioOptions {
    fn default() -> Self {
        Self {
            shm_name: x32_shm::SHM_NAME.to_string(),
            block: 64,
            workers: None,
            rt: true,
            dummy_rate: 48_000,
            status_every: Duration::from_secs(10),
            dummy_tone: 0b11,
            meters: None,
        }
    }
}

impl AudioOptions {
    /// Build the console for this service with the real X32 strip blocks (X035
    /// `x32_sim::session::build_console`: input/low cut, gate, dyn, EQ, inserts) and the FX
    /// rack (X040), and attach the meter bank (the rack feeds the GEQ RTA sources).
    /// Every console in the daemon, the X03C audit / coverage tests and x32-render comes from
    /// this one function (X050).
    pub(crate) fn build_console(
        &self,
        rate: u32,
        wi: Option<&WorkInterval>,
    ) -> Result<Console, String> {
        let mut c = x32_sim::session::build_console(
            self.console_config(rate, wi),
            self.meters.as_ref().map(|m| m.0.clone()),
        )?;
        // X060: only as many workers take part as the measured load needs (`workers` is the
        // pool size, the maximum); fewer RT threads per cycle = fewer wake-ups to lose
        c.engine_mut()
            .set_adaptive_workers(Some(x32_engine::AdaptiveWorkers::default()));
        Ok(c)
    }

    fn console_config(&self, rate: u32, wi: Option<&WorkInterval>) -> ConsoleConfig {
        let mut engine = EngineConfig {
            rt_workers: self.rt,
            workgroup: wi.map(|w| w.raw()),
            ..EngineConfig::default()
        };
        if let Some(w) = self.workers {
            engine.workers = w;
        }
        ConsoleConfig {
            sample_rate: rate,
            block: self.block,
            engine,
            ..ConsoleConfig::default()
        }
    }
}

/// Why an RT session ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// Asked to stop.
    Stopped,
    /// The driver switched to this rate.
    RateChanged(u32),
}

/// Counters shared with the RT thread.
#[derive(Default)]
pub struct RtShared {
    /// Stop request.
    pub stop: AtomicBool,
    /// 0 = not attempted, 1 = ok, 2 + kern_return = failed.
    pub policy: AtomicU64,
    /// Frames processed.
    pub frames: AtomicU64,
    /// Joined the work interval.
    pub joined: AtomicBool,
}

fn rate_ok(r: u32) -> bool {
    (8_000..=384_000).contains(&r)
}

fn apply_policy(shared: &RtShared, period_ns: u64) {
    let st = match set_current_thread_time_constraint(TimeConstraint::for_period(period_ns)) {
        Ok(()) => 1,
        Err(x32_engine::RtError::Policy(k)) => 2 + k as u32 as u64,
        Err(_) => 2,
    };
    shared.policy.store(st, Relaxed);
}

/// The RT loop of a driver session (see the module docs).
pub fn rt_loop(
    mut link: DaemonLink,
    mut console: Console,
    mut router: HostRouter,
    shared: Arc<RtShared>,
    rt: bool,
    wi: Option<Arc<WorkInterval>>,
) -> (DaemonLink, Console, HostRouter, Exit) {
    let fs = console.sample_rate();
    let block = console.block() as u64;
    let membership = wi
        .as_ref()
        .and_then(|w| WorkgroupMembership::join(w.raw()).ok());
    shared.joined.store(membership.is_some(), Relaxed);
    let mut policy_frames = 0u64;
    let exit = loop {
        if shared.stop.load(Relaxed) {
            break Exit::Stopped;
        }
        // alive for the driver only once this epoch's output exists (X067): a heartbeat
        // before the first next_block of an epoch made the driver count its reads until then
        // as underruns (the 2 at every session start)
        if link.in_current_epoch() {
            link.heartbeat();
        }
        link.wait(WAIT_TIMEOUT);
        let h = link.header();
        let rate = h.sample_rate.load(Relaxed);
        if rate_ok(rate) && rate != fs {
            break Exit::RateChanged(rate);
        }
        let buf = match h.input_frames.load(Relaxed) as u64 {
            0 => 512,
            n => n.max(block),
        };
        let period_ns = buf * 1_000_000_000 / fs as u64;
        if rt && buf != policy_frames {
            // one syscall per driver buffer-size change
            policy_frames = buf;
            apply_policy(&shared, period_ns);
        }
        let interval = membership.is_some()
            && wi.as_ref().is_some_and(|w| {
                let t0 = x32_shm::clock::now_ticks();
                let dl = crate::workgroup::interval_deadline_ns(period_ns);
                w.start(t0, t0 + x32_shm::clock::ns_to_ticks(dl))
            });
        router.poll();
        let n = service(&mut link, &mut console, &mut router);
        if interval {
            if let Some(w) = &wi {
                w.finish();
            }
        }
        if n > 0 {
            shared.frames.fetch_add(n as u64, Relaxed);
        }
    };
    drop(membership);
    (link, console, router, exit)
}

type Log<'a> = &'a mut dyn FnMut(&str);

type RtResult = (DaemonLink, Console, HostRouter, Exit);

struct Session {
    shared: Arc<RtShared>,
    handle: JoinHandle<RtResult>,
    watch: Segment,
    stats: x32_engine::StatsHandle,
    rate: u32,
}

#[allow(clippy::too_many_arguments)] // the session's parts, all owned by the caller
fn start_session(
    opts: &AudioOptions,
    link: DaemonLink,
    watch: Segment,
    rate: u32,
    wi: &Option<Arc<WorkInterval>>,
    hostio: &mut HostIo,
    host: Option<&ConsoleHost>,
    log: Log<'_>,
) -> Result<Session, String> {
    let t0 = Instant::now();
    let mut console = opts.build_console(rate, wi.as_deref())?;
    if let Some(h) = host {
        if let Err(e) = h.attach(&mut console) {
            log(&format!("audio: {e}"));
        }
    }
    // the recall (store state, routing table) lands during the warm-up
    console.warm_up(WARM_UP_CYCLES);
    log(&format!(
        "audio: console built in {:.0} ms: {rate} Hz, block {}, {} workers{}",
        t0.elapsed().as_secs_f64() * 1e3,
        console.block(),
        console.engine().num_workers(),
        if wi.is_some() {
            " in the work interval"
        } else {
            ""
        }
    ));
    let burst = match link.header().input_frames.load(Relaxed) as usize {
        0 => 512,
        n => n,
    };
    let (router, errors) = hostio.attach(rate, console.block(), burst, console.topology());
    log(&format!("audio: {}", hostio.summary()));
    for e in errors {
        log(&format!("audio: {e}"));
    }
    let stats = console.stats();
    let shared = Arc::new(RtShared::default());
    let (rt, wi2, sh) = (opts.rt, wi.clone(), shared.clone());
    let handle = std::thread::Builder::new()
        .name("x32-audio-rt".into())
        .spawn(move || rt_loop(link, console, router, sh, rt, wi2))
        .map_err(|e| format!("spawn RT thread: {e}"))?;
    Ok(Session {
        shared,
        handle,
        watch,
        stats,
        rate,
    })
}

/// Driver mode, control side (see the module docs): attach / retry, rate changes, segment
/// currency, status. Call [`poll`](Self::poll) from the daemon's main loop.
pub struct DriverService {
    opts: AudioOptions,
    host: Option<ConsoleHost>,
    wi: Option<Arc<WorkInterval>>,
    session: Option<Session>,
    last_err: String,
    message: String,
    retry_at: Instant,
    last_status: Instant,
    last_frames: u64,
    frames_before: u64,
}

impl DriverService {
    /// A service for `opts` (creates the audio work interval); each session's console follows
    /// `host`'s store and routing.
    pub fn new(opts: &AudioOptions, host: Option<ConsoleHost>) -> Self {
        x32_shm::clock::init();
        let wi = if opts.rt {
            WorkInterval::create("x32-sim audio").map(Arc::new)
        } else {
            None
        };
        Self {
            opts: opts.clone(),
            host,
            wi,
            session: None,
            last_err: String::new(),
            message: "audio: starting".into(),
            retry_at: Instant::now(),
            last_status: Instant::now(),
            last_frames: 0,
            frames_before: 0,
        }
    }

    fn note(&mut self, m: String, log: Log<'_>) {
        log(&m);
        self.message = m;
    }

    /// One control step (non-blocking apart from session start/stop).
    pub fn poll(&mut self, hostio: &mut HostIo, log: Log<'_>) {
        match self.session.take() {
            None => {
                if Instant::now() < self.retry_at {
                    return;
                }
                let name = self.opts.shm_name.clone();
                let opened = Segment::open(&name, &OpenOptions::default()).and_then(|w| {
                    // quiet: the driver stays in loopback while the console is built; the
                    // RT loop's first heartbeat comes with its first output (X067)
                    DaemonLink::attach_quiet(&name, &OpenOptions::default(), WakeMode::Auto)
                        .map(|l| (w, l))
                });
                match opened {
                    Ok((watch, link)) => {
                        let rate = match link.header().sample_rate.load(Relaxed) {
                            r if rate_ok(r) => r,
                            _ => 48_000,
                        };
                        let m = format!(
                            "audio: attached {name} ({rate} Hz, input delay {} frames, wake {:?})",
                            link.input_delay_frames(),
                            link.mechanism()
                        );
                        self.note(m, log);
                        self.last_err.clear();
                        let host = self.host.as_ref();
                        match start_session(
                            &self.opts, link, watch, rate, &self.wi, hostio, host, log,
                        ) {
                            Ok(s) => self.session = Some(s),
                            Err(e) => {
                                hostio.detach();
                                self.note(format!("audio: {e}"), log);
                                self.retry_at = Instant::now() + RETRY;
                            }
                        }
                    }
                    Err(e) => {
                        let m = format!("audio: no driver segment {name} ({e:?}); retrying");
                        if m != self.last_err {
                            self.last_err = m.clone();
                            self.note(m, log);
                        }
                        self.retry_at = Instant::now() + RETRY;
                    }
                }
            }
            Some(s) => {
                if s.handle.is_finished() {
                    self.frames_before += s.shared.frames.load(Relaxed);
                    let Session { handle, watch, .. } = s;
                    let mut joined = handle.join();
                    hostio.detach();
                    if let (Ok((_, old, _, _)), Some(h)) = (&mut joined, &self.host) {
                        h.detach(old);
                    }
                    match joined {
                        Ok((link, _old, _router, Exit::RateChanged(r))) => {
                            self.note(
                                format!("audio: driver rate changed to {r} Hz, rebuilding"),
                                log,
                            );
                            let host = self.host.as_ref();
                            match start_session(
                                &self.opts, link, watch, r, &self.wi, hostio, host, log,
                            ) {
                                Ok(s) => self.session = Some(s),
                                Err(e) => self.note(format!("audio: {e}"), log),
                            }
                        }
                        Ok((_, _, _, Exit::Stopped)) => self.note("audio: detached".into(), log),
                        Err(_) => self.note("audio: RT thread panicked".into(), log),
                    }
                    return;
                }
                if !s.watch.is_current() {
                    self.note("audio: driver segment replaced; reattaching".into(), log);
                    self.stop_session(s, hostio);
                    return;
                }
                if self.last_status.elapsed() >= self.opts.status_every {
                    let f = s.shared.frames.load(Relaxed);
                    let st = s.stats.snapshot();
                    log(&format!(
                        "audio: {} frames (+{}), cycle avg {:.1} us max {:.1} us, load {:.1}% \
                         (peak {:.1}%), workers {}, policy {}, workgroup {}; {}",
                        f,
                        f - self.last_frames,
                        st.avg_cycle_ns as f64 / 1e3,
                        st.max_cycle_ns as f64 / 1e3,
                        st.avg_load_pct(),
                        st.peak_load_pct(),
                        s.stats.active_workers(),
                        s.shared.policy.load(Relaxed),
                        s.shared.joined.load(Relaxed),
                        hostio.status_line()
                    ));
                    self.last_frames = f;
                    self.last_status = Instant::now();
                    s.stats.reset_peak();
                }
                self.session = Some(s);
            }
        }
    }

    fn stop_session(&mut self, s: Session, hostio: &mut HostIo) {
        self.frames_before += s.shared.frames.load(Relaxed);
        s.shared.stop.store(true, Relaxed);
        // dropping the link: the driver falls back to loopback
        if let (Ok((_, mut old, _, _)), Some(h)) = (s.handle.join(), &self.host) {
            h.detach(&mut old);
        }
        hostio.detach();
    }

    /// Stop the session, if any.
    pub fn shutdown(&mut self, hostio: &mut HostIo) {
        if let Some(s) = self.session.take() {
            self.stop_session(s, hostio);
        }
    }

    /// Machine-readable state.
    /// The attached session's engine statistics (X061 `cycles`).
    pub fn stats(&self) -> Option<x32_engine::StatsHandle> {
        self.session.as_ref().map(|s| s.stats.clone())
    }

    pub fn report(&self, hostio: &HostIo) -> AudioReport {
        let mut r = AudioReport {
            mode: "driver".into(),
            block: self.opts.block,
            frames: self.frames_before,
            message: self.message.clone(),
            ..AudioReport::default()
        };
        if let Some(s) = &self.session {
            let st = s.stats.snapshot();
            r.attached = true;
            r.rate = s.rate;
            r.frames += s.shared.frames.load(Relaxed);
            r.load_pct = st.avg_load_pct();
            r.peak_load_pct = st.peak_load_pct();
            r.avg_cycle_us = st.avg_cycle_ns as f64 / 1e3;
            r.max_cycle_us = st.max_cycle_ns as f64 / 1e3;
            let ring = s.watch.status();
            r.xruns = u64::from(ring.from_daemon.underruns) + u64::from(ring.to_daemon.overruns);
            r.bridges = hostio.reports();
        }
        r
    }
}

/// Result of a dummy-clock run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DummyReport {
    /// Cycles run.
    pub cycles: u64,
    /// Cycles whose processing exceeded the period.
    pub over_period: u64,
    /// Deadlines the loop started late for (woke after the next deadline had passed).
    pub late_starts: u64,
    /// Longest cycle (ns).
    pub max_cycle_ns: u64,
    /// Mean cycle (ns).
    pub avg_cycle_ns: u64,
    /// Period (ns).
    pub period_ns: u64,
    /// Peak absolute card-out 1 sample seen.
    pub card_out_peak: f32,
}

/// Dummy-clock mode, control side: the RT thread runs `cycles` cycles (or until `stop`) paced
/// by an internal timer and feeds the host bridges ([`HostIo::attach`]).
pub struct DummyService {
    handle: Option<JoinHandle<(DummyReport, HostRouter, Console)>>,
    host: Option<ConsoleHost>,
    stats: x32_engine::StatsHandle,
    rate: u32,
    block: usize,
    result: Option<DummyReport>,
}

impl DummyService {
    /// Build the console (following `host`'s store and routing), attach the host outputs and
    /// start the RT thread.
    pub fn start(
        opts: &AudioOptions,
        cycles: Option<u64>,
        stop: Arc<AtomicBool>,
        hostio: &mut HostIo,
        host: Option<ConsoleHost>,
    ) -> Self {
        let (handle, stats) = spawn_dummy(opts, cycles, stop, hostio, host.as_ref());
        Self {
            handle: Some(handle),
            host,
            stats,
            rate: opts.dummy_rate,
            block: opts.block,
            result: None,
        }
    }

    /// Whether the RT thread has finished (then detaches the host outputs).
    pub fn poll(&mut self, hostio: &mut HostIo) -> bool {
        if self.handle.as_ref().is_some_and(|h| h.is_finished()) {
            self.join(hostio);
        }
        self.handle.is_none()
    }

    fn join(&mut self, hostio: &mut HostIo) {
        if let Some(h) = self.handle.take() {
            let (r, router, mut console) = h.join().expect("RT thread");
            drop(router);
            if let Some(host) = &self.host {
                host.detach(&mut console);
            }
            hostio.detach();
            self.result = Some(r);
        }
    }

    /// Wait for the RT thread (stop it first) and return its report.
    pub fn finish(mut self, hostio: &mut HostIo) -> DummyReport {
        self.join(hostio);
        self.result.expect("dummy report")
    }

    /// Machine-readable state.
    /// The engine statistics (X061 `cycles`).
    pub fn stats(&self) -> x32_engine::StatsHandle {
        self.stats.clone()
    }

    pub fn report(&self, hostio: &HostIo) -> AudioReport {
        let st = self.stats.snapshot();
        AudioReport {
            mode: "dummy".into(),
            attached: self.handle.is_some(),
            rate: self.rate,
            block: self.block,
            frames: st.cycles * self.block as u64,
            load_pct: st.avg_load_pct(),
            peak_load_pct: st.peak_load_pct(),
            avg_cycle_us: st.avg_cycle_ns as f64 / 1e3,
            max_cycle_us: st.max_cycle_ns as f64 / 1e3,
            xruns: 0,
            bridges: hostio.reports(),
            message: format!("audio: dummy clock {} Hz, block {}", self.rate, self.block),
        }
    }
}

/// Dummy-clock mode: run `cycles` cycles (or until `stop`) paced by an internal timer on an RT
/// thread, feeding `hostio`'s bridges. Returns its report.
#[cfg(test)]
pub fn run_dummy(
    opts: &AudioOptions,
    cycles: Option<u64>,
    stop: Arc<AtomicBool>,
    hostio: &mut HostIo,
) -> DummyReport {
    DummyService::start(opts, cycles, stop, hostio, None).finish(hostio)
}

fn spawn_dummy(
    opts: &AudioOptions,
    cycles: Option<u64>,
    stop: Arc<AtomicBool>,
    hostio: &mut HostIo,
    host: Option<&ConsoleHost>,
) -> (
    JoinHandle<(DummyReport, HostRouter, Console)>,
    x32_engine::StatsHandle,
) {
    x32_shm::clock::init();
    let wi = if opts.rt {
        WorkInterval::create("x32-sim audio").map(Arc::new)
    } else {
        None
    };
    let rate = opts.dummy_rate;
    let mut console = opts
        .build_console(rate, wi.as_deref())
        .expect("console builds");
    if let Some(h) = host {
        if let Err(e) = h.attach(&mut console) {
            eprintln!("audio: {e}");
        }
    }
    console.warm_up(WARM_UP_CYCLES);
    let tone = opts.dummy_tone;
    let (mut router, _errors) =
        hostio.attach(rate, console.block(), console.block(), console.topology());
    let stats = console.stats();
    let rt = opts.rt;
    let handle = std::thread::Builder::new()
        .name("x32-audio-rt".into())
        .spawn(move || {
            let block = console.block();
            let period_ns = (block as u64 * 1_000_000_000) / rate as u64;
            let shared = RtShared::default();
            if rt {
                apply_policy(&shared, period_ns);
            }
            let membership = wi
                .as_ref()
                .and_then(|w| WorkgroupMembership::join(w.raw()).ok());
            let ticks = x32_shm::clock::ns_to_ticks(period_ns);
            let w = 2.0 * std::f32::consts::PI * 1000.0 / rate as f32;
            let mut r = DummyReport {
                cycles: 0,
                over_period: 0,
                late_starts: 0,
                max_cycle_ns: 0,
                avg_cycle_ns: 0,
                period_ns,
                card_out_peak: 0.0,
            };
            let mut total = 0u64;
            let mut next = x32_shm::clock::now_ticks() + ticks;
            let mut phase = 0u64;
            while !stop.load(Relaxed) && cycles.is_none_or(|n| r.cycles < n) {
                let interval = membership.is_some()
                    && wi
                        .as_ref()
                        .is_some_and(|w| w.start(x32_shm::clock::now_ticks(), next));
                router.poll();
                let mut peak = r.card_out_peak;
                let dt = console.cycle(
                    |ch, b| {
                        if ch < 32 && tone & (1 << ch) != 0 {
                            for (i, x) in b.iter_mut().enumerate() {
                                *x = 0.1 * (w * (phase + i as u64) as f32).sin();
                            }
                        } else {
                            b.fill(0.0);
                        }
                    },
                    |ch, b| {
                        if ch == 0 {
                            peak = b.iter().fold(peak, |m, x| m.max(x.abs()));
                        }
                    },
                );
                if interval {
                    if let Some(w) = &wi {
                        w.finish();
                    }
                }
                router.push_block(block, |p| console.port(p));
                router.end_burst(x32_hostio::host_time_ns(), block);
                phase = (phase + block as u64) % rate as u64;
                r.card_out_peak = peak;
                let ns = dt.as_nanos() as u64;
                r.cycles += 1;
                total += ns;
                r.max_cycle_ns = r.max_cycle_ns.max(ns);
                r.over_period += (ns > period_ns) as u64;
                // wait for the next deadline
                let now = x32_shm::clock::now_ticks();
                if now > next {
                    r.late_starts += 1;
                    next = now + ticks;
                } else {
                    let rest = x32_shm::clock::ticks_to_ns(next - now);
                    if rest > 300_000 {
                        std::thread::sleep(Duration::from_nanos(rest - 200_000));
                    }
                    while x32_shm::clock::now_ticks() < next {
                        std::hint::spin_loop();
                    }
                    next += ticks;
                }
            }
            drop(membership);
            r.avg_cycle_ns = total / r.cycles.max(1);
            (r, router, console)
        })
        .expect("spawn RT thread");
    (handle, stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hostio::{DeviceFactory, HostIoSetting};
    use std::sync::atomic::AtomicU32;
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering::SeqCst;
    use std::sync::Mutex;
    use x32_hostio::{BridgeConsumer, FeedSet, HostIoConfig, Route};
    use x32_shm::sim::DriverSim;
    use x32_shm::CHANNELS;
    use x32_sim::console_host::ConsoleHost;
    pub use x32_sim::session::{service, WARM_UP_CYCLES};

    fn no_router() -> HostRouter {
        x32_hostio::router(FeedSet::default(), 64).1
    }

    /// Simulated host device: renders its consumer on the host clock in a thread (never a real
    /// device) and records the peak of each bridged channel.
    struct FakeDevice {
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }
    impl Drop for FakeDevice {
        fn drop(&mut self) {
            self.stop.store(true, Relaxed);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    type Peaks = Arc<Mutex<Vec<(String, Arc<Vec<AtomicU32>>)>>>;

    fn fake_devices() -> (DeviceFactory, Peaks) {
        let peaks: Peaks = Arc::default();
        let pk = peaks.clone();
        let f = DeviceFactory(Arc::new(
            move |dev: &str, ch: &[u16], mut c: BridgeConsumer| {
                let p: Arc<Vec<AtomicU32>> =
                    Arc::new(ch.iter().map(|_| AtomicU32::new(0)).collect());
                pk.lock().unwrap().push((dev.to_string(), p.clone()));
                let stop = Arc::new(AtomicBool::new(false));
                let st = stop.clone();
                let thread = std::thread::spawn(move || {
                    c.configure(48_000.0, 128);
                    c.start();
                    let period = Duration::from_secs_f64(128.0 / 48_000.0);
                    let mut next = Instant::now();
                    while !st.load(Relaxed) {
                        next += period;
                        if let Some(d) = next.checked_duration_since(Instant::now()) {
                            std::thread::sleep(d);
                        }
                        c.render(128, x32_hostio::host_time_ns(), |_, s| {
                            for (i, x) in s.iter().enumerate() {
                                let old = f32::from_bits(p[i].load(Relaxed));
                                if x.abs() > old {
                                    p[i].store(x.abs().to_bits(), Relaxed);
                                }
                            }
                        });
                    }
                    c.stop();
                });
                Box::new(FakeDevice {
                    stop,
                    thread: Some(thread),
                }) as Box<dyn std::any::Any + Send>
            },
        ));
        (f, peaks)
    }

    fn routes(lines: &[&str]) -> HostIoSetting {
        HostIoSetting::File(
            "/test/hostio.toml".into(),
            HostIoConfig {
                routes: lines.iter().map(|l| Route::parse(l).unwrap()).collect(),
                ..HostIoConfig::default()
            },
        )
    }

    fn peak(p: &Peaks, dev: usize, ch: usize) -> f32 {
        f32::from_bits(p.lock().unwrap()[dev].1[ch].load(Relaxed))
    }

    struct TmpName(String);
    impl TmpName {
        fn new() -> Self {
            static N: AtomicUsize = AtomicUsize::new(0);
            let n = format!("/x32t.{}.{}", std::process::id(), N.fetch_add(1, SeqCst));
            let _ = Segment::unlink(&n);
            Self(n)
        }
    }
    impl Drop for TmpName {
        fn drop(&mut self) {
            let _ = Segment::unlink(&self.0);
        }
    }

    fn opts() -> AudioOptions {
        AudioOptions {
            workers: Some(2),
            rt: false,
            ..AudioOptions::default()
        }
    }

    fn sig(c: usize, s: i64) -> f32 {
        ((s * 7 + c as i64 * 131) % 1000) as f32 / 1000.0 - 0.5
    }

    /// Generous bound for conditions a loaded machine (parallel builds) can delay (X064).
    const WAIT: Duration = Duration::from_secs(30);

    /// Run the driver service's control loop (as the daemon's main loop does) until `cond`
    /// holds, failing after [`WAIT`] with `what` and the last report.
    fn poll_until(
        svc: &mut DriverService,
        hostio: &mut HostIo,
        what: &str,
        mut cond: impl FnMut(&AudioReport, &HostIo) -> bool,
    ) -> AudioReport {
        let mut log = |_: &str| {};
        let end = Instant::now() + WAIT;
        loop {
            svc.poll(hostio, &mut log);
            hostio.tick();
            let rep = svc.report(hostio);
            if cond(&rep, hostio) {
                return rep;
            }
            assert!(
                Instant::now() < end,
                "timed out waiting for {what}: {rep:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// DAW plays into the driver -> daemon service -> console (unity skeleton) -> driver input:
    /// card out n == card in n, delayed by the driver's input delay.
    #[test]
    fn driver_ring_unity_passthrough() {
        const BUF: usize = 128;
        let name = TmpName::new();
        let create = OpenOptions {
            create: true,
            ..Default::default()
        };
        let drv = DriverSim::new(Segment::open(&name.0, &create).unwrap(), 48_000);
        let mut link =
            DaemonLink::attach(&name.0, &OpenOptions::default(), WakeMode::Auto).unwrap();
        let mut console = Console::placeholder(opts().console_config(48_000, None)).unwrap();
        let mut router = no_router();
        drv.begin_epoch(48_000);
        // the epoch's wake: the daemon adopts it before the first IO cycle (the driver then
        // relies on it from the first read, X069)
        service(&mut link, &mut console, &mut router);
        let delay = drv.segment().header().input_delay_frames as i64;
        let mut io = vec![0.0f32; BUF * CHANNELS];
        let (mut checked, mut bad, mut processed) = (0, 0, 0);
        for k in 0..200i64 {
            let now = k * BUF as i64;
            // HAL cycle: ReadInput(now - BUF), WriteMix(now + BUF), then the daemon runs.
            let ti = now - BUF as i64;
            // refreshed right before the read: the driver's liveness check is wall-clock
            // (100 ms), and a slow machine can spend longer than that in the cycles below
            link.heartbeat();
            drv.read_input(ti, &mut io, BUF, CHANNELS);
            for f in 0..BUF {
                let src = ti + f as i64 - delay;
                if src < BUF as i64 {
                    continue;
                }
                checked += 1;
                bad += (0..CHANNELS).any(|c| (io[f * CHANNELS + c] - sig(c, src)).abs() > 1e-6)
                    as usize;
            }
            let to = now + BUF as i64;
            for f in 0..BUF {
                for c in 0..CHANNELS {
                    io[f * CHANNELS + c] = sig(c, to + f as i64);
                }
            }
            drv.write_output(to, &io, BUF, CHANNELS);
            link.heartbeat();
            processed += service(&mut link, &mut console, &mut router);
        }
        assert!(checked > 10_000, "{checked}");
        assert_eq!(bad, 0);
        assert!(processed >= 199 * BUF);
        assert_eq!(link.stats().underruns, 0);
        assert_eq!(console.stats().snapshot().cycles as usize, processed / 64);
    }

    #[test]
    fn rt_loop_follows_driver_and_stops() {
        let name = TmpName::new();
        let create = OpenOptions {
            create: true,
            ..Default::default()
        };
        let drv = DriverSim::new(Segment::open(&name.0, &create).unwrap(), 48_000);
        let link = DaemonLink::attach(&name.0, &OpenOptions::default(), WakeMode::Auto).unwrap();
        let console = Console::placeholder(opts().console_config(48_000, None)).unwrap();
        let shared = Arc::new(RtShared::default());
        let sh = shared.clone();
        let h = std::thread::spawn(move || rt_loop(link, console, no_router(), sh, false, None));
        let silence = vec![0.0f32; 256 * CHANNELS];
        // one block at a time, each once the loop has taken the previous one: on a loaded
        // machine a burst could leave it more than MAX_LAG_FRAMES behind (it would then skip
        // ahead, as it must), X064
        let deadline = Instant::now() + WAIT;
        for k in 0..20 {
            drv.write_output(k * 256, &silence, 256, CHANNELS);
            while shared.frames.load(Relaxed) < (k as u64 + 1) * 256 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        assert_eq!(shared.frames.load(Relaxed), 20 * 256);
        // rate change -> exit with the new rate
        drv.begin_epoch(44_100);
        let (_link, _c, _r, exit) = h.join().unwrap();
        assert_eq!(exit, Exit::RateChanged(44_100));
    }

    #[test]
    fn dummy_clock_runs_paced_cycles() {
        let o = opts();
        let t0 = Instant::now();
        let mut hostio = HostIo::new(HostIoSetting::Off, None);
        let r = run_dummy(&o, Some(150), Arc::new(AtomicBool::new(false)), &mut hostio);
        assert!(!hostio.is_attached());
        let el = t0.elapsed();
        assert_eq!(r.cycles, 150);
        assert_eq!(r.period_ns, 1_333_333);
        // 150 periods = 200 ms (+ console build/warm-up)
        assert!(el >= Duration::from_millis(195), "{el:?}");
        assert!(r.card_out_peak > 0.09 && r.card_out_peak <= 0.1001, "{r:?}");
        assert!(r.avg_cycle_ns > 0 && r.max_cycle_ns >= r.avg_cycle_ns);
    }

    /// Dummy clock -> card in 1-2 tone (-20 dBFS) -> card out 1-2 -> router -> bridge ->
    /// simulated device: the tone arrives; an unproduced tap (cr) stays silent.
    #[test]
    fn dummy_clock_feeds_host_bridges() {
        let (f, peaks) = fake_devices();
        let mut hostio = HostIo::new(
            routes(&[r#"card/1-2 -> "Fake" 1/2"#, r#"cr.L -> "Fake" 3"#]),
            Some(f),
        );
        let stop = Arc::new(AtomicBool::new(false));
        let svc = DummyService::start(&opts(), Some(400), stop, &mut hostio, None);
        assert!(hostio.is_attached());
        let rep = svc.report(&hostio);
        assert_eq!(rep.mode, "dummy");
        assert_eq!(rep.bridges.len(), 1);
        assert_eq!(rep.bridges[0].taps, vec!["card/1", "card/2", "cr.L"]);
        let r = svc.finish(&mut hostio);
        assert_eq!(r.cycles, 400);
        assert!(!hostio.is_attached());
        for ch in 0..2 {
            let p = peak(&peaks, 0, ch);
            // 0.1 tone; generous upper bound: under test-parallel load an underrun/re-prime
            // step can ring through the sinc resampler
            assert!((0.09..=0.13).contains(&p), "ch {ch}: peak {p}");
        }
        assert_eq!(peak(&peaks, 0, 2), 0.0);
    }

    /// X056 reference A/B in a dummy-clock session: with the reference on, `cr` carries the
    /// reference clip (L 0.3, R -0.2) while card out 1 / 2 keep the -20 dBFS test tone.
    #[test]
    fn dummy_clock_reference_replaces_only_cr() {
        let (f, peaks) = fake_devices();
        let mut hostio = HostIo::new(
            routes(&[r#"card/1-2 -> "Fake" 1/2"#, r#"cr -> "Fake" 3/4"#]),
            Some(f),
        );
        let mut refc = x32_hostio::ReferenceControl::new();
        refc.load(x32_hostio::Clip::new(
            vec![0.3; 4800],
            vec![-0.2; 4800],
            48_000,
        ));
        refc.set_on(true);
        hostio.set_reference(Some(refc.deck().clone()));
        let stop = Arc::new(AtomicBool::new(false));
        let svc = DummyService::start(&opts(), Some(400), stop, &mut hostio, None);
        assert_eq!(refc.deck().players(), 1);
        svc.finish(&mut hostio);
        assert_eq!(refc.deck().players(), 0, "player dropped with the session");
        for ch in 0..2 {
            let p = peak(&peaks, 0, ch);
            assert!((0.09..=0.13).contains(&p), "card {ch}: peak {p}");
        }
        // a step into a constant through the sinc resampler may ring a little
        let (l, r) = (peak(&peaks, 0, 2), peak(&peaks, 0, 3));
        assert!((0.29..=0.36).contains(&l), "cr.L {l}");
        assert!((0.19..=0.25).contains(&r), "cr.R {r}");
    }

    /// X025 end to end in dummy-clock mode: the daemon's console host (power-on store + Rivers,
    /// virtual soundcheck on) drives the dummy console; the test tone on card in 28 reaches ch 24
    /// "MD" (whose source AES50-B 28 was recorded on card out 28) and so P16 14 on a simulated
    /// host device, while P16 15 (ch 23, card in 23: no tone) stays silent.
    #[test]
    fn dummy_clock_rivers_virtual_soundcheck_reaches_host_output() {
        let mut store = x32_model::power_on();
        let prep = ConsoleHost::prepare(&mut store);
        let rivers =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/Rivers.scn");
        crate::osc::load_scene_file(&store, &rivers).unwrap();
        let host = prep.start(Arc::new(store), true);
        let (f, peaks) = fake_devices();
        let mut hostio = HostIo::new(routes(&[r#"p16/14-15 -> "Fake" 1/2"#]), Some(f));
        let o = AudioOptions {
            dummy_tone: 1 << 27,
            ..opts()
        };
        let stop = Arc::new(AtomicBool::new(false));
        let svc = DummyService::start(&o, Some(400), stop, &mut hostio, Some(host.clone()));
        assert!(host.report().attached);
        let r = svc.finish(&mut hostio);
        assert_eq!(r.cycles, 400);
        assert_eq!(
            r.card_out_peak, 0.0,
            "card out 1 = AES50-B 1 (stage box), not the DAW"
        );
        let p = peak(&peaks, 0, 0);
        // real strip processing (X035): ch 24's compressor (Rivers: on, -35 dB, 3:1) pulls the
        // -20 dBFS tone down
        assert!((0.03..0.095).contains(&p), "P16 14: peak {p}");
        assert_eq!(peak(&peaks, 0, 1), 0.0, "P16 15");
        let rep = host.report();
        assert!(!rep.attached, "detached after the run");
        assert_eq!((rep.switch.as_str(), rep.virtual_soundcheck), ("REC", true));
    }

    /// A running driver session is reconfigured live (no session restart): the RT thread adopts
    /// the new feed set, the new device gets audio, the old device output is stopped.
    #[test]
    fn driver_session_reconfigures_host_outputs_live() {
        let name = TmpName::new();
        let create = OpenOptions {
            create: true,
            ..Default::default()
        };
        let drv = DriverSim::new(Segment::open(&name.0, &create).unwrap(), 48_000);
        drv.begin_epoch(48_000);
        let (f, peaks) = fake_devices();
        let mut hostio = HostIo::new(routes(&[r#"card/31-32 -> "A" 1/2"#]), Some(f));
        let mut svc = DriverService::new(
            &AudioOptions {
                shm_name: name.0.clone(),
                ..opts()
            },
            None,
        );
        // DAW side: plays 0.5 on card 31 and -0.25 on card 32, 256-frame cycles in real time
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        let daw = std::thread::spawn(move || {
            let mut io = vec![0.0f32; 256 * CHANNELS];
            for f in 0..256 {
                io[f * CHANNELS + 30] = 0.5;
                io[f * CHANNELS + 31] = -0.25;
            }
            let mut k = 0i64;
            let t0 = Instant::now();
            while !st.load(Relaxed) {
                drv.write_output(k * 256, &io, 256, CHANNELS);
                k += 1;
                let due = t0 + Duration::from_secs_f64(k as f64 * 256.0 / 48_000.0);
                if let Some(d) = due.checked_duration_since(Instant::now()) {
                    std::thread::sleep(d);
                }
            }
        });
        // DC steps through the sinc resampler: allow its overshoot (< 10 %); wait for the levels
        // (not a fixed time: a loaded machine delays the session start and the bridge's priming)
        let near = |p: f32, v: f32| p >= v * 0.98 && p <= v * 1.1;
        let reached = |dev: usize, ch: usize, v: f32| {
            peaks.lock().unwrap().len() > dev && peak(&peaks, dev, ch) >= v * 0.98
        };
        let rep = poll_until(&mut svc, &mut hostio, "audio on A", |rep, h| {
            rep.attached
                && rep.frames > 0
                && h.applied_generation() == Some(0)
                && reached(0, 0, 0.5)
                && reached(0, 1, 0.25)
        });
        assert!(near(peak(&peaks, 0, 0), 0.5), "{}", peak(&peaks, 0, 0));
        assert!(near(peak(&peaks, 0, 1), 0.25), "{}", peak(&peaks, 0, 1));
        let frames_before = rep.frames;

        // live switch: card 32 -> device B
        let summary = hostio.set(routes(&[r#"card/32 -> "B" 2"#]));
        assert!(summary.contains("card/32 -> \"B\" 2"), "{summary}");
        let rep = poll_until(&mut svc, &mut hostio, "audio on B", |rep, h| {
            h.applied_generation() == Some(1)
                && rep.frames > frames_before
                && rep.bridges.first().is_some_and(|b| b.state == "Running")
                && reached(1, 0, 0.25)
        });
        assert_eq!(
            hostio.applied_generation(),
            Some(1),
            "RT thread adopted the new set"
        );
        assert!(
            rep.attached && rep.frames > frames_before,
            "session kept running"
        );
        assert_eq!(rep.bridges.len(), 1);
        assert_eq!(rep.bridges[0].device, "B");
        assert_eq!(rep.bridges[0].state, "Running", "{rep:?}");
        assert!(near(peak(&peaks, 1, 0), 0.25), "{}", peak(&peaks, 1, 0));
        assert_eq!(
            peaks.lock().unwrap().len(),
            2,
            "no session restart, no re-open of A"
        );

        stop.store(true, Relaxed);
        daw.join().unwrap();
        svc.shutdown(&mut hostio);
        assert!(!hostio.is_attached());
    }

    /// X024: store lines for a unity passthrough console: PLAY routing (card in N -> In N),
    /// ch N <- In N, on, fader "0 dB", no processing (power-on), card out 1-32 <- Out 1-16 + P16
    /// 1-16, whose sources are ch 1-32 at `tap` (`PRE`: after the whole strip chain, before the
    /// fader; `POST`: after the fader), `invert` field `ON` for an inverted path.
    pub(crate) fn unity_lines(tap: &str, invert: bool) -> Vec<String> {
        let inv = if invert { "ON" } else { "OFF" };
        let mut l = vec![
            "/config/routing PLAY".to_string(),
            "/config/routing/PLAY CARD1-8 CARD9-16 CARD17-24 CARD25-32 AUX1-4".into(),
            "/config/routing/CARD OUT1-8 OUT9-16 P161-8 P169-16".into(),
        ];
        for n in 1..=32 {
            l.push(format!("/ch/{n:02}/config \"\" 1 RD {n}"));
            l.push(format!("/ch/{n:02}/mix/fader 0"));
            l.push(format!("/ch/{n:02}/mix/on ON"));
        }
        for n in 1..=16 {
            // output source 26 + k = ch k + 1 (k = 0..31)
            l.push(format!("/outputs/main/{n:02} {} {tap} {inv}", 25 + n));
            l.push(format!("/outputs/p16/{n:02} {} {tap} {inv}", 41 + n));
        }
        l
    }

    /// The daemon's console (X025 host, power-on store + `lines`) for a driver session, built
    /// and warmed up like [`start_session`].
    fn host_console(lines: &[String]) -> (ConsoleHost, Console) {
        let mut store = x32_model::power_on();
        let prep = ConsoleHost::prepare(&mut store);
        for l in lines {
            assert!(store.apply_line(l, x32_model::ORIGIN_LOCAL).is_ok(), "{l}");
        }
        let host = prep.start(Arc::new(store), true);
        let mut console = opts().build_console(48_000, None).unwrap();
        host.attach(&mut console).unwrap();
        console.warm_up(WARM_UP_CYCLES);
        (host, console)
    }

    /// X024 milestone: DAW -> driver ring -> daemon service -> the daemon's console (real X035
    /// strip blocks at their power-on settings: trim 0 dB, low cut / gate / dyn off, EQ flat) with
    /// card in N -> ch N -> Out / P16 N -> card out N -> driver ring -> DAW, all
    /// 32 channels **bit-exact**; the round trip (DAW output -> DAW input) is exactly the
    /// driver's input delay (128 frames = 2.67 ms at 48 kHz), which the driver reports to the
    /// HAL as input latency so the DAW compensates it. The engine block adds nothing: blocks are
    /// processed in place inside that window. The inverted variant proves the path runs
    /// through the routed strips (the driver's own loopback is +1).
    ///
    /// Bit-exact holds for the strip's `PRE` tap (direct out after the strip chain). Through the
    /// fader (`POST`) the gain is that of the fader's "0 dB" step: the X32 fader has 1024 steps
    /// and 0 dB (float 0.75) falls between steps 767 and 768, so step 767 = -0.0098 dB
    /// (x 0.99887), as the console's own step table gives.
    #[test]
    fn driver_ring_unity_strips_bit_exact() {
        // fader law above -10 dB: dB = 40 f - 30, f = step / 1023
        let fader_0db = 10f64.powf((40.0 * 767.0 / 1023.0 - 30.0) / 20.0) as f32;
        for (tap, invert) in [("PRE", false), ("PRE", true), ("POST", false)] {
            const BUF: usize = 256;
            let name = TmpName::new();
            let create = OpenOptions {
                create: true,
                ..Default::default()
            };
            let drv = DriverSim::new(Segment::open(&name.0, &create).unwrap(), 48_000);
            let mut link =
                DaemonLink::attach(&name.0, &OpenOptions::default(), WakeMode::Auto).unwrap();
            let (host, mut console) = host_console(&unity_lines(tap, invert));
            let rep = host.report();
            assert_eq!((rep.switch.as_str(), rep.card_strips), ("PLAY", 32));
            let mut router = no_router();
            // the epoch's wake: the daemon adopts it before the first IO cycle (X069)
            service(&mut link, &mut console, &mut router);
            let delay = drv.segment().header().input_delay_frames as i64;
            assert_eq!(delay, 128);
            let g = if invert { -1.0 } else { 1.0 };
            let post = tap == "POST";
            let mut io = vec![0.0f32; BUF * CHANNELS];
            let (mut checked, mut bad, mut processed) = (0, 0, 0);
            let mut first_bad = None;
            for k in 0..400i64 {
                let now = k * BUF as i64;
                let ti = now - BUF as i64;
                // refreshed right before the read: the driver's liveness check is wall-clock
                // (100 ms), and a slow machine can spend longer than that in the cycles below
                link.heartbeat();
                drv.read_input(ti, &mut io, BUF, CHANNELS);
                for f in 0..BUF {
                    let src = ti + f as i64 - delay;
                    if src < BUF as i64 {
                        continue;
                    }
                    checked += 1;
                    let ok = (0..CHANNELS).all(|c| {
                        let (y, x) = (io[f * CHANNELS + c], g * sig(c, src));
                        if post {
                            (y - fader_0db * x).abs() <= 1e-6
                        } else {
                            y == x
                        }
                    });
                    if !ok && first_bad.is_none() {
                        first_bad = Some((src, io[f * CHANNELS], sig(0, src)));
                    }
                    bad += !ok as usize;
                }
                let to = now + BUF as i64;
                for f in 0..BUF {
                    for c in 0..CHANNELS {
                        io[f * CHANNELS + c] = sig(c, to + f as i64);
                    }
                }
                drv.write_output(to, &io, BUF, CHANNELS);
                link.heartbeat();
                processed += service(&mut link, &mut console, &mut router);
            }
            assert!(checked > 90_000, "{checked}");
            assert_eq!(
                bad, 0,
                "{tap} invert {invert}: first mismatch {first_bad:?}"
            );
            assert!(processed >= 399 * BUF);
            assert_eq!(link.stats().underruns, 0);
            host.detach(&mut console);
        }
    }

    /// X024 milestone, Rivers virtual-soundcheck path in driver mode: a DAW plays 32 tracks
    /// (card in N = 1 kHz at 0.01 N peak) through the driver ring into the daemon's console with
    /// Rivers.scn as saved (`REC`, virtual soundcheck on, so ch N <- card in N), DCAs switched
    /// on (the scene has them off); the FOH mix (main LR -> mtx 1/2 "Tops L/R" -> Out 15/16 ->
    /// local XLR 15/16) and the in-ear click (ch 23 -> P16 15) reach a simulated host device;
    /// card outs still carry the (silent) stage box, never the DAW's own playback. The bridge
    /// reports its latency.
    #[test]
    fn driver_rivers_soundcheck_mix_reaches_host_output() {
        let name = TmpName::new();
        let create = OpenOptions {
            create: true,
            ..Default::default()
        };
        let drv = DriverSim::new(Segment::open(&name.0, &create).unwrap(), 48_000);
        drv.begin_epoch(48_000);
        let mut store = x32_model::power_on();
        let prep = ConsoleHost::prepare(&mut store);
        let rivers =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/Rivers.scn");
        crate::osc::load_scene_file(&store, &rivers).unwrap();
        for d in 1..=8 {
            store
                .apply_line(&format!("/dca/{d} ON"), x32_model::ORIGIN_LOCAL)
                .unwrap();
        }
        let host = prep.start(Arc::new(store), true);
        let (f, peaks) = fake_devices();
        let mut hostio = HostIo::new(
            routes(&[r#"local/15-16 -> "FOH" 1/2"#, r#"p16/15 -> "IEM" 1"#]),
            Some(f),
        );
        let mut svc = DriverService::new(
            &AudioOptions {
                shm_name: name.0.clone(),
                ..opts()
            },
            Some(host.clone()),
        );
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        let card_out_peak = Arc::new(AtomicU32::new(0));
        let cop = card_out_peak.clone();
        let daw = std::thread::spawn(move || {
            let mut io = vec![0.0f32; 256 * CHANNELS];
            let mut back = vec![0.0f32; 256 * CHANNELS];
            let mut k = 0i64;
            let t0 = Instant::now();
            while !st.load(Relaxed) {
                let pure = drv.daemon_weight() >= 1.0;
                drv.read_input((k - 1) * 256, &mut back, 256, CHANNELS);
                // a stalled daemon (loaded machine) makes the driver loop the DAW back itself:
                // only blocks the daemon served alone say what the card outs carry (X064; X069:
                // the driver crossfades from and to loopback)
                if pure && drv.daemon_weight() >= 1.0 {
                    let p = back.iter().fold(0.0f32, |m, x| m.max(x.abs()));
                    cop.fetch_max(p.to_bits(), Relaxed);
                }
                for f in 0..256 {
                    let t = ((k + 1) * 256 + f as i64) as f32 / 48_000.0;
                    let x = (std::f32::consts::TAU * 1000.0 * t).sin();
                    for c in 0..CHANNELS {
                        io[f * CHANNELS + c] = 0.01 * (c + 1) as f32 * x;
                    }
                }
                drv.write_output((k + 1) * 256, &io, 256, CHANNELS);
                k += 1;
                let due = t0 + Duration::from_secs_f64(k as f64 * 256.0 / 48_000.0);
                if let Some(d) = due.checked_duration_since(Instant::now()) {
                    std::thread::sleep(d);
                }
            }
        });
        // until every bridge runs and the mix has reached both devices (slow on a loaded
        // machine: wait on the condition, not a fixed time)
        let heard = |dev: usize, ch: usize| {
            peaks.lock().unwrap().len() > dev && peak(&peaks, dev, ch) > 0.01
        };
        let rep = poll_until(&mut svc, &mut hostio, "FOH + IEM audio", |rep, _| {
            rep.attached
                && rep.frames > 0
                && rep.bridges.len() == 2
                && rep.bridges.iter().all(|b| b.latency_ms.is_some())
                && heard(0, 0)
                && heard(0, 1)
                && heard(1, 0)
        });
        // a little more audio for the card-out (stage box) silence check
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_millis(300) {
            svc.poll(&mut hostio, &mut |_| {});
            hostio.tick();
            std::thread::sleep(Duration::from_millis(10));
        }
        let routing = host.report();
        stop.store(true, Relaxed);
        daw.join().unwrap();
        svc.shutdown(&mut hostio);
        assert!(rep.attached && rep.frames > 0, "{rep:?}");
        assert_eq!(
            (routing.switch.as_str(), routing.soundcheck_strips),
            ("REC", 32)
        );
        let (foh_l, foh_r, iem) = (peak(&peaks, 0, 0), peak(&peaks, 0, 1), peak(&peaks, 1, 0));
        assert!(foh_l > 0.01 && foh_r > 0.01, "FOH {foh_l} {foh_r}");
        assert!(iem > 0.01, "IEM click {iem}");
        assert_eq!(
            f32::from_bits(card_out_peak.load(Relaxed)),
            0.0,
            "card outs carry the stage box, not the DAW"
        );
        for b in &rep.bridges {
            eprintln!("{b:?}");
            let lat = b.latency_ms.expect("bridge running");
            // ring target (burst + device buffer + 5 ms margin) + resampler delay
            assert!(lat > 5.0 && lat < 25.0, "{b:?}");
            eprintln!(
                "bridge {} latency {lat:.2} ms ({} target {:.2} ms)",
                b.device, b.state, b.target_ms
            );
        }
    }
}
