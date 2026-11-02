//! `x32-soak` (X061, `docs/soak.md`): long-run soak test of the release `x32-sim` daemon in driver
//! mode, with the timing and client load of a live night.
//!
//! The harness plays every part around the daemon, never anything of the user's:
//!
//! * **HAL driver**: a private shared-memory segment (`/x32soak.<pid>`, never the production
//!   `/x32sim.audio.v1`) with `x32_shm::sim::DriverSim` (the Rust port of the driver's ring logic)
//!   driven by a time-constraint thread at real-time pace, one `--buffer` IO cycle per period as
//!   the driver orders it (ReadInput of the DAW's recording, WriteMix of its playback). Program
//!   audio: the real multitrack (`$X32_MULTITRACK` / `fixtures/2025-10-13 (GRACE:ELLY)/`, looped)
//!   or, without it, a synthetic program (noise bursts and tones on card in 1-32).
//!   Every `--io-restart-every-min` the driver restarts its IO with the other buffer size
//!   (`--buffer` / `--buffer-alt`, e.g. 512 / 64, as a DAW buffer-size change does: StopIO, a
//!   pause, a new epoch, StartIO).
//! * **Daemon**: `x32-sim --shm <private> --hostio <run>/hostio.toml --hostio-sim ppm=..,buffer=..
//!   --no-midi --osc-port 0 --osc-bind 127.0.0.1 --state-dir <temp> --fresh --scene <A>` (RT
//!   policy unless `--no-rt`): the host output bridge (X066) feeds two *simulated* devices
//!   (`cr` and card out 31/32, device clock off by `--bridge-ppm`), no audio device is opened,
//!   nothing plays; no port 10023, its own control socket. `--no-bridge`: `--no-hostio`.
//! * **Two X32-Edit clients** over OSC (`/xremote`, `/batchsubscribe` of `/meters/0`): faders,
//!   sends, EQ gains / frequencies, FX parameters, FX type switches; a third socket probes the
//!   query round trip every second.
//! * **Events** over the control socket: scene A / B alternation (`scene-load`) every
//!   `--scene-every-min`, A/B compare toggles, recording on / off (files deleted after each
//!   take), loudness polls.
//! * **Sampling** every `--interval-secs`: xruns (driver underruns / daemon overruns, attributed),
//!   engine cycle p50 / p99 / max (daemon `cycles` histogram), RSS / footprint / fds / threads /
//!   CPU of the daemon (`proc_pidinfo`), OSC latency, meter freshness, the daemon's output lead
//!   (latency growth), the host bridges (state, underruns, drift estimate, latency). CSV +
//!   Markdown summary with the pass / fail verdict ([`x32_render::soak::evaluate`]).
//!
//! Exit status: 0 PASS, 1 FAIL, 2 bad arguments / setup failure. Ctrl-C ends the run early and
//! still writes the summary. macOS only (the driver ring and the daemon's audio path).

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("x32-soak: macOS only (driver ring, daemon audio path)");
    std::process::exit(2);
}

#[cfg(target_os = "macos")]
fn main() {
    std::process::exit(mac::main());
}

#[cfg(target_os = "macos")]
mod mac {
    use std::io::{BufRead, BufReader, Write};
    use std::net::UdpSocket;
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering::Relaxed};
    use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use serde_json::Value;
    use x32_engine::rt::{set_current_thread_time_constraint, TimeConstraint};
    use x32_proto::{Arg, Message};
    use x32_render::perf;
    use x32_render::soak::{self, Hist, Limits, Row, Totals};
    use x32_render::{plan_from_rpp, InputPlan, InputReader, RppMapping};
    use x32_shm::sim::DriverSim;
    use x32_shm::{OpenOptions, Segment, CHANNELS};

    const FS: u32 = 48_000;
    /// Program audio chunk handed from the feeder to the HAL thread (frames).
    const CHUNK: usize = 12_000;
    /// The worst-case scene's FX types per slot (docs/perf.md), restored after a random switch.
    const HEAVY_FX: [&str; 8] = ["ENH2", "ENH", "EXC", "EXC2", "ULC2", "AMP2", "AMP", "DRV"];

    const USAGE: &str = "usage: x32-soak [--minutes M] [--warmup-secs S] [--interval-secs 10] \
[--scene-a PATH] [--scene-b PATH] [--scene-every-min 5] [--ab-every-secs 45] [--fx-every-secs 20] \
[--record-every-min 10] [--record-secs 120] [--loudness-every-secs 5] [--edit-rate 25] \
[--buffer 512] [--buffer-alt 64] [--io-restart-every-min 4] [--block 64] [--workers N] [--no-rt] \
[--bridge-ppm 40] [--bridge-buffer 256] [--no-bridge] [--multitrack RPP|DIR|none] [--start S] \
[--daemon PATH] [--out DIR] [--csv PATH] [--summary PATH] [--title TEXT] [--keep-state] [--quiet] \
[--max-rss-growth-pct 5]";

    static STOP: AtomicBool = AtomicBool::new(false);

    extern "C" fn on_signal(_: libc::c_int) {
        STOP.store(true, Relaxed);
    }

    struct Args {
        minutes: f64,
        warmup_s: f64,
        interval_s: f64,
        scene_a: Option<PathBuf>,
        scene_b: PathBuf,
        scene_every_min: f64,
        ab_every_s: f64,
        fx_every_s: f64,
        record_every_min: f64,
        record_s: f64,
        loud_every_s: f64,
        edit_rate: f64,
        buffer: usize,
        /// IO restarts alternate `buffer` and this (X067).
        buffer_alt: usize,
        /// Minutes between driver IO restarts (0: none).
        restart_every_min: f64,
        /// Host bridge on simulated devices (X067).
        bridge: bool,
        bridge_ppm: f64,
        bridge_buffer: u32,
        block: usize,
        workers: Option<usize>,
        rt: bool,
        multitrack: Option<Option<PathBuf>>,
        start_s: f64,
        daemon: Option<PathBuf>,
        out: Option<PathBuf>,
        csv: Option<PathBuf>,
        summary: Option<PathBuf>,
        title: Option<String>,
        keep_state: bool,
        quiet: bool,
        limits: Limits,
    }

    fn parse() -> Result<Args, String> {
        let mut a = Args {
            minutes: 20.0,
            warmup_s: -1.0,
            interval_s: 10.0,
            scene_a: None,
            scene_b: perf::repo_root().join("fixtures/rivers-reaper.scn"),
            scene_every_min: 5.0,
            ab_every_s: 45.0,
            fx_every_s: 20.0,
            record_every_min: 10.0,
            record_s: 120.0,
            loud_every_s: 5.0,
            edit_rate: 25.0,
            buffer: 512,
            buffer_alt: 64,
            restart_every_min: 4.0,
            bridge: true,
            bridge_ppm: 40.0,
            bridge_buffer: 256,
            block: 64,
            workers: None,
            rt: true,
            multitrack: None,
            start_s: 0.0,
            daemon: None,
            out: None,
            csv: None,
            summary: None,
            title: None,
            keep_state: false,
            quiet: false,
            limits: Limits::default(),
        };
        let mut it = std::env::args().skip(1);
        fn num<T: std::str::FromStr>(f: &str, v: Option<String>) -> Result<T, String> {
            v.as_deref()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| format!("{f} needs a number"))
        }
        fn path(f: &str, v: Option<String>) -> Result<PathBuf, String> {
            v.map(PathBuf::from)
                .ok_or_else(|| format!("{f} needs a path"))
        }
        while let Some(f) = it.next() {
            match f.as_str() {
                "--minutes" => a.minutes = num(&f, it.next())?,
                "--warmup-secs" => a.warmup_s = num(&f, it.next())?,
                "--interval-secs" => a.interval_s = num(&f, it.next())?,
                "--scene-a" => a.scene_a = Some(path(&f, it.next())?),
                "--scene-b" => a.scene_b = path(&f, it.next())?,
                "--scene-every-min" => a.scene_every_min = num(&f, it.next())?,
                "--ab-every-secs" => a.ab_every_s = num(&f, it.next())?,
                "--fx-every-secs" => a.fx_every_s = num(&f, it.next())?,
                "--record-every-min" => a.record_every_min = num(&f, it.next())?,
                "--record-secs" => a.record_s = num(&f, it.next())?,
                "--loudness-every-secs" => a.loud_every_s = num(&f, it.next())?,
                "--edit-rate" => a.edit_rate = num(&f, it.next())?,
                "--buffer" => a.buffer = num(&f, it.next())?,
                "--buffer-alt" => a.buffer_alt = num(&f, it.next())?,
                "--io-restart-every-min" => a.restart_every_min = num(&f, it.next())?,
                "--bridge-ppm" => a.bridge_ppm = num(&f, it.next())?,
                "--bridge-buffer" => a.bridge_buffer = num(&f, it.next())?,
                "--no-bridge" => a.bridge = false,
                "--block" => a.block = num(&f, it.next())?,
                "--workers" => a.workers = Some(num(&f, it.next())?),
                "--no-rt" => a.rt = false,
                "--multitrack" => {
                    let v = it.next().ok_or("--multitrack needs a path or none")?;
                    a.multitrack = Some((v != "none").then(|| v.into()));
                }
                "--start" => a.start_s = num(&f, it.next())?,
                "--daemon" => a.daemon = Some(path(&f, it.next())?),
                "--out" => a.out = Some(path(&f, it.next())?),
                "--csv" => a.csv = Some(path(&f, it.next())?),
                "--summary" => a.summary = Some(path(&f, it.next())?),
                "--title" => a.title = Some(it.next().ok_or("--title needs text")?),
                "--keep-state" => a.keep_state = true,
                "--quiet" => a.quiet = true,
                "--max-rss-growth-pct" => a.limits.max_rss_growth_pct = num(&f, it.next())?,
                "--help" | "-h" => return Err(USAGE.into()),
                _ => return Err(format!("unknown argument {f:?}\n{USAGE}")),
            }
        }
        if !(a.minutes > 0.0 && a.interval_s >= 1.0) {
            return Err("--minutes must be > 0 and --interval-secs >= 1".into());
        }
        for b in [a.buffer, a.buffer_alt] {
            if !(64..=4096).contains(&b) || !b.is_multiple_of(a.block) {
                return Err(
                    "--buffer / --buffer-alt must be 64..4096 and multiples of --block".into(),
                );
            }
        }
        // X067: the daemon's RSS settles in the first minutes; longer runs warm up longer
        // (20 min: 2 min, >= 2.5 h: 15 min). Long runs judge memory on the tail trend anyway.
        if a.warmup_s < 0.0 {
            a.warmup_s = (a.minutes * 60.0 / 10.0).clamp(120.0, 900.0);
        }
        Ok(a)
    }

    // ---- small helpers ----------------------------------------------------------------------

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn unit(&mut self) -> f32 {
            (self.next() >> 40) as f32 / (1u64 << 24) as f32
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    fn log_line(log: &Mutex<std::fs::File>, quiet: bool, s: &str) {
        if !quiet {
            println!("{s}");
        }
        if let Ok(mut f) = log.lock() {
            let _ = writeln!(f, "{s}");
        }
    }

    /// One control-socket request (`ok ...` / `err ...`).
    fn ctl(sock: &Path, line: &str) -> Result<String, String> {
        let mut s = UnixStream::connect(sock).map_err(|e| format!("connect: {e}"))?;
        s.set_read_timeout(Some(Duration::from_secs(20))).ok();
        s.write_all(format!("{line}\n").as_bytes())
            .map_err(|e| format!("write: {e}"))?;
        let mut r = String::new();
        BufReader::new(s)
            .read_line(&mut r)
            .map_err(|e| format!("read: {e}"))?;
        let r = r.trim_end();
        match r.split_once(' ').unwrap_or((r, "")) {
            ("ok", t) => Ok(t.to_string()),
            ("err", t) => Err(t.to_string()),
            _ => Err(format!("bad reply {r:?}")),
        }
    }

    // ---- daemon process sampling (proc_pidinfo) --------------------------------------------

    #[derive(Default, Clone, Copy)]
    struct Proc {
        rss: u64,
        footprint: u64,
        threads: u32,
        fds: u32,
        cpu_ns: u64,
    }

    fn proc_stats(pid: i32) -> Option<Proc> {
        // SAFETY: plain libproc queries into correctly sized, zeroed buffers.
        unsafe {
            let mut ti: libc::proc_taskinfo = std::mem::zeroed();
            let sz = std::mem::size_of::<libc::proc_taskinfo>() as i32;
            if libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTASKINFO,
                0,
                &mut ti as *mut _ as *mut libc::c_void,
                sz,
            ) != sz
            {
                return None;
            }
            let mut ru: libc::rusage_info_v4 = std::mem::zeroed();
            let fp = if libc::proc_pid_rusage(
                pid,
                libc::RUSAGE_INFO_V4,
                &mut ru as *mut _ as *mut libc::rusage_info_t,
            ) == 0
            {
                ru.ri_phys_footprint
            } else {
                0
            };
            let mut fds = vec![0u8; 64 * 1024];
            let n = libc::proc_pidinfo(
                pid,
                libc::PROC_PIDLISTFDS,
                0,
                fds.as_mut_ptr() as *mut libc::c_void,
                fds.len() as i32,
            );
            Some(Proc {
                rss: ti.pti_resident_size,
                footprint: fp,
                threads: ti.pti_threadnum as u32,
                fds: (n.max(0) as usize / std::mem::size_of::<libc::proc_fdinfo>()) as u32,
                // pti_total_* are Mach absolute time units
                cpu_ns: x32_shm::clock::ticks_to_ns(ti.pti_total_user + ti.pti_total_system),
            })
        }
    }

    // ---- program audio -----------------------------------------------------------------------

    /// Feeder: interleaved 32-channel chunks of program audio, looped, through a bounded
    /// channel (buffers recycled).
    fn feeder(
        plan: Option<InputPlan>,
        start: u64,
        tx: SyncSender<Vec<f32>>,
        back: Receiver<Vec<f32>>,
        stop: Arc<AtomicBool>,
        log: impl Fn(&str),
    ) {
        let mut card = vec![vec![0.0f32; CHUNK]; CHANNELS];
        let end = plan
            .as_ref()
            .and_then(|p| p.end_frame(FS).ok())
            .unwrap_or(0);
        let mut reader: Option<InputReader> = None;
        let mut pos = start;
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let mut synth_t = 0u64;
        while !stop.load(Relaxed) {
            if let Some(p) = &plan {
                if reader.is_none() || pos >= end {
                    if pos >= end {
                        log(&format!(
                            "program: multitrack looped at {:.0} s",
                            pos as f64 / FS as f64
                        ));
                        pos = start.min(end.saturating_sub(1));
                    }
                    match InputReader::open(p, FS, pos, 2) {
                        Ok(r) => reader = Some(r),
                        Err(e) => {
                            log(&format!("program: multitrack read failed ({e}), synthetic"));
                            return feeder(None, 0, tx, back, stop, log);
                        }
                    }
                }
                if let Err(e) = reader.as_mut().unwrap().read(&mut card, CHUNK) {
                    log(&format!("program: multitrack read failed ({e}), synthetic"));
                    return feeder(None, 0, tx, back, stop, log);
                }
                pos += CHUNK as u64;
            } else {
                // synthetic program: per channel a tone with a slow on/off envelope over noise
                for (c, lane) in card.iter_mut().enumerate() {
                    let f = 110.0 * (1.0 + c as f32 * 0.37);
                    for (k, s) in lane.iter_mut().enumerate() {
                        let t = (synth_t + k as u64) as f32 / FS as f32;
                        let env = if ((t * 0.25 + c as f32 * 0.13) as u64).is_multiple_of(3) {
                            0.02
                        } else {
                            0.25
                        };
                        *s =
                            env * (t * f * std::f32::consts::TAU).sin() + (rng.unit() - 0.5) * 0.05;
                    }
                }
                synth_t += CHUNK as u64;
            }
            let mut buf = back
                .try_recv()
                .unwrap_or_else(|_| vec![0.0f32; CHUNK * CHANNELS]);
            for f in 0..CHUNK {
                for c in 0..CHANNELS {
                    buf[f * CHANNELS + c] = card[c][f];
                }
            }
            // blocks while the HAL thread is 32 chunks (8 s) behind
            loop {
                match tx.try_send(buf) {
                    Ok(()) => break,
                    Err(std::sync::mpsc::TrySendError::Full(b)) => {
                        buf = b;
                        if stop.load(Relaxed) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => return,
                }
            }
        }
    }

    /// HAL-side reader of the feeder's chunks.
    struct Feed {
        rx: Receiver<Vec<f32>>,
        back: SyncSender<Vec<f32>>,
        cur: Option<Vec<f32>>,
        pos: usize,
    }

    impl Feed {
        /// Fill `out[..frames * CHANNELS]`; false if the feeder had nothing (silence).
        fn fill(&mut self, out: &mut [f32], frames: usize) -> bool {
            let mut f = 0;
            while f < frames {
                if self.cur.is_none() {
                    match self.rx.try_recv() {
                        Ok(b) => {
                            self.cur = Some(b);
                            self.pos = 0;
                        }
                        Err(_) => {
                            out[f * CHANNELS..frames * CHANNELS].fill(0.0);
                            return false;
                        }
                    }
                }
                let cur = self.cur.as_ref().unwrap();
                let n = (frames - f).min(CHUNK - self.pos);
                out[f * CHANNELS..(f + n) * CHANNELS]
                    .copy_from_slice(&cur[self.pos * CHANNELS..(self.pos + n) * CHANNELS]);
                self.pos += n;
                f += n;
                if self.pos == CHUNK {
                    // recycle the buffer (dropped if the feeder's return queue is full)
                    let _ = self.back.try_send(self.cur.take().unwrap());
                }
            }
            true
        }
    }

    // ---- simulated HAL driver ----------------------------------------------------------------

    #[derive(Default)]
    struct Hal {
        /// HAL host time (frames) of the latest cycle.
        now: AtomicI64,
        /// Smallest margin since the sampler last took it (frames): how far the daemon's
        /// output was ahead of the block the HAL read (`i64::MAX`: none yet).
        lead_min: AtomicI64,
        cycles: AtomicU64,
        xr_engine: AtomicU64,
        xr_harness: AtomicU64,
        /// HAL cycles (after the daemon first attached) whose input was not the daemon's
        /// output alone: the driver in loopback or crossfading.
        loopback: AtomicU64,
        starved: AtomicU64,
        /// Latest wake-up since the sampler last took it (ns after the deadline).
        late_max_ns: AtomicU64,
        /// The daemon had attached once.
        attached: AtomicBool,
        /// IO buffer in use (frames).
        buffer: AtomicU64,
        /// IO restarts (buffer-size changes) so far, and when the last one began (ms since the
        /// harness's clock origin, `u64::MAX`: none).
        restarts: AtomicU64,
        last_restart_ms: AtomicU64,
    }

    /// Driver IO restarts (X067): every `every` alternate the buffer between `a` and `b`.
    #[derive(Clone, Copy)]
    struct Restarts {
        every: Option<Duration>,
        a: usize,
        b: usize,
        /// Origin of [`Hal::last_restart_ms`].
        origin: Instant,
    }

    /// StopIO -> StartIO pause of a restart: longer than the bridge's stall window (0.1 s), as a
    /// HAL reconfiguration is, so the host bridge sees the DAW stop, not a stall.
    const RESTART_PAUSE: Duration = Duration::from_millis(400);

    fn hal_thread(drv: &DriverSim, hal: &Hal, mut feed: Feed, rs: Restarts, rt: bool) {
        let h = drv.segment().header();
        let mut buf = rs.a;
        let mut period_ns = buf as u64 * 1_000_000_000 / FS as u64;
        if rt {
            let _ = set_current_thread_time_constraint(TimeConstraint::for_period(period_ns));
        }
        hal.buffer.store(buf as u64, Relaxed);
        let mut next_restart = rs.every.map(|e| Instant::now() + e);
        let big = rs.a.max(rs.b);
        let mut rec = vec![0.0f32; big * CHANNELS];
        let mut play = vec![0.0f32; big * CHANNELS];
        let xr = || {
            u64::from(h.from_daemon.underruns.load(Relaxed))
                + u64::from(h.to_daemon.overruns.load(Relaxed))
        };
        drv.set_running(true);
        let t0 = Instant::now();
        let mut k = 0i64;
        let mut deadline = t0;
        let mut recent_late = [0u64; 3];
        let mut last_xr = xr();
        while !STOP.load(Relaxed) {
            let now_i = Instant::now();
            if let (Some(at), Some(every)) = (next_restart, rs.every) {
                if now_i >= at {
                    // a DAW buffer-size change: StopIO, pause, new epoch, StartIO (marked from
                    // its start: the samples in the pause see the bridges stopped)
                    hal.last_restart_ms
                        .store(rs.origin.elapsed().as_millis() as u64, Relaxed);
                    drv.set_running(false);
                    std::thread::sleep(RESTART_PAUSE);
                    buf = if buf == rs.a { rs.b } else { rs.a };
                    period_ns = buf as u64 * 1_000_000_000 / FS as u64;
                    if rt {
                        let _ = set_current_thread_time_constraint(TimeConstraint::for_period(
                            period_ns,
                        ));
                    }
                    drv.begin_epoch(FS);
                    drv.set_running(true);
                    hal.buffer.store(buf as u64, Relaxed);
                    hal.restarts.fetch_add(1, Relaxed);
                    k = 0;
                    deadline = Instant::now();
                    recent_late = [0; 3];
                    last_xr = xr();
                    next_restart = Some(at + every);
                    continue;
                }
            }
            if deadline > now_i {
                std::thread::sleep(deadline - now_i);
            }
            let woke = Instant::now();
            let late = woke.saturating_duration_since(deadline).as_nanos() as u64;
            hal.late_max_ns.fetch_max(late, Relaxed);
            recent_late.rotate_right(1);
            recent_late[0] = late;
            let now = k * buf as i64;
            hal.now.store(now, Relaxed);
            // after a restart the daemon's first output of the new epoch comes with the
            // second cycle; measure from the third
            if hal.attached.load(Relaxed) && k >= 2 {
                // margin beyond one IO buffer (X067: comparable across buffer sizes; the
                // driver's input delay while the daemon keeps up)
                let need = now - i64::from(h.input_delay_frames);
                hal.lead_min.fetch_min(
                    h.from_daemon.write_time.load(Relaxed) - need - buf as i64,
                    Relaxed,
                );
            }
            // as the driver orders it: the DAW records [now - buf, now), plays [now + buf, ..)
            drv.read_input(now - buf as i64, &mut rec[..buf * CHANNELS], buf, CHANNELS);
            if !feed.fill(&mut play, buf) {
                hal.starved.fetch_add(1, Relaxed);
            }
            drv.write_output(now + buf as i64, &play[..buf * CHANNELS], buf, CHANNELS);
            if drv.daemon_alive() {
                hal.attached.store(true, Relaxed);
            }
            // what the DAW recorded: the daemon's output alone, or (also) the driver's loopback
            // (X069: DriverSim models the driver's fallback / recovery / crossfade, so a
            // heartbeat loss, a late daemon block or a reconnect all show here)
            if hal.attached.load(Relaxed) && drv.daemon_weight() < 1.0 {
                hal.loopback.fetch_add(1, Relaxed);
            }
            let x = xr();
            if x > last_xr {
                // the harness's own HAL thread woke late (over a quarter period) in the last
                // three cycles: its input arrived late, not the daemon's fault
                let harness = recent_late.iter().any(|&l| l > period_ns / 4);
                let c = if harness {
                    &hal.xr_harness
                } else {
                    &hal.xr_engine
                };
                if hal.attached.load(Relaxed) {
                    c.fetch_add(x - last_xr, Relaxed);
                }
                last_xr = x;
            }
            hal.cycles.fetch_add(1, Relaxed);
            k += 1;
            deadline += Duration::from_nanos(period_ns);
            // starved for many periods (machine suspended): don't try to catch up
            if Instant::now() > deadline + Duration::from_nanos(period_ns * 8) {
                deadline = Instant::now();
            }
        }
        drv.set_running(false);
    }

    // ---- OSC clients -------------------------------------------------------------------------

    #[derive(Default)]
    struct Osc {
        sets_a: AtomicU64,
        sets_b: AtomicU64,
        fanout: AtomicU64,
        fx_switches: AtomicU64,
        probes: AtomicU64,
        lost: AtomicU64,
        meter_pkts: AtomicU64,
        meter_changed: AtomicU64,
        meter_gap_max_us: AtomicU64,
        /// Round trips (µs) since the sampler last took them.
        lat_us: Mutex<Vec<u64>>,
    }

    fn send(s: &UdpSocket, port: u16, addr: &str, args: Vec<Arg>) -> bool {
        s.send_to(&Message::new(addr, args).to_vec(), ("127.0.0.1", port))
            .is_ok()
    }

    /// The fx type enum indexes available in slot `slot`.
    fn fx_types(slot: usize) -> Vec<(i32, &'static str)> {
        x32_model::Schema::get()
            .fx_types()
            .iter()
            .filter(|t| t.type_index[slot - 1] >= 0)
            .map(|t| (t.type_index[slot - 1], t.token))
            .collect()
    }

    /// X32-Edit A: channel faders, sends, EQ gains; FX type switches. X32-Edit B: bus faders,
    /// EQ frequencies, FX parameters; subscribed to `/meters/0` and the change fan-out.
    fn client(name: char, port: u16, rate: f64, fx_every: f64, osc: &Osc) {
        let s = UdpSocket::bind("127.0.0.1:0").expect("bind client");
        s.set_read_timeout(Some(Duration::from_millis(2))).ok();
        let mut rng = Rng(if name == 'A' {
            0xA5A5_1234_9876_0001
        } else {
            0x5A5A_4321_6789_0002
        });
        let period = Duration::from_secs_f64(1.0 / rate.max(0.1));
        let mut next_set = Instant::now();
        let mut next_renew = Instant::now();
        let mut next_fx = Instant::now() + Duration::from_secs_f64(fx_every);
        let mut fx_restore: Option<usize> = None;
        let mut last_meter: Option<Instant> = None;
        let mut last_blob: Vec<u8> = Vec::new();
        let mut buf = [0u8; 8192];
        while !STOP.load(Relaxed) {
            let now = Instant::now();
            if now >= next_renew {
                send(&s, port, "/xremote", vec![]);
                if name == 'B' {
                    send(
                        &s,
                        port,
                        "/batchsubscribe",
                        vec![
                            Arg::Str("meters/0".into()),
                            Arg::Str("/meters/0".into()),
                            Arg::Int(0),
                            Arg::Int(0),
                            Arg::Int(1),
                        ],
                    );
                }
                next_renew = now + Duration::from_secs(5);
            }
            if now >= next_set {
                let ch = 1 + rng.below(32);
                let (addr, v) = if name == 'A' {
                    match rng.below(4) {
                        0 | 1 => (format!("/ch/{ch:02}/mix/fader"), 0.55 + rng.unit() * 0.25),
                        2 => (
                            format!("/ch/{ch:02}/mix/{:02}/level", 1 + rng.below(16)),
                            0.3 + rng.unit() * 0.4,
                        ),
                        _ => (
                            format!("/ch/{ch:02}/eq/{}/g", 1 + rng.below(4)),
                            0.35 + rng.unit() * 0.3,
                        ),
                    }
                } else {
                    match rng.below(4) {
                        0 => (
                            format!("/bus/{:02}/mix/fader", 1 + rng.below(16)),
                            0.5 + rng.unit() * 0.3,
                        ),
                        1 => (
                            format!("/ch/{ch:02}/eq/{}/f", 1 + rng.below(4)),
                            0.2 + rng.unit() * 0.6,
                        ),
                        2 => (
                            format!("/bus/{:02}/eq/{}/g", 1 + rng.below(16), 1 + rng.below(6)),
                            0.35 + rng.unit() * 0.3,
                        ),
                        _ => (
                            format!("/fx/{}/par/{:02}", 1 + rng.below(8), 1 + rng.below(12)),
                            rng.unit(),
                        ),
                    }
                };
                if send(&s, port, &addr, vec![Arg::Float(v)]) {
                    if name == 'A' {
                        &osc.sets_a
                    } else {
                        &osc.sets_b
                    }
                    .fetch_add(1, Relaxed);
                }
                next_set += period;
                if now > next_set + Duration::from_secs(1) {
                    next_set = now;
                }
            }
            if name == 'A' && now >= next_fx {
                // a random type into a random slot; half an interval later the heavy type back
                let (slot, pick) = match fx_restore.take() {
                    Some(slot) => (
                        slot,
                        fx_types(slot)
                            .into_iter()
                            .find(|t| t.1 == HEAVY_FX[slot - 1]),
                    ),
                    None => {
                        let slot = 1 + rng.below(8);
                        let types = fx_types(slot);
                        fx_restore = Some(slot);
                        (slot, Some(types[rng.below(types.len())]))
                    }
                };
                if let Some((idx, _)) = pick {
                    if send(&s, port, &format!("/fx/{slot}/type"), vec![Arg::Int(idx)]) {
                        osc.fx_switches.fetch_add(1, Relaxed);
                    }
                }
                next_fx = now + Duration::from_secs_f64(fx_every / 2.0);
            }
            // drain replies
            while let Ok((n, _)) = s.recv_from(&mut buf) {
                let Ok(m) = Message::decode(&buf[..n]) else {
                    continue;
                };
                if m.addr.contains("meters/") {
                    let t = Instant::now();
                    if let Some(l) = last_meter {
                        osc.meter_gap_max_us
                            .fetch_max(t.duration_since(l).as_micros() as u64, Relaxed);
                    }
                    last_meter = Some(t);
                    osc.meter_pkts.fetch_add(1, Relaxed);
                    if let Some(Arg::Blob(b)) = m.args.first() {
                        if *b != last_blob {
                            osc.meter_changed.fetch_add(1, Relaxed);
                            last_blob.clone_from(b);
                        }
                    }
                } else if name == 'B' {
                    osc.fanout.fetch_add(1, Relaxed);
                }
            }
        }
    }

    /// Query round trip once a second from a socket without `/xremote` (only replies arrive).
    fn prober(port: u16, osc: &Osc) {
        let s = UdpSocket::bind("127.0.0.1:0").expect("bind prober");
        s.set_read_timeout(Some(Duration::from_millis(50))).ok();
        let mut buf = [0u8; 2048];
        let addr = "/main/st/mix/fader";
        while !STOP.load(Relaxed) {
            let t = Instant::now();
            send(&s, port, addr, vec![]);
            osc.probes.fetch_add(1, Relaxed);
            let mut got = false;
            while t.elapsed() < Duration::from_secs(1) {
                if let Ok((n, _)) = s.recv_from(&mut buf) {
                    if Message::decode(&buf[..n]).is_ok_and(|m| m.addr == addr) {
                        if let Ok(mut v) = osc.lat_us.lock() {
                            v.push(t.elapsed().as_micros() as u64);
                        }
                        got = true;
                        break;
                    }
                }
            }
            if !got {
                osc.lost.fetch_add(1, Relaxed);
            }
            if let Some(d) = Duration::from_secs(1).checked_sub(t.elapsed()) {
                std::thread::sleep(d);
            }
        }
    }

    // ---- main --------------------------------------------------------------------------------

    /// The soak's host outputs (X067): the control-room monitor and card out 31/32, each on its
    /// own simulated device (the daemon's `--hostio-sim`).
    const BRIDGE_TOML: &str = r#"[hostio]
[[hostio.route]]
map = 'cr -> "soak-sim-cr" 1/2'
[[hostio.route]]
map = 'card/31-32 -> "soak-sim-card" 1/2'
"#;
    /// Bridges [`BRIDGE_TOML`] creates.
    const BRIDGES: usize = 2;

    struct DaemonProc {
        child: Child,
        port: u16,
        sock: PathBuf,
    }

    fn spawn_daemon(
        a: &Args,
        exe: &Path,
        shm: &str,
        state: &Path,
        scene: &Path,
        out: &Path,
        dead_man_s: f64,
    ) -> Result<DaemonProc, String> {
        let mut cmd = Command::new(exe);
        cmd.args(["--shm", shm, "--no-midi", "--fresh"]);
        if a.bridge {
            // X067: the host bridge on simulated devices (`--hostio-sim`: never a real device)
            let toml = out.join("hostio.toml");
            std::fs::write(&toml, BRIDGE_TOML).map_err(|e| e.to_string())?;
            cmd.arg("--hostio").arg(&toml).args([
                "--hostio-sim",
                &format!("ppm={},buffer={}", a.bridge_ppm, a.bridge_buffer),
            ]);
        } else {
            cmd.arg("--no-hostio");
        }
        cmd.args([
            "--osc-port",
            "0",
            "--osc-bind",
            "127.0.0.1",
            "--ip",
            "127.0.0.1",
        ])
        .args(["--block", &a.block.to_string()])
        .args(["--seconds", &format!("{dead_man_s:.0}")])
        .arg("--state-dir")
        .arg(state)
        .arg("--scene")
        .arg(scene);
        if let Some(w) = a.workers {
            cmd.args(["--workers", &w.to_string()]);
        }
        if !a.rt {
            cmd.arg("--no-rt");
        }
        let err = std::fs::File::create(out.join("daemon.err.log")).map_err(|e| e.to_string())?;
        let mut child = cmd
            .stdout(Stdio::piped())
            .stderr(Stdio::from(err))
            .spawn()
            .map_err(|e| format!("{}: {e}", exe.display()))?;
        let stdout = child.stdout.take().unwrap();
        let mut log = std::fs::File::create(out.join("daemon.log")).map_err(|e| e.to_string())?;
        let (tx, rx) = sync_channel(1);
        std::thread::spawn(move || {
            let mut tx = Some(tx);
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = writeln!(log, "{line}");
                if let Some(rest) = line.strip_prefix("osc listening on 127.0.0.1:") {
                    if let Some(t) = tx.take() {
                        let _ = t.send(rest.split_whitespace().next().and_then(|p| p.parse().ok()));
                    }
                }
            }
        });
        let port: Option<u16> = rx.recv_timeout(Duration::from_secs(30)).ok().flatten();
        let Some(port) = port else {
            let _ = child.kill();
            return Err("daemon did not report its OSC port (see daemon.log)".into());
        };
        let sock = state.join("control.sock");
        let t = Instant::now();
        while ctl(&sock, "ping").is_err() {
            if t.elapsed() > Duration::from_secs(20) {
                let _ = child.kill();
                return Err("daemon control socket not answering".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(DaemonProc { child, port, sock })
    }

    pub fn main() -> i32 {
        let a = match parse() {
            Ok(a) => a,
            Err(e) => {
                eprintln!("{e}");
                return 2;
            }
        };
        match run(a) {
            Ok(pass) => i32::from(!pass),
            Err(e) => {
                eprintln!("x32-soak: {e}");
                2
            }
        }
    }

    fn run(a: Args) -> Result<bool, String> {
        // SAFETY: async-signal-safe handler (one atomic store).
        unsafe {
            libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
            libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
        }
        x32_shm::clock::init();
        let pid = std::process::id();
        let started_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let out = a
            .out
            .clone()
            .unwrap_or_else(|| perf::repo_root().join(format!("target/soak/{started_unix}")));
        std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
        let logf = Arc::new(Mutex::new(
            std::fs::File::create(out.join("soak.log")).map_err(|e| e.to_string())?,
        ));
        let quiet = a.quiet;
        let say = {
            let l = logf.clone();
            move |s: &str| log_line(&l, quiet, s)
        };

        // safety: private shm name and state dir, never the user's daemon's
        let shm = format!("/x32soak.{pid}");
        assert_ne!(shm, x32_shm::SHM_NAME);
        let state = std::env::temp_dir().join(format!("x32soak.{pid}"));
        let _ = std::fs::remove_dir_all(&state);
        std::fs::create_dir_all(&state).map_err(|e| e.to_string())?;

        // scenes
        let scene_a = match &a.scene_a {
            Some(p) => p.clone(),
            None => {
                let p = out.join("worst.scn");
                let mut text = String::from("#4.0# \"X060 worst case\" \"\" %000000000 1\n");
                for l in perf::worst_case_lines(&HEAVY_FX, false) {
                    text.push_str(&l);
                    text.push('\n');
                }
                std::fs::write(&p, text).map_err(|e| e.to_string())?;
                p
            }
        };
        let abs = |p: &Path| std::fs::canonicalize(p).map_err(|e| format!("{}: {e}", p.display()));
        let scenes = [abs(&scene_a)?, abs(&a.scene_b)?];

        // program audio
        let mt = match &a.multitrack {
            Some(None) => None,
            Some(Some(p)) => Some(p.clone()),
            None => perf::multitrack_session(),
        };
        let plan = match &mt {
            Some(p) => match plan_from_rpp(p, RppMapping::Auto) {
                Ok(pl) => Some(pl),
                Err(e) => {
                    say(&format!(
                        "multitrack {}: {e}; synthetic program instead",
                        p.display()
                    ));
                    None
                }
            },
            None => None,
        };
        let program = match (&plan, &mt) {
            (Some(pl), Some(p)) => format!(
                "multitrack {} ({} sources, {:.0} s, looped from {:.0} s)",
                p.display(),
                pl.sources.len(),
                pl.end_frame(FS).unwrap_or(0) as f64 / FS as f64,
                a.start_s
            ),
            _ => "synthetic program (tones + noise on card in 1-32)".into(),
        };

        let exe = match &a.daemon {
            Some(p) => p.clone(),
            None => std::env::current_exe()
                .map_err(|e| e.to_string())?
                .with_file_name("x32-sim"),
        };
        if !exe.exists() {
            return Err(format!(
                "{} not found (cargo build --release -p x32-sim, or --daemon PATH)",
                exe.display()
            ));
        }
        let version = Command::new(&exe)
            .arg("--version")
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();

        // driver segment first (the daemon attaches to it)
        let _ = Segment::unlink(&shm);
        let seg = Segment::open(
            &shm,
            &OpenOptions {
                create: true,
                ..Default::default()
            },
        )
        .map_err(|e| format!("shm {shm}: {e:?}"))?;
        let drv = Arc::new(DriverSim::new(seg, FS));
        let hal = Arc::new(Hal {
            lead_min: AtomicI64::new(i64::MAX),
            last_restart_ms: AtomicU64::new(u64::MAX),
            ..Hal::default()
        });
        let origin = Instant::now();
        let feed_stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = sync_channel::<Vec<f32>>(32);
        let (back_tx, back_rx) = sync_channel::<Vec<f32>>(40);
        let feeder_h = {
            let stop = feed_stop.clone();
            let l = logf.clone();
            let start = (a.start_s * FS as f64) as u64;
            let plan = plan.clone();
            std::thread::Builder::new()
                .name("soak-feeder".into())
                .spawn(move || feeder(plan, start, tx, back_rx, stop, |s| log_line(&l, quiet, s)))
                .map_err(|e| e.to_string())?
        };
        // let the feeder get ahead before the clock starts
        std::thread::sleep(Duration::from_millis(500));
        let hal_h = {
            let (drv, hal) = (drv.clone(), hal.clone());
            let feed = Feed {
                rx,
                back: back_tx,
                cur: None,
                pos: 0,
            };
            let rs = Restarts {
                every: (a.restart_every_min > 0.0 && a.buffer_alt != a.buffer)
                    .then(|| Duration::from_secs_f64(a.restart_every_min * 60.0)),
                a: a.buffer,
                b: a.buffer_alt,
                origin,
            };
            let rt = a.rt;
            std::thread::Builder::new()
                .name("soak-hal".into())
                .spawn(move || hal_thread(&drv, &hal, feed, rs, rt))
                .map_err(|e| e.to_string())?
        };

        let total_s = a.warmup_s + a.minutes * 60.0;
        let mut d = match spawn_daemon(&a, &exe, &shm, &state, &scenes[0], &out, total_s + 300.0) {
            Ok(d) => d,
            Err(e) => {
                STOP.store(true, Relaxed);
                feed_stop.store(true, Relaxed);
                let _ = hal_h.join();
                let _ = Segment::unlink(&shm);
                return Err(e);
            }
        };
        let dpid = d.child.id() as i32;
        let osc = Arc::new(Osc::default());
        let mut clients = Vec::new();
        for name in ['A', 'B'] {
            let (o, port, rate, fx) = (osc.clone(), d.port, a.edit_rate, a.fx_every_s);
            clients.push(std::thread::spawn(move || client(name, port, rate, fx, &o)));
        }
        {
            let (o, port) = (osc.clone(), d.port);
            clients.push(std::thread::spawn(move || prober(port, &o)));
        }

        let title = a
            .title
            .clone()
            .unwrap_or_else(|| format!("{}-minute run", a.minutes));
        let mut tot = Totals {
            config: vec![
                format!("daemon: {version} (`{}`), pid {dpid}, RT policy {}, block {}, workers {}",
                    exe.display(), if a.rt { "on" } else { "off" }, a.block,
                    a.workers.map_or("default (adaptive)".into(), |w| w.to_string())),
                format!("driver: simulated HAL on `{shm}`, {}-frame IO buffer at 48 kHz, RT thread{}", a.buffer,
                    if a.restart_every_min > 0.0 && a.buffer_alt != a.buffer {
                        format!("; IO restart every {} min alternating {} / {} frames", a.restart_every_min, a.buffer, a.buffer_alt)
                    } else { String::new() }),
                if a.bridge {
                    format!("host bridge: `cr` and card out 31/32 on two simulated devices ({} frames, clock {:+} ppm; \
                        `--hostio-sim`, nothing plays)", a.bridge_buffer, a.bridge_ppm)
                } else { "host bridge: off (`--no-hostio`)".into() },
                format!("program: {program}"),
                format!("scenes: A `{}` / B `{}`, alternating every {} min (`scene-load`)",
                    scenes[0].display(), scenes[1].display(), a.scene_every_min),
                format!("clients: 2 X32-Edit (OSC, {} sets/s each, /xremote, /meters/0), FX type switch every {} s, \
                    query probe 1/s; A/B toggle every {} s; recording {} s every {} min; loudness poll every {} s",
                    a.edit_rate, a.fx_every_s / 2.0, a.ab_every_s, a.record_s, a.record_every_min, a.loud_every_s),
                format!("duration: {:.0} min after {:.0} s warm-up, samples every {} s", a.minutes, a.warmup_s, a.interval_s),
            ],
            ..Totals::default()
        };
        for c in &tot.config {
            say(&format!("x32-soak: {c}"));
        }
        say(&format!("x32-soak: output {}", out.display()));

        let csv_path = out.join("soak.csv");
        let mut csv = std::fs::File::create(&csv_path).map_err(|e| e.to_string())?;
        writeln!(csv, "{}", soak::CSV_HEADER).map_err(|e| e.to_string())?;

        // event state
        let t_start = Instant::now();
        let at = |s: f64| t_start + Duration::from_secs_f64(s);
        let mut ctl_errors = 0u64;
        let sock = d.sock.clone();
        let ctl_do = |line: &str, say: &dyn Fn(&str)| -> Option<String> {
            match ctl(&sock, line) {
                Ok(r) => Some(r),
                Err(e) => {
                    say(&format!("ctl {line:?}: {e}"));
                    None
                }
            }
        };
        let errs = |r: &Option<String>, n: &mut u64| {
            if r.is_none() {
                *n += 1;
            }
        };
        let mut scene_idx = 0usize;
        let (mut scene_loads, mut ab_toggles, mut rec_starts, mut loud_polls) = (0u64, 0, 0, 0);
        let mut next_scene = at(a.scene_every_min * 60.0);
        let mut next_ab = at(a.ab_every_s);
        let mut next_rec = at(a.record_every_min * 60.0 / 2.0);
        let mut rec_until: Option<Instant> = None;
        let mut next_loud = at(a.loud_every_s);
        let mut next_sample = at(a.interval_s);
        let end = at(total_s);
        let warm_end = at(a.warmup_s);
        let rec_dir = state.join("soakrec");
        let mut ab_ready = false;

        let mut rows: Vec<Row> = Vec::new();
        let mut prev_hist: Option<Hist> = None;
        let mut warm_hist: Option<Hist> = None;
        let mut last_hist: Hist = Vec::new();
        let mut prev_cpu: Option<(u64, Instant)> = None;
        let mut prev_osc = (0u64, 0u64, 0u64, 0u64, 0u64);
        let mut lufs_i = None;
        let mut died = None;

        while !STOP.load(Relaxed) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
            if let Ok(Some(st)) = d.child.try_wait() {
                died = Some(format!("daemon exited early: {st}"));
                say(died.as_ref().unwrap());
                break;
            }
            let now = Instant::now();
            if !ab_ready && now >= at(5.0) {
                let r1 = ctl_do("ab capture a", &say);
                let r2 = ctl_do("ab capture b", &say);
                errs(&r1, &mut ctl_errors);
                errs(&r2, &mut ctl_errors);
                ab_ready = true;
            }
            if now >= next_scene {
                scene_idx ^= 1;
                let r0 = ctl_do("ab off", &say);
                let r = ctl_do(&format!("scene-load {}", scenes[scene_idx].display()), &say);
                errs(&r0, &mut ctl_errors);
                errs(&r, &mut ctl_errors);
                if let Some(r) = &r {
                    if !r.contains(", 0 rejected") {
                        say(&format!("scene-load: {r}"));
                    }
                }
                scene_loads += 1;
                let r1 = ctl_do("ab capture a", &say);
                let r2 = ctl_do("ab capture b", &say);
                errs(&r1, &mut ctl_errors);
                errs(&r2, &mut ctl_errors);
                next_scene += Duration::from_secs_f64(a.scene_every_min * 60.0);
            }
            if ab_ready && now >= next_ab {
                let r = ctl_do("ab toggle", &say);
                errs(&r, &mut ctl_errors);
                ab_toggles += 1;
                next_ab += Duration::from_secs_f64(a.ab_every_s);
            }
            if rec_until.is_none() && now >= next_rec && a.record_s > 0.0 {
                let r = ctl_do(
                    &format!(
                        "record start mainlr bus/01-02 card/1-2 f32 {}",
                        rec_dir.display()
                    ),
                    &say,
                );
                errs(&r, &mut ctl_errors);
                rec_starts += 1;
                rec_until = Some(now + Duration::from_secs_f64(a.record_s));
                next_rec += Duration::from_secs_f64(a.record_every_min * 60.0);
            }
            if rec_until.is_some_and(|u| now >= u) {
                let r = ctl_do("record stop", &say);
                errs(&r, &mut ctl_errors);
                rec_until = None;
                // never accumulate audio on disk
                let _ = std::fs::remove_dir_all(&rec_dir);
            }
            if now >= next_loud {
                if let Some(r) = ctl_do("loudness status", &say) {
                    lufs_i = serde_json::from_str::<Value>(&r)
                        .ok()
                        .and_then(|v| v.get("integrated").and_then(Value::as_f64));
                } else {
                    ctl_errors += 1;
                }
                loud_polls += 1;
                next_loud += Duration::from_secs_f64(a.loud_every_s);
            }
            if now < next_sample {
                continue;
            }
            next_sample += Duration::from_secs_f64(a.interval_s);

            // ---- sample ----
            let status: Value = ctl_do("status", &say)
                .and_then(|r| serde_json::from_str(&r).ok())
                .unwrap_or(Value::Null);
            let cyc: Value = ctl_do("cycles", &say)
                .and_then(|r| serde_json::from_str(&r).ok())
                .unwrap_or(Value::Null);
            let hist = soak::hist_from_json(&cyc);
            let period_ns = cyc.get("period_ns").and_then(Value::as_u64).unwrap_or(0);
            if period_ns > 0 {
                tot.period_ns = period_ns;
            }
            let dh = prev_hist
                .as_ref()
                .map_or(hist.clone(), |p| soak::hist_delta(p, &hist));
            prev_hist = Some(hist.clone());
            if now >= warm_end && warm_hist.is_none() {
                warm_hist = Some(hist.clone());
            }
            last_hist = hist;
            let p = proc_stats(dpid).unwrap_or_default();
            let cpu_pct = prev_cpu.map_or(0.0, |(c, t)| {
                p.cpu_ns.saturating_sub(c) as f64 / t.elapsed().as_nanos() as f64 * 100.0
            });
            prev_cpu = Some((p.cpu_ns, Instant::now()));
            let h = drv.segment().header();
            let lead = match hal.lead_min.swap(i64::MAX, Relaxed) {
                i64::MAX => 0,
                l => l,
            };
            let lat: Vec<u64> = osc
                .lat_us
                .lock()
                .map(|mut v| std::mem::take(&mut *v))
                .unwrap_or_default();
            let mut latf: Vec<f64> = lat.iter().map(|&u| u as f64 / 1e3).collect();
            if now >= warm_end {
                tot.osc_lat_ms.extend_from_slice(&latf);
                tot.osc_probes += lat.len() as u64;
            }
            let o = (
                osc.sets_a.load(Relaxed),
                osc.sets_b.load(Relaxed),
                osc.fanout.load(Relaxed),
                osc.meter_pkts.load(Relaxed),
                osc.meter_changed.load(Relaxed),
            );
            let lost = osc.lost.load(Relaxed);
            let meter_pkts = o.3 - prev_osc.3;
            let mut row = Row {
                t_s: t_start.elapsed().as_secs_f64(),
                warmup: now < warm_end,
                scene: if scene_idx == 0 { "a" } else { "b" }.into(),
                rss_mb: p.rss as f64 / 1048576.0,
                footprint_mb: p.footprint as f64 / 1048576.0,
                fds: p.fds,
                threads: p.threads,
                cpu_pct,
                cycles: dh.iter().sum(),
                cycle_p50_us: soak::hist_quantile_us(&dh, 0.5),
                cycle_p99_us: soak::hist_quantile_us(&dh, 0.99),
                cycle_max_us: soak::hist_max_us(&dh),
                cycles_over: soak::hist_count_from(&dh, period_ns.max(1)),
                workers: cyc.get("workers").and_then(Value::as_u64).unwrap_or(0) as u32,
                underruns_total: u64::from(h.from_daemon.underruns.load(Relaxed)),
                overruns_total: u64::from(h.to_daemon.overruns.load(Relaxed)),
                xr_engine_total: hal.xr_engine.load(Relaxed),
                xr_harness_total: hal.xr_harness.load(Relaxed),
                loopback_total: hal.loopback.load(Relaxed),
                hal_late_max_us: hal.late_max_ns.swap(0, Relaxed) as f64 / 1e3,
                feed_starved_total: hal.starved.load(Relaxed),
                lead_frames: lead,
                osc_sets_a: o.0 - prev_osc.0,
                osc_sets_b: o.1 - prev_osc.1,
                fanout_rx: o.2 - prev_osc.2,
                osc_lat_p50_ms: soak::quantile(&mut latf, 0.5),
                osc_lat_max_ms: latf.last().copied().unwrap_or(0.0),
                osc_lost_total: lost,
                meter_pkts,
                meter_gap_max_ms: osc.meter_gap_max_us.swap(0, Relaxed) as f64 / 1e3,
                meter_changed_pct: if meter_pkts > 0 {
                    (o.4 - prev_osc.4) as f64 / meter_pkts as f64 * 100.0
                } else {
                    0.0
                },
                scene_loads_total: scene_loads,
                ab_toggles_total: ab_toggles,
                fx_switches_total: osc.fx_switches.load(Relaxed),
                rec_starts_total: rec_starts,
                loud_polls_total: loud_polls,
                rec_on: rec_until.is_some(),
                lufs_i,
                loud_lapped: status
                    .pointer("/loudness/lapped")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                rec_dropped: status
                    .pointer("/record/dropped_frames")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                ctl_errors_total: ctl_errors,
                hal_buffer: hal.buffer.load(Relaxed) as u32,
                io_restarts_total: hal.restarts.load(Relaxed),
                settling: match hal.last_restart_ms.load(Relaxed) {
                    u64::MAX => false,
                    ms => origin.elapsed().as_secs_f64() - ms as f64 / 1e3 < soak::SETTLE_S,
                },
                ..Row::default()
            };
            row.set_bridges(&status);
            prev_osc = o;
            let _ = writeln!(csv, "{}", row.csv());
            let _ = csv.flush();
            say(&format!(
                "t {:6.0}s{} {} rss {:6.1} MB fp {:6.1} fds {:3} thr {:3} cpu {:5.1}% | cyc p50 {:4.0} \
                 p99 {:4.0} max {:5.0} us w{} | xr eng {} harn {} lb {} late {:5.0}us | buf {} lead {} | \
                 br {}/{} u {} drift {:+.1} lat {:.1} ms | osc \
                 {}+{} fan {} lat {:.2}/{:.2} ms lost {} | met {} gap {:.0} ms | sc {} ab {} fx {} rec {} \
                 {} I {}",
                row.t_s,
                if row.warmup { "*" } else { " " },
                row.scene,
                row.rss_mb,
                row.footprint_mb,
                row.fds,
                row.threads,
                row.cpu_pct,
                row.cycle_p50_us,
                row.cycle_p99_us,
                row.cycle_max_us,
                row.workers,
                row.xr_engine_total,
                row.xr_harness_total,
                row.loopback_total,
                row.hal_late_max_us,
                row.hal_buffer,
                row.lead_frames,
                row.br_running,
                row.br_count,
                row.br_underruns_total,
                row.br_drift_ppm,
                row.br_latency_ms,
                row.osc_sets_a,
                row.osc_sets_b,
                row.fanout_rx,
                row.osc_lat_p50_ms,
                row.osc_lat_max_ms,
                row.osc_lost_total,
                row.meter_pkts,
                row.meter_gap_max_ms,
                row.scene_loads_total,
                row.ab_toggles_total,
                row.fx_switches_total,
                row.rec_starts_total,
                if row.rec_on { "REC" } else { "   " },
                row.lufs_i.map_or("-".into(), |v| format!("{v:.1}")),
            ));
            rows.push(row);
        }
        tot.interrupted = STOP.load(Relaxed) && died.is_none() && Instant::now() < end;
        if rec_until.is_some() {
            let _ = ctl_do("record stop", &say);
        }

        // shut down: the daemon first (clean quit), then the clients and the HAL
        let quit = ctl(&d.sock, "quit");
        let t = Instant::now();
        let exit = loop {
            match d.child.try_wait() {
                Ok(Some(s)) => break format!("{s}"),
                _ if t.elapsed() > Duration::from_secs(15) => {
                    let _ = d.child.kill();
                    let _ = d.child.wait();
                    break "killed after 15 s (did not quit)".to_string();
                }
                _ => std::thread::sleep(Duration::from_millis(50)),
            }
        };
        tot.daemon_died = died.is_some() || !exit.contains("exit status: 0");
        tot.daemon_exit = match &died {
            Some(m) => m.clone(),
            None => format!(
                "alive for the whole run; `quit` {}; {exit}",
                if quit.is_ok() {
                    "answered"
                } else {
                    "not answered"
                }
            ),
        };
        STOP.store(true, Relaxed);
        feed_stop.store(true, Relaxed);
        for c in clients {
            let _ = c.join();
        }
        let _ = hal_h.join();
        let _ = feeder_h.join();
        let _ = Segment::unlink(&shm);
        if !a.keep_state {
            let _ = std::fs::remove_dir_all(&state);
        }

        tot.hist = match &warm_hist {
            Some(w) => soak::hist_delta(w, &last_hist),
            None => last_hist.clone(),
        };
        let mut lim = a.limits.clone();
        lim.window_s = lim.window_s.min(a.minutes * 60.0 / 4.0).max(60.0);
        lim.max_lead_change_frames = a.buffer as i64;
        if a.bridge {
            lim.bridges = BRIDGES as u32;
            // a device faster by P ppm takes P ppm fewer engine frames per device frame: the
            // drift estimate (and the correction) settle at 1 / (1 + P) - 1
            lim.bridge_ppm = (1.0 / (1.0 + a.bridge_ppm * 1e-6) - 1.0) * 1e6;
        }
        let s = soak::evaluate(&rows, &tot, &lim);
        let md = s.markdown(&title, &tot);
        say(&format!("\n{md}"));
        let _ = std::fs::write(out.join("summary.md"), &md);
        if let Some(p) = &a.summary {
            let _ = std::fs::write(p, &md);
        }
        if let Some(p) = &a.csv {
            let _ = std::fs::copy(&csv_path, p);
        }
        say(&format!(
            "x32-soak: {} ({} HAL cycles); files in {}",
            if s.pass { "PASS" } else { "FAIL" },
            hal.cycles.load(Relaxed),
            out.display()
        ));
        Ok(s.pass)
    }
}
