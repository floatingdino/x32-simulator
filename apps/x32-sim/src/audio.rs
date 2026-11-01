//! The daemon's audio service: runs the X32 [`Console`] on a real-time thread, clocked either
//! by the HAL driver through the shared-memory ring ([`run_driver`]) or by an internal timer
//! ([`run_dummy`], for tests and machines without the driver).
//!
//! Driver mode (structure follows wing-sim `audio/driver.rs` @ 957b406):
//! * **control thread** (the caller): attach to `/x32sim.audio.v1` (retry every second while no
//!   driver exists), build the console at the driver's rate, spawn the RT thread, check segment
//!   currency every second, rebuild on a sample-rate change, log a status line.
//! * **`x32-audio-rt`**: time-constraint policy sized to the driver's IO buffer, member of the
//!   daemon's audio work interval (the engine workers join it too). Loop: heartbeat ->
//!   `DaemonLink::wait` (woken by the driver's cycle) -> for every complete engine block the
//!   driver has written ([`service`]): card in 1-32 -> [`Console::cycle`] -> card out 1-32 ->
//!   commit. No allocation, locks, logging or syscalls besides the wait and the interval calls.
//!
//! Dummy-clock mode: the RT thread runs one engine cycle per `block / rate` period from
//! `mach_absolute_time` deadlines (sleeping in between), card in 1-2 carry a -20 dBFS 1 kHz
//! tone, card outs are discarded. Used to exercise the engine with RT policy and workgroup
//! without the driver installed.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use x32_engine::rt::{set_current_thread_time_constraint, TimeConstraint};
use x32_engine::{Console, ConsoleConfig, EngineConfig, WorkgroupMembership};
use x32_shm::{DaemonLink, OpenOptions, Segment, WakeMode};

use crate::workgroup::WorkInterval;

/// RT thread wait timeout before re-checking its flags.
pub const WAIT_TIMEOUT: Duration = Duration::from_millis(10);
/// Attach retry interval.
pub const RETRY: Duration = Duration::from_secs(1);
/// Engine cycles on silence before a session's RT thread starts.
pub const WARM_UP_CYCLES: usize = 32;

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
        }
    }
}

impl AudioOptions {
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

/// Process every complete engine block the driver has made available: card in -> console ->
/// card out -> commit. Partial blocks wait for the next driver cycle. Returns frames processed.
/// RT-safe. The heartbeat is refreshed per block so a long burst never looks like a dead daemon.
#[inline]
pub fn service(link: &mut DaemonLink, console: &mut Console) -> usize {
    let block = console.block();
    let mut done = 0;
    while let Some(b) = link.next_block(block) {
        if b.frames < block {
            break;
        }
        link.heartbeat();
        let l = &*link;
        console.cycle(
            |ch, buf| l.read_input(&b, ch, buf),
            |ch, buf| l.write_output(&b, ch, buf),
        );
        link.commit(&b);
        done += b.frames;
    }
    done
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
    shared: Arc<RtShared>,
    rt: bool,
    wi: Option<Arc<WorkInterval>>,
) -> (DaemonLink, Console, Exit) {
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
        link.heartbeat();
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
                w.start(t0, t0 + x32_shm::clock::ns_to_ticks(period_ns))
            });
        let n = service(&mut link, &mut console);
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
    (link, console, exit)
}

type Log<'a> = &'a mut dyn FnMut(&str);

struct Session {
    shared: Arc<RtShared>,
    handle: JoinHandle<(DaemonLink, Console, Exit)>,
    watch: Segment,
    stats: x32_engine::StatsHandle,
}

fn start_session(
    opts: &AudioOptions,
    link: DaemonLink,
    watch: Segment,
    rate: u32,
    wi: &Option<Arc<WorkInterval>>,
    log: Log<'_>,
) -> Result<Session, String> {
    let t0 = Instant::now();
    let mut console = Console::placeholder(opts.console_config(rate, wi.as_deref()))
        .map_err(|e| format!("building the console: {e}"))?;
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
    let stats = console.stats();
    let shared = Arc::new(RtShared::default());
    let (rt, wi2, sh) = (opts.rt, wi.clone(), shared.clone());
    let handle = std::thread::Builder::new()
        .name("x32-audio-rt".into())
        .spawn(move || rt_loop(link, console, sh, rt, wi2))
        .map_err(|e| format!("spawn RT thread: {e}"))?;
    Ok(Session {
        shared,
        handle,
        watch,
        stats,
    })
}

/// Driver mode: run until `stop` (see the module docs). Logs through `log`.
pub fn run_driver(opts: &AudioOptions, stop: &AtomicBool, log: Log<'_>) {
    x32_shm::clock::init();
    let wi = if opts.rt {
        WorkInterval::create("x32-sim audio").map(Arc::new)
    } else {
        None
    };
    let mut session: Option<Session> = None;
    let mut last_err = String::new();
    let mut last_status = Instant::now();
    let mut last_frames = 0u64;
    while !stop.load(Relaxed) {
        match session.take() {
            None => {
                let name = &opts.shm_name;
                let opened = Segment::open(name, &OpenOptions::default()).and_then(|w| {
                    DaemonLink::attach(name, &OpenOptions::default(), WakeMode::Auto)
                        .map(|l| (w, l))
                });
                match opened {
                    Ok((watch, link)) => {
                        let rate = match link.header().sample_rate.load(Relaxed) {
                            r if rate_ok(r) => r,
                            _ => 48_000,
                        };
                        log(&format!(
                            "audio: attached {name} ({rate} Hz, input delay {} frames, wake {:?})",
                            link.input_delay_frames(),
                            link.mechanism()
                        ));
                        last_err.clear();
                        match start_session(opts, link, watch, rate, &wi, log) {
                            Ok(s) => session = Some(s),
                            Err(e) => log(&format!("audio: {e}")),
                        }
                    }
                    Err(e) => {
                        let m = format!("audio: no driver segment {name} ({e:?}); retrying");
                        if m != last_err {
                            log(&m);
                            last_err = m;
                        }
                        sleep_unless(stop, RETRY);
                    }
                }
            }
            Some(s) => {
                if s.handle.is_finished() {
                    let Session { handle, watch, .. } = s;
                    match handle.join() {
                        Ok((link, _old, Exit::RateChanged(r))) => {
                            log(&format!("audio: driver rate changed to {r} Hz, rebuilding"));
                            match start_session(opts, link, watch, r, &wi, log) {
                                Ok(s) => session = Some(s),
                                Err(e) => log(&format!("audio: {e}")),
                            }
                        }
                        Ok((_, _, Exit::Stopped)) => log("audio: detached"),
                        Err(_) => log("audio: RT thread panicked"),
                    }
                    continue;
                }
                if !s.watch.is_current() {
                    log("audio: driver segment replaced; reattaching");
                    s.shared.stop.store(true, Relaxed);
                    let _ = s.handle.join();
                    continue;
                }
                if last_status.elapsed() >= opts.status_every {
                    let f = s.shared.frames.load(Relaxed);
                    let st = s.stats.snapshot();
                    log(&format!(
                        "audio: {} frames (+{}), cycle avg {:.1} us max {:.1} us, load {:.1}% \
                         (peak {:.1}%), policy {}, workgroup {}",
                        f,
                        f - last_frames,
                        st.avg_cycle_ns as f64 / 1e3,
                        st.max_cycle_ns as f64 / 1e3,
                        st.avg_load_pct(),
                        st.peak_load_pct(),
                        s.shared.policy.load(Relaxed),
                        s.shared.joined.load(Relaxed)
                    ));
                    last_frames = f;
                    last_status = Instant::now();
                    s.stats.reset_peak();
                }
                session = Some(s);
                sleep_unless(stop, Duration::from_millis(50));
            }
        }
    }
    if let Some(s) = session {
        s.shared.stop.store(true, Relaxed);
        let _ = s.handle.join(); // drops the link: the driver falls back to loopback
    }
}

fn sleep_unless(stop: &AtomicBool, d: Duration) {
    let end = Instant::now() + d;
    while !stop.load(Relaxed) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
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

/// Dummy-clock mode: run `cycles` cycles (or until `stop`) paced by an internal timer on an RT
/// thread. Returns its report.
pub fn run_dummy(opts: &AudioOptions, cycles: Option<u64>, stop: Arc<AtomicBool>) -> DummyReport {
    x32_shm::clock::init();
    let wi = if opts.rt {
        WorkInterval::create("x32-sim audio").map(Arc::new)
    } else {
        None
    };
    let rate = opts.dummy_rate;
    let mut console =
        Console::placeholder(opts.console_config(rate, wi.as_deref())).expect("console builds");
    console.warm_up(WARM_UP_CYCLES);
    let rt = opts.rt;
    std::thread::Builder::new()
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
                let mut peak = r.card_out_peak;
                let dt = console.cycle(
                    |ch, b| {
                        if ch < 2 {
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
            r
        })
        .expect("spawn RT thread")
        .join()
        .expect("RT thread")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering::SeqCst;
    use x32_shm::sim::DriverSim;
    use x32_shm::CHANNELS;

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
        drv.begin_epoch(48_000);
        let delay = drv.segment().header().input_delay_frames as i64;
        let mut io = vec![0.0f32; BUF * CHANNELS];
        let (mut checked, mut bad, mut processed) = (0, 0, 0);
        for k in 0..200i64 {
            let now = k * BUF as i64;
            // HAL cycle: ReadInput(now - BUF), WriteMix(now + BUF), then the daemon runs.
            let ti = now - BUF as i64;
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
            processed += service(&mut link, &mut console);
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
        let h = std::thread::spawn(move || rt_loop(link, console, sh, false, None));
        let silence = vec![0.0f32; 256 * CHANNELS];
        for k in 0..20 {
            drv.write_output(k * 256, &silence, 256, CHANNELS);
            std::thread::sleep(Duration::from_millis(2));
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while shared.frames.load(Relaxed) < 20 * 256 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(shared.frames.load(Relaxed), 20 * 256);
        // rate change -> exit with the new rate
        drv.begin_epoch(44_100);
        let (_link, _c, exit) = h.join().unwrap();
        assert_eq!(exit, Exit::RateChanged(44_100));
    }

    #[test]
    fn dummy_clock_runs_paced_cycles() {
        let o = opts();
        let t0 = Instant::now();
        let r = run_dummy(&o, Some(150), Arc::new(AtomicBool::new(false)));
        let el = t0.elapsed();
        assert_eq!(r.cycles, 150);
        assert_eq!(r.period_ns, 1_333_333);
        // 150 periods = 200 ms (+ console build/warm-up)
        assert!(el >= Duration::from_millis(195), "{el:?}");
        assert!(r.card_out_peak > 0.09 && r.card_out_peak <= 0.1001, "{r:?}");
        assert!(r.avg_cycle_ns > 0 && r.max_cycle_ns >= r.avg_cycle_ns);
    }
}
