//! Local control channel for front ends (the future X32SimMenu menu-bar app, X054). Forked from
//! wing-simulator wing-sim `control.rs` @ 957b406 (T064), reduced to the commands the X32 daemon
//! supports so far. Nothing here runs on, or talks to, the audio threads.
//!
//! * **Status file** `<state-dir>/status.json` ([`STATUS_FILE`]): a [`DaemonStatus`] JSON
//!   document, rewritten atomically (temp file + rename) about once a second by the daemon's
//!   main loop, and once more with `"running": false` on exit. Readers check `pid` and
//!   `updated_unix` for liveness. Schema fixture: `fixtures/control/status.json`.
//! * **Control socket** `<state-dir>/control.sock` ([`SOCKET_FILE`]): Unix stream socket (on
//!   Windows the file holds a loopback TCP address instead), line protocol. Each request line
//!   gets one reply line, `ok <text>` or `err <text>`:
//!
//! ```text
//! ping                  -> ok x32-sim <version> pid <pid>
//! status                -> ok <DaemonStatus JSON, one line>
//! devices               -> ok [{"name":..,"uid":..,"output_channels":..,"sample_rate":..,"default":..}]
//! reload-hostio [path]  -> ok <routes>   (re-read the host-output TOML, or switch to <path>;
//!                                         applied live: the audio session keeps running)
//! hostio-off            -> ok host outputs off
//! shows                 -> ok ["<name>", ...]   (saved shows in <state-dir>/shows, JSON)
//! show-save <name>      -> ok <path>   (current show -> shows/<name>.shw + scenes/snippets)
//! show-load <name|path> -> ok <report> (a saved show becomes the current show; mix unchanged)
//! show-new [name]       -> ok ...      (empty show: no cues, scenes or snippets)
//! strip-safes [list]    -> ok <list>   (per-strip recall safes: strip indices 0-79 as in
//!                                       x32_model::show::STRIPS, `none` clears; no argument
//!                                       shows the current set)
//! soundcheck [on|off]   -> ok virtual soundcheck on, /config/routing REC, ...  (query / switch
//!                                         virtual soundcheck, X025; the scene is not changed;
//!                                         a switch is persisted in <state-dir>/virtual-soundcheck)
//! midi-remote <op>      -> ok <protocol> <n> message(s): <hex>  (operate the group section in
//!                                         DAW-remote mode, X057: fader N V | select N | solo N |
//!                                         mute N | sof | layer dca|bus1-8|bus9-16|mtx)
//! ab <op>               -> A/B scene compare (X052, crate::ab): status | load a|b <path> |
//!                                         capture a|b [name] | a | b | toggle | off |
//!                                         save a|b <path> | diff [sections] | safes on|off
//! record <op>           -> record outputs to WAV (X051, x32_sim::record): start <tap>...
//!                                         [f32|s24] [path] | stop | pause | resume | status
//! scene-load <path.scn> -> ok <path>: N lines applied, M rejected  (X063: recall a scene file
//!                                         into the live console, full scope like `--scene`;
//!                                         routing refreshes at once; absolute path)
//! loudness <op>         -> engineer loudness meter (X056, crate::loudness): status | reset |
//!                                         source [main|mc|mon|bus N[-N+1]|mtx N[-N+1]]
//! reference <op>        -> reference track A/B on cr / phones (X056): status | load <wav> |
//!                                         unload | on | off | toggle | match on|off |
//!                                         trim <dB> | restart
//! cycles                -> ok {"period_ns":..,"cycles":..,"max_ns":..,"xruns":..,"workers":..,
//!                                         "hist":[[lower_ns,count],..]}  (X061: the engine's
//!                                         cumulative cycle-time histogram, non-empty buckets
//!                                         only; difference two reads for a window's percentiles)
//! quit                  -> ok stopping
//! ```
//!
//! The socket thread only parses lines and forwards [`Request`]s over a channel; the daemon's
//! main loop executes them and answers through [`Request::respond`].

use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use serde::Serialize;

use crate::hostio::BridgeReport;

/// Status file name in the state dir.
pub const STATUS_FILE: &str = "status.json";
/// Control socket name in the state dir.
pub const SOCKET_FILE: &str = "control.sock";
/// Host-output config the daemon uses when no `--hostio` is given (if it exists).
pub const HOSTIO_FILE: &str = "hostio.toml";
/// Persisted virtual soundcheck setting (`on` / `off`), used when neither
/// `--virtual-soundcheck` nor `--no-virtual-soundcheck` is given (X054).
pub const SOUNDCHECK_FILE: &str = "virtual-soundcheck";
/// How long a connection may stay silent before the server drops it.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the server waits for the daemon to execute a request.
pub const EXEC_TIMEOUT: Duration = Duration::from_secs(20);

/// Audio engine state (`status.json` `audio`).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct AudioReport {
    /// `driver` or `dummy`.
    pub mode: String,
    /// Attached to the driver (dummy: running).
    pub attached: bool,
    pub rate: u32,
    pub block: usize,
    /// Frames processed since start.
    pub frames: u64,
    pub load_pct: f64,
    pub peak_load_pct: f64,
    pub avg_cycle_us: f64,
    pub max_cycle_us: f64,
    /// Driver ring xruns as counted in the driver segment (X054): blocks the driver read before the
    /// daemon wrote them (`from_daemon` underruns) plus input blocks overwritten before the
    /// daemon read them (`to_daemon` overruns). Always 0 with the dummy clock.
    pub xruns: u64,
    /// One bridge per host device.
    pub bridges: Vec<BridgeReport>,
    /// Last state message (`audio: attached ...`, `audio: no driver segment ...`).
    pub message: String,
}

/// The daemon's machine-readable status (`status.json`, `status` command).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct DaemonStatus {
    /// `false` in the last document written on shutdown.
    pub running: bool,
    pub pid: u32,
    pub version: String,
    /// Wall-clock time of this document (seconds since the Unix epoch).
    pub updated_unix: f64,
    pub uptime_s: f64,
    pub state_dir: String,
    /// The `--scene` file the daemon started from (X054; `None`: none given).
    pub scene_file: Option<String>,
    /// The host-output TOML in use (`None`: host outputs off).
    pub hostio_path: Option<String>,
    /// Summary of the host-output routes.
    pub hostio: String,
    /// Audio engine.
    pub audio: Option<AudioReport>,
    /// OSC server (X012); omitted when OSC is off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub osc: Option<OscReport>,
    /// Virtual soundcheck on (X025; the same as `routing.virtual_soundcheck`).
    pub virtual_soundcheck: bool,
    /// Live routing (X025).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub routing: Option<x32_sim::console_host::RoutingReport>,
    /// Current show (X054); omitted without a show library.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show: Option<ShowReport>,
    /// MIDI port, transmit counters and DAW-remote surface (X057); omitted with `--no-midi`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub midi: Option<crate::midi::MidiReport>,
    /// A/B scene compare (X052); omitted without a console.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ab: Option<crate::ab::AbReport>,
    /// Recorder and USB recorder emulation (X051); omitted without an audio engine.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record: Option<x32_sim::record::RecordReport>,
    /// Engineer loudness meter and reference track (X056); omitted without a meter bank.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loudness: Option<crate::loudness::LoudnessReport>,
}

/// Show state (`status.json` `show`, X054).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ShowReport {
    /// `/-show/showfile/show/name`.
    pub name: String,
    /// `/-prefs/show_control`: `CUES`, `SCENES` or `SNIPPETS`.
    pub mode: String,
    /// `/-show/prepos/current`: last recalled position (-1: none).
    pub position: i32,
    /// Name of the cue / scene / snippet at `position` in `mode` (empty if none).
    pub item: String,
}

/// OSC server state (`status.json` `osc`).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct OscReport {
    /// Bound `ip:port`.
    pub addr: String,
    /// Console name (`/-prefs/name`).
    pub name: String,
    /// IP reported by `/xinfo`.
    pub ip: String,
    /// Live `/xremote` clients (X32-Edit instances and other remotes).
    pub xremote_clients: usize,
    /// Live subscriptions (meters, `hidden/*`, ...).
    pub subscriptions: usize,
    /// Datagrams received since start.
    pub requests: u64,
}

impl DaemonStatus {
    /// One-line JSON.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"))
    }
}

/// Seconds since the Unix epoch.
pub fn unix_now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// Write `status` to `path` atomically (temp file in the same directory + rename).
pub fn write_status(path: &Path, status: &DaemonStatus) -> io::Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let tmp = path.with_file_name(format!(
        ".{STATUS_FILE}.tmp-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Relaxed)
    ));
    let res = std::fs::write(&tmp, status.to_json()).and_then(|_| std::fs::rename(&tmp, path));
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

/// The persisted virtual soundcheck setting in `dir` (`None`: no file or unreadable content).
pub fn read_soundcheck(dir: &Path) -> Option<bool> {
    match std::fs::read_to_string(dir.join(SOUNDCHECK_FILE))
        .ok()?
        .trim()
    {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

/// Persist the virtual soundcheck setting in `dir` (atomic write).
pub fn write_soundcheck(dir: &Path, on: bool) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    crate::persist::atomic_write(
        &dir.join(SOUNDCHECK_FILE),
        if on { b"on\n" } else { b"off\n" },
    )
}

/// Default state directory: `~/Library/Application Support/X32Simulator` (macOS),
/// `%APPDATA%\X32Simulator` (Windows), `$XDG_DATA_HOME/x32-simulator` (else).
pub fn default_state_dir() -> PathBuf {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let dir = if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library/Application Support/X32Simulator"))
    } else if cfg!(windows) {
        env("APPDATA").map(|a| a.join("X32Simulator"))
    } else {
        env("XDG_DATA_HOME")
            .or_else(|| env("HOME").map(|h| h.join(".local/share")))
            .map(|d| d.join("x32-simulator"))
    };
    dir.unwrap_or_else(|| PathBuf::from("X32Simulator"))
}

/// A parsed control command.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Ping,
    Status,
    /// Host output devices as JSON.
    Devices,
    /// Re-read the host-output TOML (`None`: the current file).
    ReloadHostIo(Option<PathBuf>),
    HostIoOff,
    /// Saved show names.
    Shows,
    ShowSave(String),
    ShowLoad(String),
    ShowNew(String),
    /// Set (`Some`) or show (`None`) the strip recall safes.
    StripSafes(Option<String>),
    /// Virtual soundcheck: `None` queries, `Some(on)` switches.
    Soundcheck(Option<bool>),
    /// Operate the DAW-remote group section (X057, `midi::daw::parse_command`).
    MidiRemote(String),
    /// A/B scene compare (X052).
    Ab(crate::ab::AbCommand),
    /// Record outputs to WAV (X051).
    Record(x32_sim::record::RecordCommand),
    /// Recall a `.scn` file into the live console (X063).
    SceneLoad(PathBuf),
    /// Engineer loudness meter (X056).
    Loudness(crate::loudness::LoudnessCommand),
    /// Reference track A/B (X056).
    Reference(crate::loudness::ReferenceCommand),
    /// The engine's cycle-time histogram (X061).
    Cycles,
    Quit,
}

impl Command {
    /// Parse one request line (`verb [argument to end of line]`).
    pub fn parse(line: &str) -> Result<Self, String> {
        let line = line.trim();
        let (verb, arg) = match line.split_once(char::is_whitespace) {
            Some((v, a)) => (v, a.trim()),
            None => (line, ""),
        };
        let no_arg = |c: Command| {
            if arg.is_empty() {
                Ok(c)
            } else {
                Err(format!("{verb} takes no argument"))
            }
        };
        match verb {
            "ping" => no_arg(Command::Ping),
            "status" => no_arg(Command::Status),
            "devices" => no_arg(Command::Devices),
            "reload-hostio" => Ok(Command::ReloadHostIo(
                (!arg.is_empty()).then(|| PathBuf::from(arg)),
            )),
            "hostio-off" => no_arg(Command::HostIoOff),
            "shows" => no_arg(Command::Shows),
            "show-save" | "show-load" if arg.is_empty() => Err(format!("{verb} needs a name")),
            "show-save" => Ok(Command::ShowSave(arg.into())),
            "show-load" => Ok(Command::ShowLoad(arg.into())),
            "show-new" => Ok(Command::ShowNew(arg.into())),
            "strip-safes" => Ok(Command::StripSafes((!arg.is_empty()).then(|| arg.into()))),
            "soundcheck" => match arg {
                "" => Ok(Command::Soundcheck(None)),
                "on" => Ok(Command::Soundcheck(Some(true))),
                "off" => Ok(Command::Soundcheck(Some(false))),
                a => Err(format!("soundcheck takes on or off, not {a:?}")),
            },
            "midi-remote" if arg.is_empty() => Err("midi-remote needs an operation".into()),
            "midi-remote" => Ok(Command::MidiRemote(arg.into())),
            "ab" => crate::ab::AbCommand::parse(arg).map(Command::Ab),
            "record" => x32_sim::record::RecordCommand::parse(arg).map(Command::Record),
            "scene-load" if arg.is_empty() => Err("scene-load needs a .scn path".into()),
            "scene-load" if !Path::new(arg).is_absolute() => {
                Err(format!("scene-load needs an absolute path, not {arg:?}"))
            }
            "scene-load" => Ok(Command::SceneLoad(arg.into())),
            "loudness" => crate::loudness::LoudnessCommand::parse(arg).map(Command::Loudness),
            "reference" => crate::loudness::ReferenceCommand::parse(arg).map(Command::Reference),
            "cycles" => no_arg(Command::Cycles),
            "quit" => no_arg(Command::Quit),
            "" => Err("empty command".into()),
            v => Err(format!("unknown command {v:?}")),
        }
    }
}

/// A command waiting for the daemon to execute it.
pub struct Request {
    pub cmd: Command,
    reply: SyncSender<Result<String, String>>,
}

impl Request {
    /// Answer the client (`ok <text>` / `err <text>`).
    pub fn respond(self, result: Result<String, String>) {
        let _ = self.reply.send(result);
    }
}

/// Socket transport: a Unix stream socket at the path. std has no Unix sockets on Windows, so
/// there the daemon listens on loopback TCP and writes the address into the same file.
#[cfg(unix)]
mod sock {
    use std::io;
    use std::path::Path;

    pub use std::os::unix::net::UnixListener as Listener;
    pub use std::os::unix::net::UnixStream as Stream;

    pub fn bind(path: &Path) -> io::Result<Listener> {
        Listener::bind(path)
    }

    pub fn connect(path: &Path) -> io::Result<Stream> {
        Stream::connect(path)
    }
}

#[cfg(not(unix))]
mod sock {
    use std::io;
    use std::net::SocketAddr;
    use std::path::Path;

    pub use std::net::TcpListener as Listener;
    pub use std::net::TcpStream as Stream;

    pub fn bind(path: &Path) -> io::Result<Listener> {
        let l = Listener::bind("127.0.0.1:0")?;
        std::fs::write(path, l.local_addr()?.to_string())?;
        Ok(l)
    }

    pub fn connect(path: &Path) -> io::Result<Stream> {
        let addr: SocketAddr = std::fs::read_to_string(path)?
            .trim()
            .parse()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad control address"))?;
        Stream::connect(addr)
    }
}

/// The control socket server (one thread; serves connections one at a time).
pub struct ControlServer {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ControlServer {
    /// Bind `path` (a stale socket file is replaced; a live one is an `AddrInUse` error) and
    /// start serving. Requests arrive on the returned receiver.
    pub fn spawn(path: &Path) -> io::Result<(Self, Receiver<Request>)> {
        if path.exists() {
            if sock::connect(path).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!("{} is served by another process", path.display()),
                ));
            }
            std::fs::remove_file(path)?;
        }
        let listener = sock::bind(path)?;
        listener.set_nonblocking(true)?;
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        let thread = std::thread::Builder::new()
            .name("x32-control".into())
            .spawn(move || {
                while !st.load(Relaxed) {
                    match listener.accept() {
                        Ok((conn, _)) => {
                            let _ = serve(conn, &tx, &st);
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        Err(_) => std::thread::sleep(Duration::from_millis(200)),
                    }
                }
            })?;
        Ok((
            Self {
                path: path.to_path_buf(),
                stop,
                thread: Some(thread),
            },
            rx,
        ))
    }

    /// Socket path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Stop serving and remove the socket file.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

impl Drop for ControlServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn serve(conn: sock::Stream, tx: &mpsc::Sender<Request>, stop: &AtomicBool) -> io::Result<()> {
    conn.set_nonblocking(false)?;
    conn.set_read_timeout(Some(IDLE_TIMEOUT))?;
    let mut out = conn.try_clone()?;
    let mut lines = BufReader::new(conn);
    let mut line = String::new();
    while !stop.load(Relaxed) {
        line.clear();
        if lines.read_line(&mut line)? == 0 {
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        let result = match Command::parse(&line) {
            Err(e) => Err(e),
            Ok(cmd) => {
                let (reply, rx) = mpsc::sync_channel(1);
                if tx.send(Request { cmd, reply }).is_err() {
                    Err("daemon is shutting down".into())
                } else {
                    rx.recv_timeout(EXEC_TIMEOUT)
                        .unwrap_or_else(|_| Err("daemon did not answer".into()))
                }
            }
        };
        let text = match result {
            Ok(t) => format!("ok {}\n", one_line(&t)),
            Err(e) => format!("err {}\n", one_line(&e)),
        };
        out.write_all(text.as_bytes())?;
    }
    Ok(())
}

fn one_line(s: &str) -> String {
    s.trim().replace(['\n', '\r'], " ")
}

/// Client side: send one command line and return the reply (`Ok` for `ok ...`).
pub fn request(path: &Path, line: &str, timeout: Duration) -> Result<String, String> {
    let mut conn = sock::connect(path).map_err(|e| format!("{}: {e}", path.display()))?;
    conn.set_read_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    conn.write_all(format!("{}\n", line.trim()).as_bytes())
        .map_err(|e| e.to_string())?;
    let mut reply = String::new();
    BufReader::new(conn)
        .read_line(&mut reply)
        .map_err(|e| e.to_string())?;
    let reply = reply.trim_end();
    if let Some(r) = reply.strip_prefix("ok") {
        Ok(r.trim_start().to_string())
    } else if let Some(r) = reply.strip_prefix("err") {
        Err(r.trim_start().to_string())
    } else {
        Err(format!("bad reply {reply:?}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("x32ctl-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn parse_commands() {
        assert_eq!(Command::parse("ping\n"), Ok(Command::Ping));
        assert_eq!(Command::parse(" status "), Ok(Command::Status));
        assert_eq!(Command::parse("devices"), Ok(Command::Devices));
        assert_eq!(
            Command::parse("reload-hostio"),
            Ok(Command::ReloadHostIo(None))
        );
        assert_eq!(
            Command::parse("reload-hostio /x/My Routes.toml"),
            Ok(Command::ReloadHostIo(Some("/x/My Routes.toml".into())))
        );
        assert_eq!(Command::parse("hostio-off"), Ok(Command::HostIoOff));
        assert_eq!(Command::parse("quit"), Ok(Command::Quit));
        assert_eq!(Command::parse("cycles"), Ok(Command::Cycles));
        assert!(Command::parse("cycles 1").is_err());
        let scn = std::env::temp_dir().join("My Show.scn");
        assert_eq!(
            Command::parse(&format!("scene-load {}", scn.display())),
            Ok(Command::SceneLoad(scn))
        );
        assert!(Command::parse("scene-load").is_err());
        assert!(Command::parse("scene-load rel.scn").is_err());
        assert_eq!(Command::parse("shows"), Ok(Command::Shows));
        assert_eq!(
            Command::parse("show-save My Show"),
            Ok(Command::ShowSave("My Show".into()))
        );
        assert!(Command::parse("show-load").is_err());
        assert_eq!(
            Command::parse("show-new"),
            Ok(Command::ShowNew(String::new()))
        );
        assert_eq!(
            Command::parse("strip-safes 0,1"),
            Ok(Command::StripSafes(Some("0,1".into())))
        );
        assert_eq!(Command::parse("soundcheck"), Ok(Command::Soundcheck(None)));
        assert_eq!(
            Command::parse("soundcheck on"),
            Ok(Command::Soundcheck(Some(true)))
        );
        assert_eq!(
            Command::parse("soundcheck off"),
            Ok(Command::Soundcheck(Some(false)))
        );
        assert!(Command::parse("soundcheck maybe").is_err());
        assert_eq!(
            Command::parse("midi-remote fader 1 0.5"),
            Ok(Command::MidiRemote("fader 1 0.5".into()))
        );
        assert!(Command::parse("midi-remote").is_err());
        use crate::ab::AbCommand;
        assert_eq!(Command::parse("ab"), Ok(Command::Ab(AbCommand::Status)));
        assert_eq!(
            Command::parse("ab load b /x/My Mix.scn"),
            Ok(Command::Ab(AbCommand::Load(1, "/x/My Mix.scn".into())))
        );
        assert_eq!(
            Command::parse("ab toggle"),
            Ok(Command::Ab(AbCommand::Toggle))
        );
        assert!(Command::parse("ab load c /x.scn").is_err());
        assert!(Command::parse("ab save a").is_err());
        assert!(Command::parse("ping now").is_err());
        assert!(Command::parse("hostio-off x").is_err());
        assert!(Command::parse("").is_err());
        assert!(Command::parse("rm -rf").is_err());
        // X051
        assert_eq!(
            Command::parse("record stop"),
            Ok(Command::Record(x32_sim::record::RecordCommand::Stop))
        );
        assert!(matches!(
            Command::parse("record start mainlr bus/1-2 /x/My Takes"),
            Ok(Command::Record(x32_sim::record::RecordCommand::Start(_)))
        ));
        assert!(Command::parse("record start nope").is_err());
    }

    #[test]
    fn socket_round_trip_and_cleanup() {
        let dir = tmp("sock");
        let path = dir.join(SOCKET_FILE);
        // a stale socket file (nobody listening) is replaced
        drop(sock::bind(&path).unwrap());
        assert!(path.exists());
        let (server, rx) = ControlServer::spawn(&path).unwrap();
        // a second server on the same live socket is refused
        assert_eq!(
            ControlServer::spawn(&path).err().map(|e| e.kind()),
            Some(io::ErrorKind::AddrInUse)
        );
        let daemon = std::thread::spawn(move || {
            let mut seen = Vec::new();
            while let Ok(req) = rx.recv() {
                let r = match &req.cmd {
                    Command::Ping => Ok("pong\nwith newline".into()),
                    Command::ReloadHostIo(p) => Ok(format!("reloaded {p:?}")),
                    Command::Quit => {
                        seen.push(req.cmd.clone());
                        req.respond(Ok("stopping".into()));
                        break;
                    }
                    c => Err(format!("unsupported {c:?}")),
                };
                seen.push(req.cmd.clone());
                req.respond(r);
            }
            seen
        });
        let t = Duration::from_secs(5);
        assert_eq!(request(&path, "ping", t), Ok("pong with newline".into()));
        assert_eq!(
            request(&path, "reload-hostio /a b.toml", t),
            Ok("reloaded Some(\"/a b.toml\")".into())
        );
        assert!(request(&path, "bogus", t).unwrap_err().contains("unknown"));
        assert!(request(&path, "status", t)
            .unwrap_err()
            .contains("unsupported"));
        // several commands on one connection
        let mut c = sock::connect(&path).unwrap();
        c.write_all(b"ping\nquit\n").unwrap();
        let mut r = BufReader::new(c);
        let (mut a, mut b) = (String::new(), String::new());
        r.read_line(&mut a).unwrap();
        r.read_line(&mut b).unwrap();
        drop(r);
        assert_eq!(
            (a.as_str(), b.as_str()),
            ("ok pong with newline\n", "ok stopping\n")
        );
        let seen = daemon.join().unwrap();
        assert_eq!(seen.last(), Some(&Command::Quit));
        // the daemon side is gone: requests fail cleanly instead of hanging
        assert!(request(&path, "ping", t).is_err());
        server.stop();
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `fixtures/control/status.json` is the schema the menu app (X054) decodes: keep in sync.
    #[test]
    fn status_matches_shared_fixture() {
        let dir = "/Users/x/Library/Application Support/X32Simulator";
        let st = DaemonStatus {
            running: true,
            pid: 4242,
            version: "0.1.0".into(),
            updated_unix: 1_793_000_000.5,
            uptime_s: 12.25,
            state_dir: dir.into(),
            scene_file: Some("/Users/x/Scenes/Rivers.scn".into()),
            hostio_path: Some(format!("{dir}/hostio.toml")),
            hostio: "host outputs: card/31+card/32 -> \"Scarlett 2i4 USB\" 1/2".into(),
            audio: Some(AudioReport {
                mode: "driver".into(),
                attached: true,
                rate: 48_000,
                block: 64,
                frames: 588_000,
                load_pct: 7.5,
                peak_load_pct: 12.0,
                avg_cycle_us: 100.0,
                max_cycle_us: 160.0,
                xruns: 2,
                bridges: vec![BridgeReport {
                    device: "Scarlett 2i4 USB".into(),
                    channels: vec![1, 2],
                    taps: vec!["card/31".into(), "card/32".into()],
                    state: "Running".into(),
                    fill_ms: 21.0,
                    target_ms: 21.0,
                    ring_ms: 18.5,
                    latency_ms: Some(23.25),
                    correction_ppm: 1.5,
                    drift_ppm: -0.5,
                    underruns: 0,
                    resyncs: 1,
                    receiving: true,
                    device_rate: 48_000.0,
                    device_buffer: 128,
                    burst_frames: 512,
                    callbacks: 22_050,
                    reconnects: 1,
                    clock_skews: 0,
                    error: None,
                }],
                message: "audio: attached /x32sim.audio.v1 (48000 Hz)".into(),
            }),
            osc: Some(OscReport {
                addr: "0.0.0.0:10023".into(),
                name: "X32 Simulator".into(),
                ip: "192.168.1.20".into(),
                xremote_clients: 1,
                subscriptions: 3,
                requests: 1234,
            }),
            virtual_soundcheck: true,
            routing: Some(x32_sim::console_host::RoutingReport {
                virtual_soundcheck: true,
                switch: "REC".into(),
                attached: true,
                card_strips: 32,
                soundcheck_strips: 32,
                published: 1,
            }),
            show: Some(ShowReport {
                name: "Rivers".into(),
                mode: "SCENES".into(),
                position: 3,
                item: "Verse".into(),
            }),
            midi: Some(crate::midi::MidiReport {
                port: "X32 Simulator MIDI".into(),
                available: true,
                error: None,
                ioenable: 2041,
                enabled: true,
                remote: "MC".into(),
                received: 12,
                sent: 34,
                surface: Some(crate::midi::daw::SurfaceReport {
                    protocol: "MC".into(),
                    connected: true,
                    layer: "BUS 9-16".into(),
                    sends_on_fader: false,
                    faders: vec![0.75, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0],
                    select: vec![true, false, false, false, false, false, false, false],
                    solo: vec![false; 8],
                    mute_leds: vec![false, true, false, false, false, false, false, false],
                    names: vec![
                        "Kick".into(),
                        "Snare".into(),
                        "".into(),
                        "".into(),
                        "".into(),
                        "".into(),
                        "".into(),
                        "Vocals".into(),
                    ],
                }),
            }),
            ab: Some(crate::ab::AbReport {
                active: Some("B".into()),
                safes: true,
                a: Some(crate::ab::SlotReport {
                    name: "Rivers".into(),
                    path: Some("/Users/x/Scenes/rivers-reaper.scn".into()),
                    source: "file".into(),
                    unknown_lines: 0,
                }),
                b: Some(crate::ab::SlotReport {
                    name: "Mix B".into(),
                    path: None,
                    source: "live".into(),
                    unknown_lines: 0,
                }),
            }),
            record: Some(x32_sim::record::RecordReport {
                state: "recording".into(),
                taps: vec!["mainlr".into(), "bus/01-02".into()],
                files: vec![
                    format!("{dir}/recordings/20261101-120000/mainlr.wav"),
                    format!("{dir}/recordings/20261101-120000/bus-01-02.wav"),
                ],
                format: "s24".into(),
                sample_rate: 48_000,
                seconds: 12.5,
                dropped_frames: 0,
                overruns: 0,
                error: None,
                last: None,
                usb: x32_sim::record::UsbReport {
                    state: "REC".into(),
                    file: Some(format!("{dir}/recordings/usb/R_20261101-120500.wav")),
                    seconds: 3.0,
                    dropped_frames: 0,
                    error: None,
                    last: Some("recorded 2.0 s (96000 frames), 1 file(s): R_1.wav".into()),
                },
            }),
            loudness: Some(crate::loudness::LoudnessReport {
                source: "main".into(),
                attached: true,
                rate: 48_000,
                seconds: 182.4,
                momentary: Some(-13.12),
                short_term: Some(-14.05),
                integrated: Some(-14.6),
                lra: Some(6.3),
                momentary_max: Some(-9.87),
                short_term_max: Some(-11.2),
                true_peak: Some(-2.31),
                true_peak_max: Some(-0.42),
                plr: Some(14.18),
                correlation: Some(0.82),
                lapped: 0,
                reference: crate::loudness::ReferenceReport {
                    state: "ready".into(),
                    path: Some("/Users/x/Music/reference-master.wav".into()),
                    name: Some("reference-master.wav".into()),
                    error: None,
                    on: true,
                    engaged: true,
                    matched: true,
                    trim_db: 0.0,
                    match_db: Some(-5.4),
                    gain_db: -5.4,
                    integrated: Some(-9.2),
                    lra: Some(4.1),
                    true_peak_max: Some(0.3),
                    seconds: 214.5,
                    position_s: 63.2,
                    file_rate: 44_100,
                },
            }),
        };
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../../fixtures/control/status.json")).unwrap();
        let ours: serde_json::Value = serde_json::from_str(&st.to_json()).unwrap();
        assert_eq!(ours, fixture);
    }

    #[test]
    fn status_file_is_json() {
        let dir = tmp("status");
        let path = dir.join(STATUS_FILE);
        let st = DaemonStatus {
            running: true,
            pid: 42,
            audio: Some(AudioReport {
                attached: true,
                rate: 48_000,
                load_pct: 12.5,
                ..AudioReport::default()
            }),
            ..DaemonStatus::default()
        };
        write_status(&path, &st).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["pid"], 42);
        assert_eq!(v["audio"]["rate"], 48_000);
        assert_eq!(v["audio"]["load_pct"], 12.5);
        assert!(v["hostio_path"].is_null());
        // no temp files left behind
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn soundcheck_setting_round_trips() {
        let dir = tmp("sc");
        assert_eq!(read_soundcheck(&dir), None);
        write_soundcheck(&dir, false).unwrap();
        assert_eq!(read_soundcheck(&dir), Some(false));
        write_soundcheck(&dir, true).unwrap();
        assert_eq!(read_soundcheck(&dir), Some(true));
        std::fs::write(dir.join(SOUNDCHECK_FILE), "maybe").unwrap();
        assert_eq!(read_soundcheck(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn state_dir_is_per_platform() {
        let d = default_state_dir();
        if cfg!(target_os = "macos") && std::env::var_os("HOME").is_some() {
            assert!(d.ends_with("Library/Application Support/X32Simulator"));
        }
    }
}
