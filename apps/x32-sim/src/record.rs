//! Record / bounce any console outputs to WAV while the daemon runs (X051), and the X32 USB
//! recorder emulation that X32-Edit's Recorder panel drives.
//!
//! Adapted from wing-simulator `apps/wing-sim/src/record.rs` @ 957b406 (T061: control-side
//! recorder, writer thread, status line); the RT capture moved into
//! [`x32_engine::record`] (fed from the meter bank, so every audio session of the daemon,
//! driver or dummy clock, captures without changes to the audio loops), taps use the
//! `x32-render` syntax ([`crate::taps`]), files are 24-bit or float WAV with RF64 past 4 GiB
//! ([`crate::wav`]), and the USB recorder ([`UsbRecorder`]) is X32-specific.
//!
//! ```text
//!  control socket `record start ...` / X32-Edit /-stat/tape/state, /-stat/urec/state
//!     │ Recorder::start: parse taps, resolve ports (feed topology), create WAVs, ring (4 s)
//!     ▼
//!  RecordFeed::install(slot) ──▶ RT: Console::cycle end ─ RecordFeed::capture ─▶ SPSC ring
//!  writer thread (every 20 ms) ◀── RecordTap::drain ◀────────────────────────────────┘
//!     └─▶ one WavWriter per tap (header patched every 2 s, finalized on stop)
//!  Recorder::stop: RecordFeed::remove (all captured blocks are in the ring), writer drains,
//!  finalizes, joins
//! ```
//!
//! * **No RT impact**: the RT side copies one block per tap into a preallocated ring and never
//!   waits; if the writer falls more than [`RING_SECONDS`] behind, whole blocks are dropped and
//!   counted (`dropped_frames`, `overruns` in the status), the file stays block-aligned.
//! * **Control command** (`record ...`, [`RecordCommand`]): `record start <tap>... [f32|s24]
//!   [path]`, `record stop`, `record pause`, `record resume`, `record status`. Without a path
//!   the files go to `<state-dir>/recordings/<UTC yyyymmdd-hhmmss>/<tap>.wav`; a path (the
//!   first argument starting with `/`, `~` or `.`, to the end of the line) is a directory, or a
//!   `.wav` file for a single tap. Default format: 24-bit PCM.
//! * **USB recorder** ([`UsbRecorder`]): X32-Edit's Recorder panel sets `/-stat/tape/state`
//!   (USB stick: `STOP PPAUSE PLAY RPAUSE REC FF REW`) or `/-stat/urec/state` (X-Live card:
//!   `STOP PPAUSE PLAY REC`). REC records the console's recorder source (the `rec` tap, the
//!   `/outputs/rec` L/R patch) to `<state-dir>/recordings/usb/R_<UTC yyyymmdd-hhmmss>.wav`
//!   (24-bit stereo at the engine rate); RPAUSE (tape) or PPAUSE (urec, while recording) pause,
//!   REC resumes, STOP finalizes. The elapsed time is written back once a second to
//!   `/-stat/tape/etime` (s) / `/-stat/urec/etime` (ms) and the file name to
//!   `/-stat/tape/path|title`, so the panel's clock runs; `/-stat/usbmounted` is 1. Playback
//!   (PLAY, PPAUSE from STOP, FF, REW) is not emulated: the state returns to STOP.
//!   The recorder trim `/config/tape gainL|gainR` is applied by the engine's output router on the
//!   `/outputs/rec` ports (X065, `OutputRouter::REC_GAIN`), so the `rec` tap records it.
//!   \[L\] `rtime` (remaining time) reports 10 h minus the elapsed time.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Serialize;
use x32_engine::meters::LevelBank;
use x32_engine::record::{InstallError, RecordTap};
use x32_model::{ParamId, ParamStore, ORIGIN_LOCAL};

use crate::taps::TapSpec;
use crate::wav::{SampleFormat, WavWriter};

/// Ring capacity per recording, in seconds of audio.
pub const RING_SECONDS: f64 = 4.0;
/// How often the writer drains the ring.
pub const WRITER_INTERVAL: Duration = Duration::from_millis(20);
/// How often a growing file's header is patched (readable while recording).
pub const HEADER_EVERY: Duration = Duration::from_secs(2);
/// Rate used when no console has attached yet.
pub const DEFAULT_RATE: u32 = 48_000;
/// Directory under the state dir.
pub const RECORDINGS_DIR: &str = "recordings";
/// Feed slot of the control-socket recorder.
pub const SLOT_CONTROL: usize = 0;
/// Feed slot of the USB recorder emulation.
pub const SLOT_USB: usize = 1;
/// How often the USB recorder polls the store.
pub const USB_POLL: Duration = Duration::from_millis(50);
/// `rtime` reported by the USB recorder: this minus the elapsed time (\[L\]).
pub const USB_CAPACITY_S: i32 = 36_000;

// ---- commands ------------------------------------------------------------------------------------

/// A parsed `record start` request.
#[derive(Debug, Clone, PartialEq)]
pub struct StartRequest {
    pub taps: Vec<TapSpec>,
    pub format: SampleFormat,
    /// Directory, or a `.wav` file for a single tap (`None`: a new directory under
    /// `<state-dir>/recordings`).
    pub path: Option<PathBuf>,
}

/// Whether `tok` starts the path argument: `/...`, `~...`, `./...`, or a Windows drive
/// (`C:\...`, `C:/...`) or UNC (`\\host\...`) path. No tap name looks like any of these.
fn is_path(tok: &str) -> bool {
    let b = tok.as_bytes();
    let drive =
        b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    tok.starts_with(['/', '~', '.']) || tok.starts_with("\\\\") || drive
}

fn expand_home(p: &str) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(rest))
            .unwrap_or_else(|| PathBuf::from(p)),
        None => PathBuf::from(p),
    }
}

impl StartRequest {
    /// `<tap>... [f32|s24] [path]` (see the module docs).
    pub fn parse(args: &str) -> Result<Self, String> {
        let args = args.trim();
        let (head, path) = match args.split_whitespace().find(|t| is_path(t)) {
            Some(first) => {
                let at = args.find(first).unwrap_or(args.len());
                (&args[..at], Some(expand_home(args[at..].trim())))
            }
            None => (args, None),
        };
        let mut taps = Vec::new();
        let mut format = None;
        for t in head.split([' ', '\t', ',']).filter(|t| !t.is_empty()) {
            match t.to_ascii_lowercase().as_str() {
                "f32" | "float" | "float32" | "s24" | "pcm24" | "int24" => {
                    format = SampleFormat::parse(t);
                }
                _ => taps.push(TapSpec::parse(t)?),
            }
        }
        if taps.is_empty() {
            return Err("record start needs at least one tap (mainlr, bus/01-02, rec, ...)".into());
        }
        let mut names = std::collections::HashSet::new();
        for t in &taps {
            if !names.insert(t.file_name()) {
                return Err(format!("tap {} given twice", t.name));
            }
        }
        if let Some(p) = &path {
            if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")) && taps.len() > 1 {
                return Err("a .wav file path takes one tap; give a directory for several".into());
            }
        }
        Ok(Self {
            taps,
            format: format.unwrap_or(SampleFormat::S24),
            path,
        })
    }
}

/// A `record` control command.
#[derive(Debug, Clone, PartialEq)]
pub enum RecordCommand {
    Start(StartRequest),
    Stop,
    Pause,
    Resume,
    Status,
}

impl RecordCommand {
    /// `start <taps> [format] [path] | stop | pause | resume | status` (empty: status).
    pub fn parse(arg: &str) -> Result<Self, String> {
        let arg = arg.trim();
        let (verb, rest) = match arg.split_once(char::is_whitespace) {
            Some((v, r)) => (v, r.trim()),
            None => (arg, ""),
        };
        let bare = |c: RecordCommand| {
            if rest.is_empty() {
                Ok(c)
            } else {
                Err(format!("record {verb} takes no argument"))
            }
        };
        match verb {
            "start" => StartRequest::parse(rest).map(RecordCommand::Start),
            "stop" => bare(RecordCommand::Stop),
            "pause" => bare(RecordCommand::Pause),
            "resume" => bare(RecordCommand::Resume),
            "status" | "" => bare(RecordCommand::Status),
            v => Err(format!(
                "unknown record command {v:?} (start <taps> [f32|s24] [path] | stop | pause | \
                 resume | status)"
            )),
        }
    }
}

// ---- writer --------------------------------------------------------------------------------------

#[derive(Default)]
struct Progress {
    frames: AtomicU64,
    error: Mutex<Option<String>>,
}

/// Frames drained per writer step.
const CHUNK: usize = 8192;

fn writer_loop(
    tap: &RecordTap,
    mut files: Vec<(WavWriter, Range<usize>)>,
    stop: &AtomicBool,
    progress: &Progress,
    interval: Duration,
) -> Result<u64, String> {
    let ch = tap.channels();
    let mut inter = Vec::with_capacity(CHUNK * ch);
    let mut buf = Vec::with_capacity(CHUNK * ch);
    let mut last_hdr = Instant::now();
    loop {
        // read `stop` before draining: everything captured before it was set is drained
        let done = stop.load(Acquire);
        loop {
            inter.clear();
            let n = tap.drain(&mut inter, CHUNK);
            if n == 0 {
                break;
            }
            for (w, lanes) in &mut files {
                buf.clear();
                for f in inter.chunks_exact(ch) {
                    buf.extend_from_slice(&f[lanes.clone()]);
                }
                w.write_interleaved(&buf).map_err(|e| e.to_string())?;
            }
            progress.frames.fetch_add(n as u64, Relaxed);
            if n < CHUNK {
                break;
            }
        }
        if last_hdr.elapsed() >= HEADER_EVERY {
            last_hdr = Instant::now();
            for (w, _) in &mut files {
                w.flush_header().map_err(|e| e.to_string())?;
            }
        }
        if done {
            break;
        }
        std::thread::park_timeout(interval);
    }
    let mut frames = 0;
    for (w, _) in files {
        frames = w.finish().map_err(|e| e.to_string())?;
    }
    Ok(frames)
}

// ---- one recording -------------------------------------------------------------------------------

/// Recorder tuning (tests shrink the ring and slow the writer to provoke overruns).
#[derive(Debug, Clone)]
pub struct RecorderConfig {
    pub ring_seconds: f64,
    pub writer_interval: Duration,
}

impl Default for RecorderConfig {
    fn default() -> Self {
        Self {
            ring_seconds: RING_SECONDS,
            writer_interval: WRITER_INTERVAL,
        }
    }
}

struct Session {
    slot: usize,
    tap: Arc<RecordTap>,
    taps: Vec<String>,
    files: Vec<PathBuf>,
    format: SampleFormat,
    rate: u32,
    stop: Arc<AtomicBool>,
    progress: Arc<Progress>,
    writer: JoinHandle<Result<u64, String>>,
}

/// What a finished recording did.
#[derive(Debug, Clone, PartialEq)]
pub struct Finished {
    pub files: Vec<PathBuf>,
    pub frames: u64,
    pub rate: u32,
    pub dropped_frames: u64,
    pub overruns: u64,
    pub error: Option<String>,
}

impl Finished {
    /// One line: `recorded 12.5 s, 2 file(s): /x/mainlr.wav ...[, N frames DROPPED]`.
    pub fn summary(&self) -> String {
        if let Some(e) = &self.error {
            return format!("recording failed: {e}");
        }
        let mut s = format!(
            "recorded {:.1} s ({} frames), {} file(s): {}",
            self.frames as f64 / self.rate.max(1) as f64,
            self.frames,
            self.files.len(),
            self.files
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(" ")
        );
        if self.dropped_frames > 0 {
            s.push_str(&format!(
                ", {} frames DROPPED in {} block(s) (writer too slow)",
                self.dropped_frames, self.overruns
            ));
        }
        s
    }
}

fn format_name(f: SampleFormat) -> &'static str {
    match f {
        SampleFormat::F32 => "f32",
        SampleFormat::S24 => "s24",
    }
}

impl Session {
    fn open(
        bank: &LevelBank,
        slot: usize,
        specs: &[TapSpec],
        files: Vec<PathBuf>,
        format: SampleFormat,
        cfg: &RecorderConfig,
    ) -> Result<Self, String> {
        let feed = bank.record();
        if feed.tap(slot).is_some() {
            return Err("already recording".into());
        }
        let topo = feed.topology().ok_or(
            "no audio session yet: start the audio engine (driver or --dummy-clock) first",
        )?;
        let rate = match feed.sample_rate() {
            0 => DEFAULT_RATE,
            r => r,
        };
        let mut ports = Vec::new();
        let mut writers = Vec::new();
        for (spec, path) in specs.iter().zip(&files) {
            if let Some(d) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
                std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
            }
            let w = WavWriter::create_as(path, spec.width() as u16, rate, format)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            let lanes = ports.len()..ports.len() + spec.width();
            ports.extend(spec.ports(&topo));
            writers.push((w, lanes));
        }
        let ring = ((rate as f64 * cfg.ring_seconds) as usize).max(4 * feed.block().max(64));
        let tap = RecordTap::new(ports, ring);
        let stop = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Progress::default());
        let (t2, s2, p2, iv) = (
            tap.clone(),
            stop.clone(),
            progress.clone(),
            cfg.writer_interval,
        );
        let writer = std::thread::Builder::new()
            .name("x32-rec-writer".into())
            .spawn(move || {
                let r = writer_loop(&t2, writers, &s2, &p2, iv);
                if let Err(e) = &r {
                    *p2.error.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.clone());
                }
                r
            })
            .map_err(|e| format!("writer thread: {e}"))?;
        let session = Self {
            slot,
            tap: tap.clone(),
            taps: specs.iter().map(|s| s.name.clone()).collect(),
            files,
            format,
            rate,
            stop,
            progress,
            writer,
        };
        if let Err(e) = feed.install(slot, tap) {
            // never installed: end the writer without touching the slot's current tap
            session.stop.store(true, Release);
            session.writer.thread().unpark();
            let _ = session.writer.join();
            return Err(match e {
                InstallError::Busy => "already recording".into(),
                InstallError::BadSlot => "bad record slot".into(),
            });
        }
        Ok(session)
    }

    fn seconds(&self) -> f64 {
        self.tap.pushed_frames() as f64 / self.rate as f64
    }

    fn error(&self, bank: &LevelBank) -> Option<String> {
        if let Some(e) = self.progress.error.lock().ok().and_then(|e| e.clone()) {
            return Some(e);
        }
        let r = bank.record().sample_rate();
        (r != 0 && r != self.rate).then(|| {
            format!(
                "the audio session now runs at {r} Hz, the files are {} Hz: stop and start again",
                self.rate
            )
        })
    }

    fn finish(self, bank: &LevelBank) -> Finished {
        // after `remove` every captured block is in the ring and nothing more arrives
        bank.record().remove(self.slot);
        self.stop.store(true, Release);
        self.writer.thread().unpark();
        let res = self
            .writer
            .join()
            .unwrap_or_else(|_| Err("writer panicked".into()));
        Finished {
            files: self.files,
            frames: *res.as_ref().unwrap_or(&self.progress.frames.load(Relaxed)),
            rate: self.rate,
            dropped_frames: self.tap.dropped_frames(),
            overruns: self.tap.overruns(),
            error: res.err(),
        }
    }
}

// ---- status --------------------------------------------------------------------------------------

/// `status.json` `record` (X051).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct RecordReport {
    /// Control-socket recorder: `off`, `recording` or `paused`.
    pub state: String,
    /// Taps being recorded (canonical names, `mainlr`, `bus/01-02`).
    pub taps: Vec<String>,
    /// Files being written.
    pub files: Vec<String>,
    /// `s24` or `f32`.
    pub format: String,
    pub sample_rate: u32,
    /// Seconds captured.
    pub seconds: f64,
    /// Frames dropped because the writer fell behind (never blocks the audio thread).
    pub dropped_frames: u64,
    /// Blocks dropped.
    pub overruns: u64,
    pub error: Option<String>,
    /// Summary of the last finished recording.
    pub last: Option<String>,
    /// The X32 USB recorder emulation.
    pub usb: UsbReport,
}

/// `status.json` `record.usb`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct UsbReport {
    /// `STOP`, `REC` or `PAUSE`.
    pub state: String,
    /// File being written.
    pub file: Option<String>,
    pub seconds: f64,
    pub dropped_frames: u64,
    pub error: Option<String>,
    /// Summary of the last finished USB recording.
    pub last: Option<String>,
}

// ---- recorder ------------------------------------------------------------------------------------

#[derive(Default)]
struct Slot {
    session: Option<Session>,
    last: Option<String>,
}

/// The daemon's recorder (control threads). Cheap to share (`Arc`).
pub struct Recorder {
    bank: Arc<LevelBank>,
    root: PathBuf,
    cfg: RecorderConfig,
    slots: [Mutex<Slot>; 2],
}

/// UTC `yyyymmdd-hhmmss` of `secs` since the Unix epoch.
pub fn utc_stamp(secs: u64) -> String {
    let z = (secs / 86_400) as i64 + 719_468;
    let rem = secs % 86_400;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    format!(
        "{y:04}{m:02}{d:02}-{:02}{:02}{:02}",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

fn now_stamp() -> String {
    utc_stamp(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
    )
}

/// `base`, or `base-2`, `base-3`, ... (the first that does not exist; `ext` appended).
fn unique(dir: &Path, base: &str, ext: &str) -> PathBuf {
    let mut p = dir.join(format!("{base}{ext}"));
    let mut k = 2;
    while p.exists() {
        p = dir.join(format!("{base}-{k}{ext}"));
        k += 1;
    }
    p
}

impl Recorder {
    /// A recorder capturing from consoles that publish into `bank`, writing under
    /// `<state_dir>/recordings`.
    pub fn new(bank: Arc<LevelBank>, state_dir: &Path) -> Arc<Self> {
        Self::with_config(bank, state_dir, RecorderConfig::default())
    }

    /// [`Recorder::new`] with explicit tuning.
    pub fn with_config(bank: Arc<LevelBank>, state_dir: &Path, cfg: RecorderConfig) -> Arc<Self> {
        Arc::new(Self {
            bank,
            root: state_dir.join(RECORDINGS_DIR),
            cfg,
            slots: Default::default(),
        })
    }

    /// `<state-dir>/recordings`.
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn slot(&self, k: usize) -> MutexGuard<'_, Slot> {
        self.slots[k].lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Start a control-socket recording. Returns a description.
    pub fn start(&self, req: &StartRequest) -> Result<String, String> {
        let mut st = self.slot(SLOT_CONTROL);
        if st.session.is_some() {
            return Err("already recording (record stop first)".into());
        }
        let files: Vec<PathBuf> = match &req.path {
            Some(p) if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")) => {
                vec![p.clone()]
            }
            Some(d) => req.taps.iter().map(|t| d.join(t.file_name())).collect(),
            None => {
                let d = unique(&self.root, &now_stamp(), "");
                req.taps.iter().map(|t| d.join(t.file_name())).collect()
            }
        };
        let s = Session::open(
            &self.bank,
            SLOT_CONTROL,
            &req.taps,
            files,
            req.format,
            &self.cfg,
        )?;
        let msg = format!(
            "recording {} ({}, {} Hz) to {}",
            s.taps.join(" "),
            format_name(s.format),
            s.rate,
            s.files
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(" ")
        );
        st.session = Some(s);
        Ok(msg)
    }

    /// Stop the control-socket recording and finalize its files.
    pub fn stop(&self) -> Result<Finished, String> {
        let mut st = self.slot(SLOT_CONTROL);
        let s = st.session.take().ok_or("not recording")?;
        let f = s.finish(&self.bank);
        st.last = Some(f.summary());
        Ok(f)
    }

    /// Pause / resume the control-socket recording.
    pub fn pause(&self, on: bool) -> Result<String, String> {
        let st = self.slot(SLOT_CONTROL);
        let s = st.session.as_ref().ok_or("not recording")?;
        s.tap.set_paused(on);
        Ok(format!(
            "{} at {:.1} s",
            if on { "paused" } else { "recording" },
            s.seconds()
        ))
    }

    /// Whether the control-socket recorder runs (paused included).
    pub fn is_recording(&self) -> bool {
        self.slot(SLOT_CONTROL).session.is_some()
    }

    /// One line for the control socket.
    pub fn status_line(&self) -> String {
        let r = self.report();
        match r.state.as_str() {
            "off" => match &r.last {
                Some(l) => format!("rec off (last: {l})"),
                None => "rec off".into(),
            },
            s => {
                let mut l = format!(
                    "{s} {:.1} s: {} -> {}, dropped {} frames",
                    r.seconds,
                    r.taps.join(" "),
                    r.files.join(" "),
                    r.dropped_frames
                );
                if let Some(e) = &r.error {
                    l.push_str(&format!(", ERROR {e}"));
                }
                l
            }
        }
    }

    /// Execute a `record` control command.
    pub fn execute(&self, cmd: &RecordCommand) -> Result<String, String> {
        match cmd {
            RecordCommand::Start(r) => self.start(r),
            RecordCommand::Stop => self.stop().map(|f| f.summary()),
            RecordCommand::Pause => self.pause(true),
            RecordCommand::Resume => self.pause(false),
            RecordCommand::Status => Ok(self.status_line()),
        }
    }

    /// Machine-readable state (`status.json` `record`).
    pub fn report(&self) -> RecordReport {
        let mut r = RecordReport {
            state: "off".into(),
            ..RecordReport::default()
        };
        {
            let st = self.slot(SLOT_CONTROL);
            r.last = st.last.clone();
            if let Some(s) = &st.session {
                r.state = if s.tap.is_paused() {
                    "paused"
                } else {
                    "recording"
                }
                .into();
                r.taps = s.taps.clone();
                r.files = s.files.iter().map(|p| p.display().to_string()).collect();
                r.format = format_name(s.format).into();
                r.sample_rate = s.rate;
                r.seconds = s.seconds();
                r.dropped_frames = s.tap.dropped_frames();
                r.overruns = s.tap.overruns();
                r.error = s.error(&self.bank);
            }
        }
        let st = self.slot(SLOT_USB);
        r.usb = UsbReport {
            state: "STOP".into(),
            last: st.last.clone(),
            ..UsbReport::default()
        };
        if let Some(s) = &st.session {
            r.usb.state = if s.tap.is_paused() { "PAUSE" } else { "REC" }.into();
            r.usb.file = s.files.first().map(|p| p.display().to_string());
            r.usb.seconds = s.seconds();
            r.usb.dropped_frames = s.tap.dropped_frames();
            r.usb.error = s.error(&self.bank);
        }
        r
    }

    // -- USB recorder slot --

    /// Start a USB recording of the `rec` tap (paused if `paused`). Returns the file.
    fn usb_start(&self, paused: bool) -> Result<PathBuf, String> {
        let mut st = self.slot(SLOT_USB);
        if let Some(s) = &st.session {
            s.tap.set_paused(paused);
            return Ok(s.files[0].clone());
        }
        let dir = self.root.join("usb");
        let file = unique(&dir, &format!("R_{}", now_stamp()), ".wav");
        let spec = TapSpec::parse("rec")?;
        let s = Session::open(
            &self.bank,
            SLOT_USB,
            &[spec],
            vec![file.clone()],
            SampleFormat::S24,
            &self.cfg,
        )?;
        s.tap.set_paused(paused);
        st.session = Some(s);
        Ok(file)
    }

    fn usb_pause(&self, on: bool) -> bool {
        let st = self.slot(SLOT_USB);
        st.session.as_ref().map(|s| s.tap.set_paused(on)).is_some()
    }

    fn usb_stop(&self) -> Option<Finished> {
        let mut st = self.slot(SLOT_USB);
        let f = st.session.take()?.finish(&self.bank);
        st.last = Some(f.summary());
        Some(f)
    }

    /// Seconds recorded by the USB recorder (`None`: not recording).
    fn usb_seconds(&self) -> Option<f64> {
        self.slot(SLOT_USB).session.as_ref().map(|s| s.seconds())
    }

    /// Finalize every running recording (daemon shutdown).
    pub fn shutdown(&self) {
        let _ = self.stop();
        self.usb_stop();
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ---- X32 USB recorder emulation ------------------------------------------------------------------

/// `/-stat/tape/state` values (USB stick recorder).
pub mod tape {
    pub const STOP: i32 = 0;
    pub const PPAUSE: i32 = 1;
    pub const PLAY: i32 = 2;
    pub const RPAUSE: i32 = 3;
    pub const REC: i32 = 4;
}

/// `/-stat/urec/state` values (X-Live SD recorder).
pub mod urec {
    pub const STOP: i32 = 0;
    pub const PPAUSE: i32 = 1;
    pub const PLAY: i32 = 2;
    pub const REC: i32 = 3;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Device {
    Tape,
    Urec,
}

struct UsbIds {
    tape_state: ParamId,
    tape_title: ParamId,
    tape_path: ParamId,
    tape_etime: ParamId,
    tape_rtime: ParamId,
    urec_state: ParamId,
    urec_etime: ParamId,
    urec_rtime: ParamId,
    usbmounted: ParamId,
}

impl UsbIds {
    fn new(store: &ParamStore) -> Option<Self> {
        let s = store.schema();
        let p = |path: &str| s.lookup_param(path);
        Some(Self {
            tape_state: p("/-stat/tape/state")?,
            tape_title: p("/-stat/tape/title")?,
            tape_path: p("/-stat/tape/path")?,
            tape_etime: p("/-stat/tape/etime")?,
            tape_rtime: p("/-stat/tape/rtime")?,
            urec_state: p("/-stat/urec/state")?,
            urec_etime: p("/-stat/urec/etime")?,
            urec_rtime: p("/-stat/urec/rtime")?,
            usbmounted: p("/-stat/usbmounted")?,
        })
    }
}

struct UsbWorker {
    rec: Arc<Recorder>,
    store: Arc<ParamStore>,
    ids: UsbIds,
    tape: i32,
    urec: i32,
    /// Which panel started the running recording.
    owner: Option<Device>,
    shown_s: i64,
    log: Arc<dyn Fn(&str) + Send + Sync>,
}

impl UsbWorker {
    fn set(&self, id: ParamId, v: i32) {
        let _ = self.store.set_raw(id, v, ORIGIN_LOCAL);
    }

    fn set_state(&mut self, d: Device, v: i32) {
        match d {
            Device::Tape => {
                self.set(self.ids.tape_state, v);
                self.tape = v;
            }
            Device::Urec => {
                self.set(self.ids.urec_state, v);
                self.urec = v;
            }
        }
    }

    /// Write elapsed / remaining time (forced, or when the second changed).
    fn show_time(&mut self, secs: f64, force: bool) {
        let s = secs.floor() as i64;
        if !force && s == self.shown_s {
            return;
        }
        self.shown_s = s;
        let s = s.clamp(0, 35_999) as i32;
        let rest = (USB_CAPACITY_S - s).clamp(0, 35_999);
        self.set(self.ids.tape_etime, s);
        self.set(self.ids.tape_rtime, rest);
        self.set(self.ids.urec_etime, s * 1000);
        self.set(self.ids.urec_rtime, rest * 1000);
    }

    fn set_file(&self, name: &str) {
        let name: String = name.chars().take(32).collect();
        let _ = self.store.set_str(self.ids.tape_path, &name, ORIGIN_LOCAL);
        let title = name.strip_suffix(".wav").unwrap_or(&name).to_string();
        let _ = self
            .store
            .set_str(self.ids.tape_title, &title, ORIGIN_LOCAL);
    }

    fn record(&mut self, d: Device, paused: bool) {
        let fresh = self.owner.is_none();
        match self.rec.usb_start(paused) {
            Ok(file) => {
                if fresh {
                    self.owner = Some(d);
                    let name = file
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    self.set_file(&name);
                    self.show_time(0.0, true);
                    (self.log)(&format!("usb recorder: recording {}", file.display()));
                }
            }
            Err(e) => {
                (self.log)(&format!("usb recorder: {e}"));
                self.set_state(d, 0);
            }
        }
    }

    fn stop(&mut self) {
        if let Some(f) = self.rec.usb_stop() {
            (self.log)(&format!("usb recorder: {}", f.summary()));
        }
        if self.owner.take().is_some() {
            // both panels show STOP
            self.set_state(Device::Tape, tape::STOP);
            self.set_state(Device::Urec, urec::STOP);
        }
        self.show_time(0.0, true);
    }

    fn on_tape(&mut self, v: i32) {
        match v {
            tape::REC => self.record(Device::Tape, false),
            tape::RPAUSE => self.record(Device::Tape, true),
            tape::STOP => self.stop(),
            _ => {
                // playback / wind: not emulated
                self.stop();
                self.set_state(Device::Tape, tape::STOP);
            }
        }
    }

    fn on_urec(&mut self, v: i32) {
        match v {
            urec::REC => self.record(Device::Urec, false),
            urec::PPAUSE if self.owner.is_some() => {
                self.rec.usb_pause(true);
            }
            urec::STOP => self.stop(),
            _ => {
                self.stop();
                self.set_state(Device::Urec, urec::STOP);
            }
        }
    }

    fn poll(&mut self) {
        let t = self.store.get_raw(self.ids.tape_state);
        if t != self.tape {
            self.tape = t;
            self.on_tape(t);
        }
        let u = self.store.get_raw(self.ids.urec_state);
        if u != self.urec {
            self.urec = u;
            self.on_urec(u);
        }
        match self.rec.usb_seconds() {
            Some(s) => self.show_time(s, false),
            None if self.owner.is_some() => {
                // finished elsewhere (shutdown): reflect STOP
                self.owner = None;
                self.set_state(Device::Tape, 0);
                self.set_state(Device::Urec, 0);
            }
            None => {}
        }
    }
}

/// The X32 USB recorder emulation (see the module docs): a thread polling the store's
/// `/-stat/tape/state` and `/-stat/urec/state` every [`USB_POLL`]. Stops (and finalizes the
/// USB recording) when dropped.
pub struct UsbRecorder {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    rec: Arc<Recorder>,
}

impl UsbRecorder {
    /// Start the emulation on `store`: resets the recorder state to STOP, reports a mounted
    /// USB stick, then follows the panel. `log` gets one line per recording.
    pub fn start(
        rec: Arc<Recorder>,
        store: Arc<ParamStore>,
        log: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Result<Self, String> {
        let ids = UsbIds::new(&store).ok_or("schema: /-stat/tape, /-stat/urec missing")?;
        let mut w = UsbWorker {
            rec: rec.clone(),
            store,
            ids,
            tape: 0,
            urec: 0,
            owner: None,
            shown_s: -1,
            log,
        };
        w.set_state(Device::Tape, 0);
        w.set_state(Device::Urec, 0);
        w.set(w.ids.usbmounted, 1);
        w.show_time(0.0, true);
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        let thread = std::thread::Builder::new()
            .name("x32-usb-rec".into())
            .spawn(move || {
                while !s2.load(Relaxed) {
                    w.poll();
                    std::thread::park_timeout(USB_POLL);
                }
                w.stop();
            })
            .map_err(|e| format!("usb recorder thread: {e}"))?;
        Ok(Self {
            stop,
            thread: Some(thread),
            rec,
        })
    }

    /// The recorder behind it.
    pub fn recorder(&self) -> &Arc<Recorder> {
        &self.rec
    }
}

impl Drop for UsbRecorder {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests;
