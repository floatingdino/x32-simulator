//! Engineer tools (X056): loudness metering of a selectable tap and a reference track A/B on the
//! control-room outputs, for mastering-style feedback while mixing.
//!
//! ```text
//! RT (engine) ── LoudnessFeed ring (x32_engine::loudness, tap: main LR by default)
//!                     │
//! x32-loudness thread: LoudnessAnalyser::poll every 20 ms (LUFS M/S/I, LRA, TP, PLR, corr.)
//!                     │
//! main loop: Engineer::tick ─▶ status.json `loudness`, control socket `loudness ...`
//!            Engineer::tick ─▶ reference gain (trim + loudness match + monitor level / dim)
//!            reference load: x32-loudness-load thread decodes the WAV, measures it, resamples it
//!            to the session rate ─▶ ReferenceControl::load ─▶ HostRouter player (cr / phones)
//! ```
//!
//! Control commands (see [`LoudnessCommand::parse`], [`ReferenceCommand::parse`]):
//!
//! ```text
//! loudness | loudness status    -> JSON LoudnessReport (also status.json "loudness")
//! loudness reset                -> restart integrated / LRA / maxima / true-peak max
//! loudness source [<tap>]       -> main | mc | mon | bus N | bus N-N+1 | mtx N | mtx N-N+1
//! reference | reference status  -> JSON ReferenceReport
//! reference load <path.wav>     -> decode (background) into memory; absolute path
//! reference unload
//! reference on | off | toggle   -> the reference replaces the monitor on cr / phones
//! reference match on | off      -> loudness-match: gain = mix I - reference I
//! reference trim <dB>           -> extra reference gain (-40 .. +20 dB)
//! reference restart             -> play from the start
//! ```
//!
//! * The analyser measures the post-fader tap of the console (main LR: what leaves the console);
//!   the reference never reaches it (the reference only exists on the cr / phones host lanes).
//! * Reference gain = trim + match (when on and both integrated values exist) + the monitor's
//!   `/config/solo/level` and `dim` (x `dimatt`), so the CR level knob and DIM act on the
//!   reference as on the mix. Talkback dim, mono and the monitor delay do not apply to it.
//! * WAV only (PCM 8/16/24/32, float 32/64, RF64; x32-render's reader); mono plays on both
//!   sides, more than two channels: the first two. At most [`MAX_REFERENCE_S`] seconds.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use serde::Serialize;
use x32_engine::loudness::{
    programme_loudness, LoudnessAnalyser, LoudnessReading, LoudnessTap, ProgrammeLoudness,
};
use x32_engine::meters::LevelBank;
use x32_hostio::{Clip, ReferenceControl, ReferenceDeck};
use x32_model::{ParamId, ParamStore, Value, FADER_MIN_DB};

// the shared WAV reader (moved into the x32-sim library by X051)
use x32_sim::wav;

/// Analysis period of the `x32-loudness` thread.
pub const ANALYSIS_PERIOD: Duration = Duration::from_millis(20);
/// Longest reference track (s).
pub const MAX_REFERENCE_S: f64 = 30.0 * 60.0;
/// Reference trim range (dB).
pub const TRIM_RANGE_DB: (f64, f64) = (-40.0, 20.0);

/// `loudness ...` control commands.
#[derive(Debug, Clone, PartialEq)]
pub enum LoudnessCommand {
    Status,
    Reset,
    /// `None`: query.
    Source(Option<LoudnessTap>),
}

impl LoudnessCommand {
    /// Parse the argument of `loudness`.
    pub fn parse(arg: &str) -> Result<Self, String> {
        let (op, rest) = split(arg);
        match op {
            "" | "status" => Ok(LoudnessCommand::Status),
            "reset" => Ok(LoudnessCommand::Reset),
            "source" if rest.is_empty() => Ok(LoudnessCommand::Source(None)),
            "source" => LoudnessTap::parse(rest).map(|t| LoudnessCommand::Source(Some(t))),
            o => Err(format!(
                "unknown loudness operation {o:?} (status, reset, source)"
            )),
        }
    }
}

/// `reference ...` control commands.
#[derive(Debug, Clone, PartialEq)]
pub enum ReferenceCommand {
    Status,
    Load(PathBuf),
    Unload,
    /// `None`: toggle.
    On(Option<bool>),
    Match(bool),
    Trim(f64),
    Restart,
}

fn split(arg: &str) -> (&str, &str) {
    let arg = arg.trim();
    match arg.split_once(char::is_whitespace) {
        Some((a, b)) => (a, b.trim()),
        None => (arg, ""),
    }
}

fn on_off(s: &str) -> Result<bool, String> {
    match s {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err(format!("expected on or off, not {s:?}")),
    }
}

impl ReferenceCommand {
    /// Parse the argument of `reference`.
    pub fn parse(arg: &str) -> Result<Self, String> {
        let (op, rest) = split(arg);
        match op {
            "" | "status" => Ok(ReferenceCommand::Status),
            "load" if rest.is_empty() => Err("reference load needs a path".into()),
            "load" => {
                let p = PathBuf::from(rest);
                if !p.is_absolute() {
                    return Err(format!(
                        "reference load needs an absolute path, not {rest:?}"
                    ));
                }
                Ok(ReferenceCommand::Load(p))
            }
            "unload" => Ok(ReferenceCommand::Unload),
            "on" | "off" => on_off(op).map(|b| ReferenceCommand::On(Some(b))),
            "toggle" => Ok(ReferenceCommand::On(None)),
            "match" => on_off(rest).map(ReferenceCommand::Match),
            "trim" => {
                let db: f64 = rest
                    .trim_end_matches("dB")
                    .trim_end_matches("db")
                    .trim()
                    .parse()
                    .map_err(|_| format!("reference trim needs dB, not {rest:?}"))?;
                if !(TRIM_RANGE_DB.0..=TRIM_RANGE_DB.1).contains(&db) {
                    return Err(format!(
                        "reference trim {db} dB out of range {} .. {} dB",
                        TRIM_RANGE_DB.0, TRIM_RANGE_DB.1
                    ));
                }
                Ok(ReferenceCommand::Trim(db))
            }
            "restart" => Ok(ReferenceCommand::Restart),
            o => Err(format!(
                "unknown reference operation {o:?} (status, load, unload, on, off, toggle, match, \
                 trim, restart)"
            )),
        }
    }
}

fn r2(v: Option<f64>) -> Option<f64> {
    v.map(|x| (x * 100.0).round() / 100.0)
}

/// `status.json` `loudness` (X056).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct LoudnessReport {
    /// The analysed tap (`main`, `bus 1-2`, ...; empty: capture off).
    pub source: String,
    /// An audio session feeds the analyser.
    pub attached: bool,
    pub rate: u32,
    /// Audio analysed since the last reset (s).
    pub seconds: f64,
    /// LUFS (`null` until measurable / silence).
    pub momentary: Option<f64>,
    pub short_term: Option<f64>,
    pub integrated: Option<f64>,
    /// Loudness range (LU).
    pub lra: Option<f64>,
    pub momentary_max: Option<f64>,
    pub short_term_max: Option<f64>,
    /// True peak of the last second (dBTP).
    pub true_peak: Option<f64>,
    /// True peak since the reset (dBTP).
    pub true_peak_max: Option<f64>,
    /// Peak-to-loudness ratio (LU).
    pub plr: Option<f64>,
    /// Phase correlation -1..+1 (stereo taps).
    pub correlation: Option<f64>,
    /// Times the analyser fell behind and lost audio.
    pub lapped: u64,
    /// Reference track A/B.
    pub reference: ReferenceReport,
}

impl LoudnessReport {
    fn new(r: &LoudnessReading, attached: bool, reference: ReferenceReport) -> Self {
        Self {
            source: r.tap.map(|t| t.to_string()).unwrap_or_default(),
            attached,
            rate: r.rate,
            seconds: (r.seconds * 10.0).round() / 10.0,
            momentary: r2(r.momentary),
            short_term: r2(r.short_term),
            integrated: r2(r.integrated),
            lra: r2(r.lra),
            momentary_max: r2(r.momentary_max),
            short_term_max: r2(r.short_term_max),
            true_peak: r2(r.true_peak),
            true_peak_max: r2(r.true_peak_max),
            plr: r2(r.plr),
            correlation: r2(r.correlation),
            lapped: r.lapped,
            reference,
        }
    }
}

/// `status.json` `loudness.reference` (X056).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ReferenceReport {
    /// `empty`, `loading`, `ready` or `error`.
    pub state: String,
    pub path: Option<String>,
    /// File name.
    pub name: Option<String>,
    pub error: Option<String>,
    /// Switched on (replaces the monitor on cr / phones).
    pub on: bool,
    /// The cr / phones lanes carry the reference right now (a session is running).
    pub engaged: bool,
    /// Loudness match on.
    pub matched: bool,
    pub trim_db: f64,
    /// Loudness-match gain (mix I - reference I; `null`: off or not measurable yet).
    pub match_db: Option<f64>,
    /// Reference gain relative to the file: trim + match (dB; the monitor level comes on top).
    pub gain_db: f64,
    /// The track's integrated loudness (LUFS), LRA (LU) and true-peak max (dBTP).
    pub integrated: Option<f64>,
    pub lra: Option<f64>,
    pub true_peak_max: Option<f64>,
    /// Length (s).
    pub seconds: f64,
    /// Loop position (s).
    pub position_s: f64,
    /// The file's sample rate (playback is converted to the session rate).
    pub file_rate: u32,
}

/// A decoded reference.
struct Decoded {
    clip: Clip,
    file_rate: u32,
    loudness: ProgrammeLoudness,
}

/// Decode a WAV into a stereo clip at `rate` (0: the file's rate) and measure it. Off-RT.
fn decode(path: &Path, rate: u32) -> Result<Decoded, String> {
    let e = |x: std::io::Error| format!("{}: {x}", path.display());
    let mut r = wav::WavReader::open(path).map_err(e)?;
    let info = r.info();
    let ch = info.channels.max(1) as usize;
    if info.frames as f64 / info.sample_rate.max(1) as f64 > MAX_REFERENCE_S {
        return Err(format!(
            "{}: longer than {} minutes",
            path.display(),
            MAX_REFERENCE_S / 60.0
        ));
    }
    let n = info.frames as usize;
    let (mut l, mut rr) = (Vec::with_capacity(n), Vec::with_capacity(n));
    let mut buf = vec![0.0f32; 8192 * ch];
    loop {
        let k = r.read_interleaved(&mut buf).map_err(e)?;
        if k == 0 {
            break;
        }
        for f in buf[..k * ch].chunks_exact(ch) {
            l.push(f[0]);
            rr.push(if ch > 1 { f[1] } else { f[0] });
        }
    }
    if l.is_empty() {
        return Err(format!("{}: no audio", path.display()));
    }
    let loudness = programme_loudness(&l, &rr, info.sample_rate as f64);
    let clip = Clip::new(l, rr, info.sample_rate);
    let clip = if rate > 0 { clip.resampled(rate) } else { clip };
    Ok(Decoded {
        clip,
        file_rate: info.sample_rate,
        loudness,
    })
}

/// Probe a WAV header (fast, synchronous: errors reach the client at once).
fn probe(path: &Path) -> Result<wav::WavInfo, String> {
    wav::WavReader::open(path)
        .map(|r| r.info())
        .map_err(|x| format!("{}: {x}", path.display()))
}

struct Loading {
    rx: Receiver<Result<Decoded, String>>,
    /// Re-conversion after a rate change: keep the position, keep the old clip on error.
    reconvert: bool,
}

/// The monitor's level / dim parameters (reference gain follows the CR level knob).
#[derive(Clone, Copy)]
struct MonIds {
    level: ParamId,
    dim: ParamId,
    dimatt: ParamId,
}

/// The engineer tools of the daemon (main thread; owns the analysis thread).
pub struct Engineer {
    bank: Arc<LevelBank>,
    analyser: Arc<Mutex<LoudnessAnalyser>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    store: Option<Arc<ParamStore>>,
    mon: Option<MonIds>,
    reference: ReferenceControl,
    path: Option<PathBuf>,
    loading: Option<Loading>,
    error: Option<String>,
    track: Option<(ProgrammeLoudness, u32)>,
    on: bool,
    matched: bool,
    trim_db: f64,
}

impl Engineer {
    /// Tools over the engine's meter `bank`; `store` (the console state) gives the monitor level.
    /// `thread`: run the `x32-loudness` analysis thread (tests drive [`Engineer::analyse`]).
    pub fn new(bank: Arc<LevelBank>, store: Option<Arc<ParamStore>>, thread: bool) -> Self {
        let analyser = Arc::new(Mutex::new(LoudnessAnalyser::new(bank.loudness())));
        let stop = Arc::new(AtomicBool::new(false));
        let handle = thread.then(|| {
            let (b, a, st) = (bank.clone(), analyser.clone(), stop.clone());
            std::thread::Builder::new()
                .name("x32-loudness".into())
                .spawn(move || {
                    while !st.load(Relaxed) {
                        if let Ok(mut a) = a.lock() {
                            a.poll(b.loudness());
                        }
                        std::thread::sleep(ANALYSIS_PERIOD);
                    }
                })
                .expect("spawn x32-loudness")
        });
        let mon = store.as_ref().and_then(|s| {
            let p = |path: &str| s.schema().lookup_param(path);
            Some(MonIds {
                level: p("/config/solo/level")?,
                dim: p("/config/solo/dim")?,
                dimatt: p("/config/solo/dimatt")?,
            })
        });
        Self {
            bank,
            analyser,
            stop,
            thread: handle,
            store,
            mon,
            reference: ReferenceControl::new(),
            path: None,
            loading: None,
            error: None,
            track: None,
            on: false,
            matched: true,
            trim_db: 0.0,
        }
    }

    /// The reference deck (give it to [`crate::hostio::HostIo::set_reference`]).
    pub fn deck(&self) -> &Arc<ReferenceDeck> {
        self.reference.deck()
    }

    /// Analyse what the ring holds now (the thread does this every [`ANALYSIS_PERIOD`]).
    #[cfg(test)]
    pub fn analyse(&self) -> usize {
        self.analyser
            .lock()
            .map(|mut a| a.poll(self.bank.loudness()))
            .unwrap_or(0)
    }

    fn reading(&self) -> LoudnessReading {
        self.analyser
            .lock()
            .map(|a| a.reading())
            .unwrap_or_default()
    }

    /// Monitor level x dim (dB; `None`: level at -oo).
    fn monitor_db(&self) -> Option<f64> {
        let (Some(s), Some(m)) = (&self.store, self.mon) else {
            return Some(0.0);
        };
        let f = |id| match s.get(id) {
            Some(Value::Float(v)) => v as f64,
            _ => 0.0,
        };
        let level = f(m.level);
        if level <= FADER_MIN_DB as f64 {
            return None;
        }
        let dim = matches!(s.get(m.dim), Some(Value::Enum(1)));
        Some(level + if dim { f(m.dimatt) } else { 0.0 })
    }

    fn match_db(&self, r: &LoudnessReading) -> Option<f64> {
        if !self.matched {
            return None;
        }
        match (r.integrated, self.track.and_then(|t| t.0.integrated)) {
            (Some(mix), Some(rf)) => Some(mix - rf),
            _ => None,
        }
    }

    /// Housekeeping (main loop, ~every 20 ms): adopt a decoded reference, re-convert it after a
    /// session rate change, free retired clips, update the reference gain.
    pub fn tick(&mut self) {
        if let Some(l) = &self.loading {
            match l.rx.try_recv() {
                Ok(Ok(d)) => {
                    if l.reconvert {
                        self.reference.replace_keeping_position(d.clip);
                    } else {
                        self.reference.load(d.clip);
                    }
                    self.track = Some((d.loudness, d.file_rate));
                    self.error = None;
                    self.loading = None;
                }
                Ok(Err(e)) => {
                    if !l.reconvert {
                        self.reference.unload();
                        self.track = None;
                    }
                    self.error = Some(e);
                    self.loading = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.error = Some("reference decoder stopped".into());
                    self.loading = None;
                }
            }
        }
        let rate = self.reference.deck().session_rate();
        let stale = self
            .reference
            .clip()
            .is_some_and(|c| rate > 0 && c.rate() != rate);
        if stale && self.loading.is_none() {
            if let Some(p) = self.path.clone() {
                self.start_load(p, true);
            }
        }
        self.reference.collect();
        let reading = self.reading();
        let gain = match self.monitor_db() {
            None => 0.0,
            Some(mon) => {
                let db = self.trim_db + self.match_db(&reading).unwrap_or(0.0) + mon;
                10f64.powf(db.min(40.0) / 20.0) as f32
            }
        };
        self.reference.set_gain(gain);
        self.reference.set_on(self.on);
    }

    fn start_load(&mut self, path: PathBuf, reconvert: bool) {
        let (tx, rx) = mpsc::sync_channel(1);
        let rate = self.reference.deck().session_rate();
        let p = path.clone();
        let spawned = std::thread::Builder::new()
            .name("x32-loudness-load".into())
            .spawn(move || {
                let _ = tx.send(decode(&p, rate));
            });
        match spawned {
            Ok(_) => self.loading = Some(Loading { rx, reconvert }),
            Err(e) => self.error = Some(format!("starting the decoder: {e}")),
        }
    }

    /// The `loudness` block of `status.json`.
    pub fn report(&self) -> LoudnessReport {
        let r = self.reading();
        LoudnessReport::new(
            &r,
            self.bank.loudness().sample_rate() > 0,
            self.reference_report(&r),
        )
    }

    fn reference_report(&self, r: &LoudnessReading) -> ReferenceReport {
        let clip = self.reference.clip();
        let state = if self.loading.as_ref().is_some_and(|l| !l.reconvert) {
            "loading"
        } else if clip.is_some() {
            "ready"
        } else if self.error.is_some() {
            "error"
        } else {
            "empty"
        };
        let track = self.track.map(|t| t.0).unwrap_or_default();
        let match_db = self.match_db(r);
        ReferenceReport {
            state: state.into(),
            path: self.path.as_ref().map(|p| p.display().to_string()),
            name: self
                .path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned()),
            error: self.error.clone(),
            on: self.on,
            engaged: self.reference.deck().is_engaged(),
            matched: self.matched,
            trim_db: self.trim_db,
            match_db: r2(match_db),
            gain_db: r2(Some(self.trim_db + match_db.unwrap_or(0.0))).unwrap_or(0.0),
            integrated: r2(track.integrated),
            lra: r2(track.lra),
            true_peak_max: r2(track.true_peak_max),
            seconds: clip.map_or(0.0, |c| (c.seconds() * 10.0).round() / 10.0),
            position_s: clip.map_or(0.0, |c| {
                (self.reference.deck().position() as f64 / c.rate() as f64 * 10.0).round() / 10.0
            }),
            file_rate: self.track.map_or(0, |t| t.1),
        }
    }

    /// Execute a `loudness` command.
    pub fn loudness(&mut self, c: &LoudnessCommand) -> Result<String, String> {
        match c {
            LoudnessCommand::Status => {
                serde_json::to_string(&self.report()).map_err(|e| e.to_string())
            }
            LoudnessCommand::Reset => {
                if let Ok(mut a) = self.analyser.lock() {
                    a.reset();
                }
                Ok("loudness reset".into())
            }
            LoudnessCommand::Source(t) => {
                let feed = self.bank.loudness();
                if let Some(t) = t {
                    feed.request(Some(*t));
                }
                Ok(format!(
                    "loudness source {}",
                    feed.requested().map_or("off".into(), |t| t.to_string())
                ))
            }
        }
    }

    /// Execute a `reference` command.
    pub fn reference(&mut self, c: &ReferenceCommand) -> Result<String, String> {
        match c {
            ReferenceCommand::Status => {
                let r = self.reading();
                serde_json::to_string(&self.reference_report(&r)).map_err(|e| e.to_string())
            }
            ReferenceCommand::Load(p) => {
                let info = probe(p)?;
                self.path = Some(p.clone());
                self.error = None;
                self.start_load(p.clone(), false);
                Ok(format!(
                    "loading {} ({:.1} s, {} Hz, {} ch)",
                    p.file_name().map_or_else(
                        || p.display().to_string(),
                        |n| n.to_string_lossy().into_owned()
                    ),
                    info.frames as f64 / info.sample_rate.max(1) as f64,
                    info.sample_rate,
                    info.channels
                ))
            }
            ReferenceCommand::Unload => {
                self.loading = None;
                self.reference.unload();
                self.path = None;
                self.track = None;
                self.error = None;
                self.on = false;
                self.tick();
                Ok("reference unloaded".into())
            }
            ReferenceCommand::On(v) => {
                let on = v.unwrap_or(!self.on);
                if on && self.reference.clip().is_none() && self.loading.is_none() {
                    return Err("no reference loaded (reference load <path.wav>)".into());
                }
                self.on = on;
                self.tick();
                Ok(format!("reference {}", if on { "on" } else { "off" }))
            }
            ReferenceCommand::Match(m) => {
                self.matched = *m;
                self.tick();
                Ok(format!("reference match {}", if *m { "on" } else { "off" }))
            }
            ReferenceCommand::Trim(db) => {
                self.trim_db = *db;
                self.tick();
                Ok(format!("reference trim {db:+.1} dB"))
            }
            ReferenceCommand::Restart => {
                self.reference.seek(0);
                Ok("reference restarted".into())
            }
        }
    }
}

impl Drop for Engineer {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use x32_engine::{ConsoleConfig, EngineConfig};
    use x32_sim::console_host::ConsoleHost;
    use x32_sim::session::{build_console, WARM_UP_CYCLES};

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("x32sim-x056-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn sine(fs: f64, n: usize, f: f64, dbfs: f64, i0: usize) -> impl Iterator<Item = f32> {
        let a = 10f64.powf(dbfs / 20.0);
        (i0..i0 + n).map(move |i| (a * (std::f64::consts::TAU * f * i as f64 / fs).sin()) as f32)
    }

    /// Store lines: card in 1 / 2 -> ch 1 / 2 (PLAY routing), panned hard L / R at 0 dB into a
    /// 0 dB main LR (each side unity but for the "0 dB" fader step, -0.0098 dB, twice).
    fn stereo_lines() -> Vec<String> {
        let mut l = vec![
            "/config/routing PLAY".to_string(),
            "/config/routing/PLAY CARD1-8 CARD9-16 CARD17-24 CARD25-32 AUX1-4".into(),
            "/main/st/mix/fader 0".into(),
            "/main/st/mix/on ON".into(),
            "/config/solo/level 0".into(),
            "/config/solo/dim OFF".into(),
        ];
        for (n, pan) in [(1, -100), (2, 100)] {
            l.push(format!("/ch/{n:02}/config \"\" 1 RD {n}"));
            l.push(format!("/ch/{n:02}/mix/fader 0"));
            l.push(format!("/ch/{n:02}/mix/on ON"));
            l.push(format!("/ch/{n:02}/mix/st ON"));
            l.push(format!("/ch/{n:02}/mix/pan {pan}"));
        }
        l
    }

    struct Rig {
        _host: ConsoleHost,
        console: x32_engine::Console,
        eng: Engineer,
        n: usize,
    }

    fn rig() -> Rig {
        let mut store = x32_model::power_on();
        let prep = ConsoleHost::prepare(&mut store);
        for l in stereo_lines() {
            assert!(store.apply_line(&l, x32_model::ORIGIN_LOCAL).is_ok(), "{l}");
        }
        let store = Arc::new(store);
        let host = prep.start(store.clone(), false);
        let bank = LevelBank::shared();
        let cfg = ConsoleConfig {
            engine: EngineConfig {
                workers: 1,
                spin: Duration::from_micros(20),
                rt_workers: false,
                workgroup: None,
            },
            ..ConsoleConfig::default()
        };
        let mut console = build_console(cfg, Some(bank.clone())).unwrap();
        host.attach(&mut console).unwrap();
        console.warm_up(WARM_UP_CYCLES);
        let eng = Engineer::new(bank, Some(store), false);
        Rig {
            _host: host,
            console,
            eng,
            n: 0,
        }
    }

    impl Rig {
        /// Play `secs` of a stereo sine pair (L at `dl`, R at `dr` dBFS, 1 kHz) on card in 1 / 2,
        /// analysing every 256 blocks as the daemon's thread would.
        fn play(&mut self, secs: f64, dl: f64, dr: f64, invert_r: bool) {
            let fs = 48_000.0;
            let blocks = (secs * fs / 64.0) as usize;
            for b in 0..blocks {
                let i0 = self.n;
                self.console.cycle(
                    |ch, buf| match ch {
                        0 => buf
                            .iter_mut()
                            .zip(sine(fs, 64, 1000.0, dl, i0))
                            .for_each(|(o, x)| *o = x),
                        1 => buf
                            .iter_mut()
                            .zip(sine(fs, 64, 1000.0, dr, i0))
                            .for_each(|(o, x)| *o = if invert_r { -x } else { x }),
                        _ => buf.fill(0.0),
                    },
                    |_, _| {},
                );
                self.n += 64;
                if b % 256 == 255 {
                    self.eng.analyse();
                }
            }
            self.eng.analyse();
        }
    }

    /// EBU Tech 3341 case 1 through the daemon path (card in -> ch 1/2 hard L/R -> main LR post
    /// fader -> capture ring -> analyser -> report): M = S = I = -23.0 LUFS, true peak -23 dBTP,
    /// PLR 0, correlation +1. Then a source switch to the (silent) monitor and back resets.
    #[test]
    fn ebu_case_1_through_the_daemon_path() {
        let mut r = rig();
        r.play(5.0, -23.0, -23.0, false);
        let rep = r.eng.report();
        assert_eq!(
            (rep.source.as_str(), rep.attached, rep.rate),
            ("main", true, 48_000)
        );
        assert!(rep.seconds > 4.5, "{rep:?}");
        assert_eq!(rep.lapped, 0);
        for v in [rep.momentary, rep.short_term, rep.integrated] {
            assert!((v.unwrap() + 23.0).abs() <= 0.1, "{rep:?}");
        }
        assert!((rep.true_peak_max.unwrap() + 23.0).abs() <= 0.2, "{rep:?}");
        assert!(rep.plr.unwrap().abs() <= 0.3, "{rep:?}");
        assert_eq!(rep.correlation, Some(1.0));
        // Tech 3341 case 2 (-33 dBFS) after a reset; right side inverted -> correlation -1
        r.eng.loudness(&LoudnessCommand::Reset).unwrap();
        r.play(4.0, -33.0, -33.0, true);
        let rep = r.eng.report();
        assert!((rep.integrated.unwrap() + 33.0).abs() <= 0.1, "{rep:?}");
        assert!((rep.short_term.unwrap() + 33.0).abs() <= 0.1, "{rep:?}");
        assert!((rep.true_peak_max.unwrap() + 33.0).abs() <= 0.2, "{rep:?}");
        assert!(rep.correlation.unwrap() < -0.99, "{rep:?}");
        // a source switch resets; a mono bus with nothing routed reads silence
        let s = r
            .eng
            .loudness(&LoudnessCommand::parse("source bus 3").unwrap())
            .unwrap();
        assert_eq!(s, "loudness source bus 3");
        r.play(1.0, -23.0, -23.0, false);
        let rep = r.eng.report();
        assert_eq!(rep.source, "bus 3");
        assert!(rep.seconds <= 1.0 && rep.seconds > 0.5, "{rep:?}");
        assert_eq!(
            (rep.integrated, rep.true_peak_max, rep.correlation),
            (None, None, None)
        );
    }

    /// Reference: a 44.1 kHz WAV (-14 LUFS-ish sine) decodes in the background, is measured, and
    /// is converted to the session rate; with match on its gain is mix I - reference I (+ the
    /// monitor level, 0 dB here), trim adds on top; on / off / unload drive the deck.
    #[test]
    fn reference_loads_measures_and_matches_loudness() {
        let mut r = rig();
        r.play(3.5, -23.0, -23.0, false);
        let dir = tmp("ref");
        let path = dir.join("master.wav");
        let mut w = wav::WavWriter::create(&path, 2, 44_100).unwrap();
        let x: Vec<f32> = sine(44_100.0, 44_100 * 5, 1000.0, -14.0, 0)
            .flat_map(|v| [v, v])
            .collect();
        w.write_interleaved(&x).unwrap();
        w.finish().unwrap();
        // a session at 48 kHz exists (its player)
        let topo = r.console.topology().clone();
        let player = r.eng.deck().player(&topo, 48_000, 1024);
        assert!(r.eng.reference(&ReferenceCommand::On(Some(true))).is_err());
        assert!(ReferenceCommand::parse("load rel/path.wav").is_err());
        let bad = ReferenceCommand::Load(dir.join("missing.wav"));
        assert!(r.eng.reference(&bad).is_err());
        let msg = r
            .eng
            .reference(&ReferenceCommand::parse(&format!("load {}", path.display())).unwrap())
            .unwrap();
        assert!(
            msg.starts_with("loading master.wav (5.0 s, 44100 Hz, 2 ch)"),
            "{msg}"
        );
        assert_eq!(r.eng.report().reference.state, "loading");
        let end = Instant::now() + Duration::from_secs(30);
        while r.eng.report().reference.state == "loading" {
            assert!(Instant::now() < end, "decode timed out");
            std::thread::sleep(Duration::from_millis(10));
            r.eng.tick();
        }
        let rep = r.eng.report();
        let rf = &rep.reference;
        assert_eq!(rf.state, "ready", "{rf:?}");
        assert_eq!((rf.file_rate, rf.seconds), (44_100, 5.0));
        assert_eq!(r.eng.reference.clip().unwrap().rate(), 48_000, "converted");
        assert!((rf.integrated.unwrap() + 14.0).abs() <= 0.1, "{rf:?}");
        let mix_i = rep.integrated.unwrap();
        let want = mix_i - rf.integrated.unwrap();
        assert!((rf.match_db.unwrap() - want).abs() < 0.02, "{rf:?}");
        assert!((want + 9.0).abs() < 0.2, "{want}");
        let g = r.eng.deck().gain() as f64;
        assert!((20.0 * g.log10() - want).abs() < 0.02, "gain {g}");
        // trim adds; match off leaves only the trim; dim applies the monitor's dim attenuation
        r.eng
            .reference(&ReferenceCommand::parse("trim -3").unwrap())
            .unwrap();
        assert!((20.0 * (r.eng.deck().gain() as f64).log10() - (want - 3.0)).abs() < 0.02);
        r.eng
            .reference(&ReferenceCommand::parse("match off").unwrap())
            .unwrap();
        assert!((20.0 * (r.eng.deck().gain() as f64).log10() + 3.0).abs() < 0.02);
        let store = r.eng.store.clone().unwrap();
        store.apply_line("/config/solo/dim ON", 1).unwrap();
        store.apply_line("/config/solo/dimatt -20", 1).unwrap();
        r.eng.tick();
        assert!((20.0 * (r.eng.deck().gain() as f64).log10() + 23.0).abs() < 0.05);
        store.apply_line("/config/solo/level -oo", 1).unwrap();
        r.eng.tick();
        assert_eq!(r.eng.deck().gain(), 0.0);
        // on / toggle / unload
        assert_eq!(
            r.eng
                .reference(&ReferenceCommand::parse("on").unwrap())
                .unwrap(),
            "reference on"
        );
        assert!(r.eng.deck().is_on());
        r.eng.reference(&ReferenceCommand::On(None)).unwrap();
        assert!(!r.eng.deck().is_on());
        r.eng.reference(&ReferenceCommand::Unload).unwrap();
        let rf = r.eng.report().reference;
        assert_eq!((rf.state.as_str(), rf.on, rf.path), ("empty", false, None));
        drop(player);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn command_parsing() {
        use LoudnessCommand as L;
        use ReferenceCommand as R;
        assert_eq!(L::parse(""), Ok(L::Status));
        assert_eq!(L::parse("reset"), Ok(L::Reset));
        assert_eq!(L::parse("source"), Ok(L::Source(None)));
        assert_eq!(
            L::parse("source mtx 1-2"),
            Ok(L::Source(Some(LoudnessTap::MtxPair(0))))
        );
        assert!(L::parse("source aux").is_err() && L::parse("bogus").is_err());
        assert_eq!(R::parse("status"), Ok(R::Status));
        // an absolute path of this platform, with a space
        let abs = if cfg!(windows) {
            r"C:\a b\c.wav"
        } else {
            "/a b/c.wav"
        };
        assert_eq!(
            R::parse(&format!("load {abs}")),
            Ok(R::Load(PathBuf::from(abs)))
        );
        assert!(R::parse("load a/c.wav").is_err());
        assert_eq!(R::parse("toggle"), Ok(R::On(None)));
        assert_eq!(R::parse("off"), Ok(R::On(Some(false))));
        assert_eq!(R::parse("match on"), Ok(R::Match(true)));
        assert_eq!(R::parse("trim -2.5 dB"), Ok(R::Trim(-2.5)));
        assert!(R::parse("trim 30").is_err() && R::parse("trim x").is_err());
        assert!(R::parse("match maybe").is_err() && R::parse("load").is_err());
        assert_eq!(R::parse("restart"), Ok(R::Restart));
    }
}
