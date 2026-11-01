//! `x32-sim`: the X32 Simulator daemon (RT engine, OSC server for X32-Edit, host output bridge,
//! control socket).
//!
//! ```text
//! x32-sim [--dummy-clock] [--seconds S] [--shm NAME] [--block N] [--workers N] [--rate HZ]
//!         [--no-rt] [--status-every S] [--hostio PATH | --no-hostio] [--state-dir DIR]
//!         [--no-control] [--osc-port P] [--osc-bind IP] [--name NAME] [--ip IP] [--no-osc]
//!         [--scene FILE.scn] [--fresh] [--synthetic-meters] [--no-virtual-soundcheck]
//!         [--dummy-tone CH,..] [--no-midi] [--version]
//! x32-sim [--state-dir DIR] --ctl "<command>"     (send one control command, print the reply)
//! ```
//!
//! * OSC (X012, [`osc`]): UDP `--osc-port` (default 10023; 0 = ephemeral, the port is printed)
//!   on `--osc-bind` (default 0.0.0.0, needed for X32-Edit's broadcast discovery);
//!   `--name`/`--ip` are what `/xinfo` reports. `status.json` carries an `osc` block (port, name,
//!   clients). Meters (X013): `/meters/N` carry the engine's levels (strip taps, I/O, GR telemetry
//!   via `x32_engine::meters::LevelBank`); `--synthetic-meters` streams moving test values in
//!   every meter slot instead (for checking X32-Edit's meter views).
//!
//! * Console state and show (X015, [`persist`], [`library`]): the store starts at the X32
//!   power-on state, then `<state-dir>/state.scn` (autosaved 2 s after the last change and on
//!   exit) is restored unless `--fresh`; `--scene FILE.scn` is recalled on top. Scenes, snippets,
//!   cues and the channel/effect/routing libraries are served to X32-Edit (`/save /load /copy
//!   /add /rename /delete`, `/-action/goscene|gocue|gosnippet`) and kept under
//!   `<state-dir>/shows` and `<state-dir>/libs`; shows are saved/loaded with the control
//!   commands `show-save`, `show-load`, `show-new`, `shows`.
//!
//! * Engineer tools ([`loudness`], X056): LUFS M/S/I, LRA, true peak, PLR and correlation of a
//!   selectable post-fader tap (main LR by default; `loudness source`), and a reference track
//!   (`reference load <wav>`, `reference on|off`, loudness-matched) that replaces the monitor on
//!   the `cr` / `phones` host outputs only. `status.json` carries a `loudness` block.
//!
//! * default: driver mode. Attach to the HAL driver's ring (`/x32sim.audio.v1`, retrying while
//!   the driver is absent) and process card in 1-32 -> X32 graph -> card out 1-32, clocked by
//!   the driver ([`audio::DriverService`]).
//! * `--dummy-clock`: no driver; an internal timer clocks the engine at `block / rate`
//!   ([`audio::DummyService`], card in 1-2 carry a -20 dBFS 1 kHz tone) and a report is
//!   printed at the end.
//!
//! Host outputs (X022, [`hostio`]): `--hostio PATH` loads a route TOML (see
//! `crates/x32-hostio/hostio.example.toml`), e.g. `card/31-32 -> "Scarlett 2i4 USB" 1/2`;
//! without it `<state-dir>/hostio.toml` is used if it exists, else the built-in default
//! `cr -> "default" 1/2` (X038: the control-room monitor, i.e. solo / monitor source, on the
//! system default output) applies (`--no-hostio` forces off). Routes can be changed while running (`reload-hostio`), without
//! restarting the audio session.
//!
//! One console ([`x32_sim::console_host`], X025): a single parameter store (power-on state, then
//! `--scene`) feeds the OSC server and every audio session's console; routing changes (scene
//! loads, `/config/...` from X32-Edit) are resolved and published to the RT routers at once.
//! Virtual soundcheck is on by default (`--no-virtual-soundcheck`, control command
//! `soundcheck on|off`, which is persisted in `<state-dir>/virtual-soundcheck` and used at the
//! next start unless a `--[no-]virtual-soundcheck` flag overrides it, X054): card in *N* plays
//! into the channel whose source was recorded on card out *N* while the scene is in `REC` mode;
//! the scene itself is never changed.
//!
//! MIDI ([`midi`], X055/X057): the CoreMIDI device "X32 Simulator MIDI" receives the X32's MIDI
//! assignments, transmits CC feedback and recall program changes, and carries the DAW remote
//! (Mackie Control / HUI / CC) per `/-prefs/remote`; `--no-midi` turns it off (`status.json`
//! then has no `midi` block). Control command `midi-remote <op>` operates the remote surface.
//!
//! Front ends ([`control`], forked from wing-sim T064): `<state-dir>/status.json` is rewritten
//! every second (audio load, bridges) and `<state-dir>/control.sock` takes line commands
//! (`ping`, `status`, `devices`, `reload-hostio [path]`, `hostio-off`, `shows`, `show-save`,
//! `show-load`, `show-new`, `strip-safes`, `ab ...`, `loudness ...`, `reference ...`, `quit`).
//!
//! Recording (X051, [`x32_sim::record`]): control command `record start <tap>... [f32|s24]
//! [path]` / `stop` / `pause` / `resume` / `status` bounces any outputs to WAV under
//! `<state-dir>/recordings` without RT impact; X32-Edit's Recorder panel (`/-stat/tape/state`,
//! `/-stat/urec/state`) records the `/outputs/rec` patch to `<state-dir>/recordings/usb`.
//! `status.json` carries a `record` block.
//!
//! A/B compare ([`ab`], X052): two scenes (loaded from `.scn` files or captured from the live
//! mix) switched instantly with `ab a|b|toggle`; edits stick to the active slot; `ab save` writes
//! a console-compatible `.scn`, `ab diff` the x32-diff report. The state dir
//! defaults to `~/Library/Application Support/X32Simulator` (macOS).

mod ab;
mod audio;
#[cfg(test)]
mod console_host_tests;
mod control;
mod hostio;
mod library;
mod loudness;
mod midi;
mod osc;
mod persist;
use x32_sim::workgroup;

#[cfg(test)]
mod audit;
#[cfg(test)]
mod coverage;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use audio::{AudioOptions, DriverService, DummyService};
use control::{Command, ControlServer, DaemonStatus, Request};
use hostio::{HostIo, HostIoSetting};
use osc::OscOptions;
use x32_sim::console_host::ConsoleHost;

fn version_line() -> String {
    format!("x32-sim {}", env!("CARGO_PKG_VERSION"))
}

const USAGE: &str = "usage: x32-sim [--dummy-clock] [--seconds S] [--shm NAME] [--block N] \
[--workers N] [--rate HZ] [--no-rt] [--status-every S] [--hostio PATH | --no-hostio] \
[--state-dir DIR] [--no-control] [--osc-port P] [--osc-bind IP] [--name NAME] [--ip IP] [--no-osc] \
[--scene FILE.scn] [--fresh] [--synthetic-meters] [--virtual-soundcheck | --no-virtual-soundcheck] \
[--dummy-tone CH,..] [--no-midi] [--version] | [--state-dir DIR] --ctl \"<command>\"";

#[derive(Debug, Clone, PartialEq)]
struct Args {
    audio: AudioOptions,
    osc: OscOptions,
    dummy: bool,
    seconds: Option<f64>,
    version: bool,
    hostio: Option<PathBuf>,
    no_hostio: bool,
    state_dir: PathBuf,
    control: bool,
    ctl: Option<String>,
    /// Virtual soundcheck at start (X025): `Some` forced by `--[no-]virtual-soundcheck`, `None`
    /// uses the setting persisted in `<state-dir>/virtual-soundcheck` (X054), default on.
    soundcheck: Option<bool>,
    /// MIDI port and worker (X055/X057); `--no-midi` turns it off.
    midi: bool,
    /// Hidden `--hostio-sim SPEC` (X067, soak test only, docs/soak.md): every host output is
    /// a simulated device ([`hostio::SimDevice`]), no audio device is opened.
    hostio_sim: Option<hostio::SimDevice>,
}

fn parse(args: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut a = Args {
        audio: AudioOptions::default(),
        osc: OscOptions::default(),
        dummy: false,
        seconds: None,
        version: false,
        hostio: None,
        no_hostio: false,
        state_dir: control::default_state_dir(),
        control: true,
        ctl: None,
        soundcheck: None,
        midi: true,
        hostio_sim: None,
    };
    let mut it = args.into_iter();
    fn num<T: std::str::FromStr>(flag: &str, v: Option<String>) -> Result<T, String> {
        v.as_deref()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("{flag} needs a number"))
    }
    while let Some(f) = it.next() {
        match f.as_str() {
            "--version" | "-V" => a.version = true,
            "--dummy-clock" => a.dummy = true,
            "--no-rt" => a.audio.rt = false,
            "--seconds" => a.seconds = Some(num(&f, it.next())?),
            "--shm" => a.audio.shm_name = it.next().ok_or("--shm needs a name")?,
            "--block" => a.audio.block = num(&f, it.next())?,
            "--workers" => a.audio.workers = Some(num(&f, it.next())?),
            "--rate" => a.audio.dummy_rate = num(&f, it.next())?,
            "--status-every" => a.audio.status_every = Duration::from_secs_f64(num(&f, it.next())?),
            "--hostio" => a.hostio = Some(it.next().ok_or("--hostio needs a path")?.into()),
            "--no-hostio" => a.no_hostio = true,
            "--state-dir" => a.state_dir = it.next().ok_or("--state-dir needs a path")?.into(),
            "--no-control" => a.control = false,
            "--ctl" => a.ctl = Some(it.next().ok_or("--ctl needs a command")?),
            "--osc-port" => a.osc.port = num(&f, it.next())?,
            "--osc-bind" => a.osc.bind = num(&f, it.next())?,
            "--ip" => a.osc.ip = Some(num(&f, it.next())?),
            "--name" => a.osc.name = it.next().ok_or("--name needs a name")?,
            "--no-osc" => a.osc.enabled = false,
            "--scene" => a.osc.scene = Some(it.next().ok_or("--scene needs a path")?.into()),
            "--fresh" => a.osc.fresh = true,
            "--virtual-soundcheck" => a.soundcheck = Some(true),
            "--no-virtual-soundcheck" => a.soundcheck = Some(false),
            "--dummy-tone" => {
                let v = it
                    .next()
                    .ok_or("--dummy-tone needs card inputs (1-32, comma list)")?;
                a.audio.dummy_tone = 0;
                for t in v.split(',') {
                    let n: u32 = num("--dummy-tone", Some(t.trim().to_string()))?;
                    if !(1..=32).contains(&n) {
                        return Err("--dummy-tone channels are 1-32".into());
                    }
                    a.audio.dummy_tone |= 1 << (n - 1);
                }
            }
            "--synthetic-meters" => a.osc.synthetic_meters = true,
            "--no-midi" => a.midi = false,
            // not in USAGE: a test harness option (soak test), no user-facing feature
            "--hostio-sim" => {
                let v = it
                    .next()
                    .ok_or("--hostio-sim needs a spec (ppm=,buffer=,rate=)")?;
                a.hostio_sim = Some(hostio::SimDevice::parse(&v)?);
            }
            "--help" | "-h" => return Err(USAGE.into()),
            x => return Err(format!("unknown argument {x}\n{USAGE}")),
        }
    }
    if !(16..=1024).contains(&a.audio.block) {
        return Err("--block must be 16..=1024".into());
    }
    if a.hostio.is_some() && a.no_hostio {
        return Err("--hostio and --no-hostio exclude each other".into());
    }
    Ok(a)
}

/// The host-output setting at start: `--no-hostio` -> off; `--hostio PATH` (must load);
/// else `<state-dir>/hostio.toml` if it exists (a broken file is reported, outputs off), else
/// the built-in default route ([`hostio::DEFAULT_ROUTE`]).
fn initial_hostio(a: &Args, log: &mut dyn FnMut(&str)) -> Result<HostIoSetting, String> {
    if a.no_hostio {
        return Ok(HostIoSetting::Off);
    }
    if let Some(p) = &a.hostio {
        return HostIoSetting::load(p).map_err(|e| format!("--hostio {e}"));
    }
    let p = a.state_dir.join(control::HOSTIO_FILE);
    if !p.exists() {
        return Ok(HostIoSetting::builtin());
    }
    Ok(HostIoSetting::load(&p).unwrap_or_else(|e| {
        log(&format!("host outputs off: {e}"));
        HostIoSetting::Off
    }))
}

/// Virtual soundcheck at start: the command-line flag, else the persisted setting, else on.
fn initial_soundcheck(a: &Args) -> bool {
    a.soundcheck
        .or_else(|| control::read_soundcheck(&a.state_dir))
        .unwrap_or(true)
}

/// The audio side the main loop drives.
enum Audio {
    Driver(DriverService),
    Dummy(DummyService),
}

/// Daemon state the control commands act on.
struct Daemon {
    args: Args,
    hostio: HostIo,
    started: Instant,
    stop: Arc<AtomicBool>,
    osc: Option<x32_proto::ServerHandle>,
    library: Option<Arc<library::ShowLibrary>>,
    host: Option<ConsoleHost>,
    midi: Option<Arc<midi::Midi>>,
    /// A/B scene compare (X052).
    ab: Option<ab::AbCompare>,
    /// Recorder (X051).
    recorder: Option<Arc<x32_sim::record::Recorder>>,
    /// Loudness meter and reference track (X056).
    engineer: Option<loudness::Engineer>,
}

impl Daemon {
    fn status(&self, audio: Option<&Audio>, running: bool) -> DaemonStatus {
        DaemonStatus {
            running,
            pid: std::process::id(),
            version: env!("CARGO_PKG_VERSION").into(),
            updated_unix: control::unix_now(),
            uptime_s: self.started.elapsed().as_secs_f64(),
            state_dir: self.args.state_dir.display().to_string(),
            scene_file: self
                .args
                .osc
                .scene
                .as_ref()
                .map(|p| p.display().to_string()),
            hostio_path: self
                .hostio
                .setting()
                .path()
                .map(|p| p.display().to_string()),
            hostio: self.hostio.summary(),
            audio: audio.map(|a| match a {
                Audio::Driver(d) => d.report(&self.hostio),
                Audio::Dummy(d) => d.report(&self.hostio),
            }),
            osc: self.osc.as_ref().map(osc::report),
            virtual_soundcheck: self.host.as_ref().is_some_and(|h| h.soundcheck()),
            routing: self.host.as_ref().map(|h| h.report()),
            show: self.library.as_ref().map(|l| l.report()),
            midi: self.midi.as_ref().map(|m| m.report()),
            ab: self.ab.as_ref().map(|a| a.report()),
            record: self.recorder.as_ref().map(|r| r.report()),
            loudness: self.engineer.as_ref().map(|e| e.report()),
        }
    }

    /// Execute one control command (main thread).
    fn execute(&mut self, cmd: &Command, audio: Option<&Audio>) -> Result<String, String> {
        match cmd {
            Command::Ping => Ok(format!("{} pid {}", version_line(), std::process::id())),
            Command::Status => Ok(self.status(audio, true).to_json()),
            Command::Devices => hostio::devices_json(),
            Command::ReloadHostIo(p) => {
                let path: PathBuf = match p {
                    Some(p) => p.clone(),
                    None => self
                        .hostio
                        .setting()
                        .path()
                        .map(Path::to_path_buf)
                        .or_else(|| self.args.hostio.clone())
                        .unwrap_or_else(|| self.args.state_dir.join(control::HOSTIO_FILE)),
                };
                let setting = HostIoSetting::load(&path)?;
                Ok(self.hostio.set(setting))
            }
            Command::HostIoOff => Ok(self.hostio.set(HostIoSetting::Off)),
            Command::Shows
            | Command::ShowSave(_)
            | Command::ShowLoad(_)
            | Command::ShowNew(_)
            | Command::StripSafes(_) => {
                let lib = self.library.as_ref().ok_or("no show library")?;
                show_command(lib, cmd)
            }
            Command::Soundcheck(on) => {
                let h = self.host.as_ref().ok_or("no console")?;
                Ok(match on {
                    Some(on) => {
                        let mut r = h.set_soundcheck(*on);
                        // persisted for the next start without a soundcheck flag (X054)
                        if let Err(e) = control::write_soundcheck(&self.args.state_dir, *on) {
                            r.push_str(&format!(" (not saved: {e})"));
                        }
                        r
                    }
                    None => h.summary(),
                })
            }
            Command::MidiRemote(op) => self
                .midi
                .as_ref()
                .ok_or("midi off (--no-midi)")?
                .surface(op),
            Command::Ab(c) => {
                let strips = self
                    .library
                    .as_ref()
                    .map(|l| l.strip_safes())
                    .unwrap_or_default();
                self.ab.as_mut().ok_or("no console")?.execute(c, strips)
            }
            Command::Record(c) => self.recorder.as_ref().ok_or("no recorder")?.execute(c),
            Command::SceneLoad(path) => {
                let r = scene_load(self.host.as_ref().ok_or("no console")?, path)?;
                // status.json `scene_file` now names the loaded scene (X063)
                self.args.osc.scene = Some(path.clone());
                Ok(r)
            }
            Command::Loudness(c) => self.engineer.as_mut().ok_or("no meters")?.loudness(c),
            Command::Reference(c) => self.engineer.as_mut().ok_or("no meters")?.reference(c),
            Command::Cycles => cycles_json(audio),
            Command::Quit => {
                self.stop.store(true, Relaxed);
                Ok("stopping".into())
            }
        }
    }

    fn serve(&mut self, rx: Option<&Receiver<Request>>, audio: Option<&Audio>) {
        let Some(rx) = rx else { return };
        while let Ok(req) = rx.try_recv() {
            let r = self.execute(&req.cmd, audio);
            req.respond(r);
        }
    }
}

/// `scene-load` (X063): recall `path` into the live store with the X011 loader, full scope as
/// `--scene` at start. The routing watch republishes the table and the autosaver keeps the result.
fn scene_load(host: &ConsoleHost, path: &Path) -> Result<String, String> {
    let (_, r) =
        osc::load_scene_file(host.store(), path).map_err(|e| format!("{}: {e}", path.display()))?;
    let rejected = r.rejected.len() + r.unknown.len();
    let mut s = format!(
        "{}: {} lines applied, {rejected} rejected",
        path.display(),
        r.lines
    );
    if let Some(e) = r.rejected.first() {
        s.push_str(&format!(" (line {}: {})", e.line_no, e.error));
    }
    Ok(s)
}

/// `cycles` (X061): the running session's cumulative cycle-time histogram as JSON (sparse).
fn cycles_json(audio: Option<&Audio>) -> Result<String, String> {
    let stats = match audio {
        Some(Audio::Driver(d)) => d.stats(),
        Some(Audio::Dummy(d)) => Some(d.stats()),
        None => None,
    }
    .ok_or("no audio session")?;
    let st = stats.snapshot();
    let hist: Vec<[u64; 2]> = stats
        .cycle_histogram()
        .iter()
        .enumerate()
        .filter(|(_, &n)| n > 0)
        .map(|(i, &n)| [x32_engine::cycle_hist_lower_ns(i), n])
        .collect();
    Ok(serde_json::json!({
        "period_ns": st.period_ns,
        "cycles": st.cycles,
        "max_ns": st.max_cycle_ns,
        "xruns": st.xruns,
        "workers": stats.active_workers(),
        "hist": hist,
    })
    .to_string())
}

/// `--ctl` convenience: a relative `scene-load` path is taken from the caller's working directory
/// (the daemon only accepts absolute paths).
fn absolutize_ctl(line: &str) -> String {
    match line.trim().split_once(char::is_whitespace) {
        Some(("scene-load", p)) if !Path::new(p.trim()).is_absolute() => {
            match std::env::current_dir() {
                Ok(d) => format!("scene-load {}", d.join(p.trim()).display()),
                Err(_) => line.to_string(),
            }
        }
        _ => line.to_string(),
    }
}

/// The show commands of the control socket.
fn show_command(lib: &library::ShowLibrary, cmd: &Command) -> Result<String, String> {
    match cmd {
        Command::Shows => serde_json::to_string(&lib.list_shows()).map_err(|e| e.to_string()),
        Command::ShowSave(n) => lib.save_show(n).map(|p| p.display().to_string()),
        Command::ShowLoad(n) => lib.load_show(n).map(|r| r.to_string()),
        Command::ShowNew(n) => lib.new_show(n).map(|_| format!("new show {n:?}")),
        Command::StripSafes(arg) => {
            if let Some(a) = arg {
                let mut s = x32_model::StripSafes::default();
                if a.trim() != "none" {
                    for t in a.split([',', ' ']).filter(|t| !t.is_empty()) {
                        let i: usize = t
                            .parse()
                            .ok()
                            .filter(|&i| i < x32_model::show::STRIPS)
                            .ok_or_else(|| format!("bad strip {t:?} (0-79)"))?;
                        s.set(i, true);
                    }
                }
                lib.set_strip_safes(s);
            }
            let s = lib.strip_safes();
            let v: Vec<String> = (0..x32_model::show::STRIPS)
                .filter(|&i| s.is_safe(i))
                .filter_map(x32_model::show::strip_path)
                .collect();
            Ok(if v.is_empty() {
                "none".into()
            } else {
                v.join(",")
            })
        }
        _ => Err("not a show command".into()),
    }
}

fn main() {
    let args = match parse(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    if args.version {
        println!("{}", version_line());
        return;
    }
    if let Some(line) = &args.ctl {
        let sock = args.state_dir.join(control::SOCKET_FILE);
        match control::request(&sock, &absolutize_ctl(line), control::EXEC_TIMEOUT) {
            Ok(r) => println!("{r}"),
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    let mut log = |m: &str| eprintln!("{m}");
    let setting = match initial_hostio(&args, &mut log) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let stop = Arc::new(AtomicBool::new(false));
    if let Some(s) = args.seconds {
        let st = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs_f64(s));
            st.store(true, Relaxed);
        });
    }
    println!("{}", version_line());
    // one console state for the daemon's lifetime: OSC server + every audio session (X025);
    // osc::start restores the saved state into it and runs the show library and autosave (X015)
    let mut store = x32_model::power_on();
    let prep = ConsoleHost::prepare(&mut store);
    // the engine publishes meters into this bank; the OSC server reads it
    let bank = x32_engine::meters::LevelBank::shared();
    let mut args = args;
    args.audio.meters = Some(audio::MeterBank(bank.clone()));
    let osc_start = osc::start_with(
        &args.osc,
        &args.state_dir,
        store,
        &bank,
        &|s| prep.shared(s),
        &mut |m| println!("{m}"),
    );
    let mut console = match osc_start {
        Ok(c) => c,
        Err(e) => {
            eprintln!("x32-sim: {e}");
            std::process::exit(1);
        }
    };
    let host = prep.start(console.store.clone(), initial_soundcheck(&args));
    let midi_in = if args.midi {
        midi::start_daemon(&console) // X055, X057
    } else {
        log("midi off (--no-midi)");
        None
    };
    let mut d = Daemon {
        hostio: HostIo::new(
            setting,
            args.hostio_sim.map(|d| {
                let d = hostio::SimDevice {
                    rt: args.audio.rt,
                    ..d
                };
                log(&d.describe());
                d.factory()
            }),
        ),
        args: args.clone(),
        started: Instant::now(),
        stop: stop.clone(),
        osc: console.server.take(),
        library: Some(console.library.clone()),
        host: Some(host.clone()),
        midi: midi_in.clone(),
        ab: Some(ab::AbCompare::new(console.store.clone())),
        recorder: Some(x32_sim::record::Recorder::new(
            bank.clone(),
            &args.state_dir,
        )),
        engineer: Some(loudness::Engineer::new(
            bank.clone(),
            Some(console.store.clone()),
            true,
        )),
    };
    // X32-Edit's Recorder panel (X051)
    let usb_rec = d.recorder.clone().and_then(|r| {
        x32_sim::record::UsbRecorder::start(
            r,
            console.store.clone(),
            Arc::new(|m: &str| eprintln!("{m}")),
        )
        .map_err(|e| log(&format!("usb recorder off: {e}")))
        .ok()
    });
    // reference A/B (X056): every audio session's host router gets a player on cr / phones
    d.hostio
        .set_reference(d.engineer.as_ref().map(|e| e.deck().clone()));
    log(&d.hostio.summary());

    let status_file = args.state_dir.join(control::STATUS_FILE);
    let (server, rx) = if args.control {
        match std::fs::create_dir_all(&args.state_dir)
            .and_then(|_| ControlServer::spawn(&args.state_dir.join(control::SOCKET_FILE)))
        {
            Ok((s, rx)) => {
                log(&format!("control: {}", s.path().display()));
                (Some(s), Some(rx))
            }
            Err(e) => {
                log(&format!("control socket off: {e}"));
                (None, None)
            }
        }
    } else {
        (None, None)
    };
    let write_status = |d: &Daemon, audio: Option<&Audio>, running: bool| {
        if server.is_some() {
            let _ = control::write_status(&status_file, &d.status(audio, running));
        }
    };

    let mut audio = if args.dummy {
        let cycles = args
            .seconds
            .map(|s| (s * args.audio.dummy_rate as f64 / args.audio.block as f64) as u64);
        Audio::Dummy(DummyService::start(
            &args.audio,
            cycles,
            stop.clone(),
            &mut d.hostio,
            Some(host.clone()),
        ))
    } else {
        Audio::Driver(DriverService::new(&args.audio, Some(host.clone())))
    };
    log(&format!("routing: {}", host.summary()));
    let mut last_status = Instant::now() - Duration::from_secs(2);
    while !stop.load(Relaxed) {
        match &mut audio {
            Audio::Driver(s) => s.poll(&mut d.hostio, &mut log),
            Audio::Dummy(s) => {
                if s.poll(&mut d.hostio) {
                    break;
                }
            }
        }
        d.hostio.tick();
        if let Some(e) = &mut d.engineer {
            e.tick();
        }
        d.serve(rx.as_ref(), Some(&audio));
        if last_status.elapsed() >= Duration::from_secs(1) {
            write_status(&d, Some(&audio), true);
            last_status = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    match audio {
        Audio::Driver(mut s) => s.shutdown(&mut d.hostio),
        Audio::Dummy(s) => {
            stop.store(true, Relaxed);
            let r = s.finish(&mut d.hostio);
            println!(
                "dummy clock: {} cycles of {} us, avg {:.1} us ({:.1}%), max {:.1} us ({:.1}%), \
                 {} over period, {} late starts",
                r.cycles,
                r.period_ns / 1000,
                r.avg_cycle_ns as f64 / 1e3,
                r.avg_cycle_ns as f64 / r.period_ns as f64 * 100.0,
                r.max_cycle_ns as f64 / 1e3,
                r.max_cycle_ns as f64 / r.period_ns as f64 * 100.0,
                r.over_period,
                r.late_starts
            );
        }
    }
    // finalize recordings (the audio session has ended; every captured block is drained)
    drop(usb_rec);
    if let Some(r) = &d.recorder {
        r.shutdown();
    }
    write_status(&d, None, false);
    if let Some(s) = server {
        s.stop();
    }
    if let Some(h) = d.osc.take() {
        h.stop();
    }
    d.midi = None;
    drop(midi_in);
    // flush the autosave last (after the OSC server stopped taking changes)
    console.stop();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_line_names_binary_and_version() {
        let v = version_line();
        assert!(v.starts_with("x32-sim "));
        assert!(v.ends_with(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn parses_flags() {
        let p = |s: &str| parse(s.split_whitespace().map(String::from));
        let a = p("--dummy-clock --seconds 2.5 --block 32 --workers 3 --no-rt --shm /x").unwrap();
        assert!(a.dummy && !a.audio.rt);
        assert_eq!(a.seconds, Some(2.5));
        assert_eq!((a.audio.block, a.audio.workers), (32, Some(3)));
        assert_eq!(a.audio.shm_name, "/x");
        assert_eq!(p("").unwrap().audio, AudioOptions::default());
        assert!(p("--block 8").is_err());
        assert!(p("--bogus").is_err());
        assert!(p("--workers").is_err());
        assert_eq!(p("").unwrap().osc, OscOptions::default());
        let a =
            p("--osc-port 0 --osc-bind 127.0.0.1 --ip 10.0.0.2 --name FOH --scene x.scn").unwrap();
        assert_eq!(a.osc.port, 0);
        assert_eq!(a.osc.bind, std::net::Ipv4Addr::LOCALHOST);
        assert_eq!(a.osc.ip, Some(std::net::Ipv4Addr::new(10, 0, 0, 2)));
        assert_eq!(a.osc.name, "FOH");
        assert_eq!(a.osc.scene.as_deref(), Some(Path::new("x.scn")));
        assert!(!p("--no-osc").unwrap().osc.enabled);
        assert!(p("--synthetic-meters").unwrap().osc.synthetic_meters);
        assert!(p("").unwrap().midi);
        assert!(!p("--no-midi").unwrap().midi);
        assert_eq!(p("").unwrap().hostio_sim, None);
        let a = p("--hostio-sim ppm=40,buffer=128").unwrap();
        assert_eq!(a.hostio_sim.map(|d| (d.ppm, d.buffer)), Some((40.0, 128)));
        assert!(p("--hostio-sim ppm=x").is_err());
        assert!(!USAGE.contains("hostio-sim"), "hidden (soak test only)");
        assert!(!p("").unwrap().osc.synthetic_meters);
        assert!(p("--osc-port 70000").is_err());
        assert!(p("--ip nope").is_err());
        let a = p("--hostio /x/h.toml --state-dir /tmp/s --no-control").unwrap();
        assert_eq!(a.hostio, Some(PathBuf::from("/x/h.toml")));
        assert_eq!(a.state_dir, PathBuf::from("/tmp/s"));
        assert!(!a.control);
        assert_eq!(
            parse(["--ctl".to_string(), "reload-hostio".to_string()])
                .unwrap()
                .ctl
                .as_deref(),
            Some("reload-hostio")
        );
        assert!(p("--hostio").is_err());
        assert!(p("--hostio a --no-hostio").is_err());
        assert_eq!(p("").unwrap().state_dir, control::default_state_dir());
        // X025
        assert_eq!(p("").unwrap().soundcheck, None, "persisted setting");
        assert_eq!(
            p("--no-virtual-soundcheck").unwrap().soundcheck,
            Some(false)
        );
        assert_eq!(
            p("--no-virtual-soundcheck --virtual-soundcheck")
                .unwrap()
                .soundcheck,
            Some(true)
        );
        assert_eq!(p("").unwrap().audio.dummy_tone, 0b11);
        assert_eq!(
            p("--dummy-tone 28,1").unwrap().audio.dummy_tone,
            1 << 27 | 1
        );
        assert!(p("--dummy-tone 33").is_err());
        assert!(p("--dummy-tone x").is_err());
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("x32sim-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn initial_hostio_prefers_flag_then_state_dir() {
        let dir = tmp("init");
        let p = |s: String| parse(s.split_whitespace().map(String::from)).unwrap();
        let mut log = |_: &str| {};
        let base = format!("--state-dir {}", dir.display());
        // nothing configured: the built-in control-room route
        let s = initial_hostio(&p(base.clone()), &mut log).unwrap();
        assert_eq!(s, HostIoSetting::builtin());
        assert_eq!(
            s.config().unwrap().routes[0].to_string(),
            r#"cr.L+cr.R -> "default" 1/2"#
        );
        assert_eq!(s.path(), None);
        // state-dir file
        std::fs::write(dir.join(control::HOSTIO_FILE), x32_hostio::EXAMPLE_TOML).unwrap();
        let s = initial_hostio(&p(base.clone()), &mut log).unwrap();
        assert_eq!(s.path(), Some(dir.join(control::HOSTIO_FILE).as_path()));
        assert_eq!(
            initial_hostio(&p(format!("{base} --no-hostio")), &mut log).unwrap(),
            HostIoSetting::Off
        );
        // --hostio must load
        let bad = dir.join("bad.toml");
        std::fs::write(&bad, "[[route]]\nmap = 'nope'\n").unwrap();
        assert!(
            initial_hostio(&p(format!("{base} --hostio {}", bad.display())), &mut log).is_err()
        );
        // a broken state-dir file is reported and outputs are off
        std::fs::write(dir.join(control::HOSTIO_FILE), "x = ").unwrap();
        let mut msgs = Vec::new();
        let s = initial_hostio(&p(base), &mut |m: &str| msgs.push(m.to_string())).unwrap();
        assert_eq!(s, HostIoSetting::Off);
        assert_eq!(msgs.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn soundcheck_flag_is_three_way() {
        let dir = tmp("sc3");
        let p = |s: &str| {
            parse(
                format!("--state-dir {} {s}", dir.display())
                    .split_whitespace()
                    .map(String::from),
            )
            .unwrap()
        };
        // no flag, nothing persisted: on
        assert!(initial_soundcheck(&p("")));
        control::write_soundcheck(&dir, false).unwrap();
        assert!(!initial_soundcheck(&p("")), "persisted off");
        assert!(initial_soundcheck(&p("--virtual-soundcheck")), "flag wins");
        control::write_soundcheck(&dir, true).unwrap();
        assert!(!initial_soundcheck(&p("--no-virtual-soundcheck")));
        assert!(initial_soundcheck(&p("")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn control_commands_drive_hostio() {
        let dir = tmp("cmd");
        let a = parse(["--state-dir".to_string(), dir.display().to_string()]).unwrap();
        let mut d = Daemon {
            hostio: HostIo::new(HostIoSetting::Off, None),
            args: a,
            started: Instant::now(),
            stop: Arc::new(AtomicBool::new(false)),
            osc: None,
            library: None,
            host: None,
            midi: None,
            ab: None,
            recorder: None,
            engineer: None,
        };
        assert_eq!(
            d.execute(&Command::parse("loudness").unwrap(), None),
            Err("no meters".into())
        );
        assert!(d
            .execute(&Command::Ping, None)
            .unwrap()
            .starts_with("x32-sim "));
        // reload without a file anywhere -> error naming the state-dir file
        let e = d.execute(&Command::ReloadHostIo(None), None).unwrap_err();
        assert!(e.contains(control::HOSTIO_FILE), "{e}");
        std::fs::write(dir.join(control::HOSTIO_FILE), x32_hostio::EXAMPLE_TOML).unwrap();
        let ok = d.execute(&Command::ReloadHostIo(None), None).unwrap();
        assert!(ok.contains("card/31+card/32"), "{ok}");
        let other = dir.join("other.toml");
        std::fs::write(&other, "[[route]]\nmap = 'aux/1-2 -> \"X\" 3/4'\n").unwrap();
        let ok = d
            .execute(&Command::ReloadHostIo(Some(other.clone())), None)
            .unwrap();
        assert!(ok.contains("aux/1+aux/2"), "{ok}");
        let st: serde_json::Value =
            serde_json::from_str(&d.execute(&Command::Status, None).unwrap()).unwrap();
        assert_eq!(st["hostio_path"], other.display().to_string());
        assert!(st["audio"].is_null());
        // reload re-reads the current file
        std::fs::write(&other, "[[route]]\nmap = 'p16/1 -> \"X\" 1'\n").unwrap();
        assert!(d
            .execute(&Command::ReloadHostIo(None), None)
            .unwrap()
            .contains("p16/1"));
        assert_eq!(
            d.execute(&Command::HostIoOff, None).unwrap(),
            "host outputs off"
        );
        assert!(d.execute(&Command::Devices, None).unwrap().starts_with('['));
        assert_eq!(d.execute(&Command::Quit, None).unwrap(), "stopping");
        assert!(d.stop.load(Relaxed));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// X063: `scene-load` recalls a `.scn` into the live store and names the file in the status.
    /// (Routing follows any store change through the routing watch while a console is attached:
    /// `console_host_tests`.)
    #[test]
    fn scene_load_recalls_into_live_store() {
        let dir = tmp("scene");
        let a = parse(["--state-dir".to_string(), dir.display().to_string()]).unwrap();
        let mut store = x32_model::power_on();
        let prep = ConsoleHost::prepare(&mut store);
        let store = Arc::new(store);
        prep.shared(&store);
        let host = prep.start(store.clone(), false);
        let mut d = Daemon {
            hostio: HostIo::new(HostIoSetting::Off, None),
            args: a,
            started: Instant::now(),
            stop: Arc::new(AtomicBool::new(false)),
            osc: None,
            library: None,
            host: Some(host.clone()),
            midi: None,
            ab: None,
            recorder: None,
            engineer: None,
        };
        let name = store.schema().lookup_param("/ch/01/config/name").unwrap();
        let text = |id| {
            let mut s = String::new();
            store.format_value(id, &mut s).unwrap();
            s
        };
        assert!(!text(name).contains("Kick"));
        let scn = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/Rivers.scn");
        let line = format!("scene-load {}", scn.display());
        let r = d.execute(&Command::parse(&line).unwrap(), None).unwrap();
        assert!(r.contains("lines applied, 0 rejected"), "{r}");
        assert!(text(name).contains("Kick"), "{}", text(name));
        let st: serde_json::Value =
            serde_json::from_str(&d.execute(&Command::Status, None).unwrap()).unwrap();
        assert_eq!(st["scene_file"], scn.display().to_string());
        let missing = dir.join("missing.scn");
        let e = d
            .execute(&Command::SceneLoad(missing.clone()), None)
            .unwrap_err();
        assert!(e.contains("missing.scn"), "{e}");
        assert_eq!(
            absolutize_ctl("scene-load x.scn"),
            format!(
                "scene-load {}",
                std::env::current_dir().unwrap().join("x.scn").display()
            )
        );
        assert_eq!(absolutize_ctl("status"), "status");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
