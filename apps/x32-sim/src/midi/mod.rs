//! MIDI (X055 receive, X057 transmit and DAW remote): the X32's MIDI implementation on a
//! CoreMIDI virtual destination and source both named [`PORT_NAME`], so a DAW (REAPER) can
//! recall scenes, snippets and cues, move faders/mutes/pans from its timeline, follow the
//! console, and use the group section as a Mackie Control / HUI / CC control surface. Facts and
//! sources: docs/research/midi.md; user recipe: docs/user/daw-sync.md.
//!
//! Received (Behringer "X32 MIDI Implementation", 06 May 2014, "permanent MIDI assignments";
//! channels 1-based as in the document, programs/controllers 0-based as on the wire):
//!
//! | MIDI ch | message | number | action |
//! |---|---|---|---|
//! | 1 | program change | 0-99 | recall scene 00-99 (`/-action/goscene`) |
//! | 2 | program change | 0-99 | recall snippet 00-99 (`/-action/gosnippet`) |
//! | 3-6 | program change | 0-127 | go to cue position `(ch-3)*128 + program` (`/-action/gocue`) |
//! | 1 | control change | CC 0-79 | strip fader, 0-127, 95 = 0 dB |
//! | 2 | control change | CC 0-79 | strip mute, >= 64 = muted |
//! | 3 | control change | CC 0-79 | strip pan, 1-127, 64 = centre |
//! | 2 | control change | CC 80-85 | mute group 1-6, >= 64 = on |
//!
//! Strips 0-79 are the console's strip order ([`x32_model::show::strip_path`]): ch 1-32,
//! aux in 1-8, FX returns 1-8, bus 1-16, matrix 1-6, main LR, M/C, DCA 1-8.
//!
//! Transmitted ([`feedback`], X057): the same CCs as feedback when the console changes (from
//! X32-Edit, a recall, ...), and program changes on recall plus a cue's own MIDI event.
//!
//! Gating by `/-prefs/remote/ioenable` (X32-Edit Setup > Remote, "MIDI Control Interface";
//! bit layout reverse-engineered from X32-Edit 4.4.1, see [`IoEnable`]): nothing is received or
//! sent unless the "MIDI In/Out" or "Card MIDI" port is enabled (the virtual port stands in for
//! both); each message class needs its "MIDI Receive" / "MIDI Transmit" check mark. The power-on
//! value is all off, like the console.
//!
//! DAW remote ([`daw`], X057): while `/-prefs/remote/enable` is ON, the group section talks
//! `/-prefs/remote/protocol` (MC, HUI or CC) instead: received notes/CCs/pitch bends/SysEx go to
//! the [`daw::Surface`], the permanent CC assignments are off in both directions (the
//! document's table is "REMOTE OFF"), program changes still recall and are still sent.
//!
//! Recalls go through the X015 show library ([`ShowLibrary::recall_scene`] etc.), so they honour
//! scene safes and strip safes and are pushed to every `/xremote` client like a recall from
//! X32-Edit. Bytes from CoreMIDI's thread are handed to one worker thread ([`Midi`]) that parses
//! and applies them, polls the console for CC feedback every [`POLL`] and transmits (file reads,
//! locks and CoreMIDI sends stay off CoreMIDI's thread). Feedback loops: values set from MIDI
//! are not echoed, and recalls triggered by a received program change are not transmitted.
//! On other platforms the port is unavailable; the parser, mapping and surface are portable.

// the portable parts are only reached through the CoreMIDI port (and the tests) elsewhere
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

#[cfg(target_os = "macos")]
mod coremidi;
pub mod daw;
pub mod feedback;

use std::cell::Cell;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Serialize;
use x32_model::show::{strip_path, STRIPS};
use x32_model::{ParamId, ParamStore, CUES, ORIGIN_LOCAL, SCENES, SNIPPETS};

use crate::library::{Recall, ShowLibrary};
use crate::persist::LogFn;
use daw::{Protocol, Surface, SurfaceReport};
use feedback::{Feedback, Kind};

/// Name of the CoreMIDI virtual destination and source (a MIDI output and input in a DAW).
pub const PORT_NAME: &str = "X32 Simulator MIDI";
/// CC feedback poll period.
pub const POLL: Duration = Duration::from_millis(10);
/// Longest SysEx kept (longer ones are dropped).
const MAX_SYSEX: usize = 1024;

// ---- wire messages ---------------------------------------------------------------------------

/// A received message the X32 acts on (channel 0-based).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Msg {
    ProgramChange {
        ch: u8,
        program: u8,
    },
    ControlChange {
        ch: u8,
        cc: u8,
        value: u8,
    },
    /// Note on; a note off arrives as velocity 0.
    NoteOn {
        ch: u8,
        note: u8,
        vel: u8,
    },
    /// 14-bit pitch bend `0..=16383`.
    PitchBend {
        ch: u8,
        value: u16,
    },
    /// A complete SysEx, `F0 .. F7` inclusive.
    SysEx(Vec<u8>),
}

/// MIDI 1.0 byte-stream parser: running status, real-time bytes (F8-FF) anywhere, SysEx
/// collected up to [`MAX_SYSEX`] bytes, system common messages skipped, other channel messages
/// (aftertouch, ...) consumed and dropped. State carries across [`Parser::feed`] calls (a
/// message may span packets).
#[derive(Clone, Debug, Default)]
pub struct Parser {
    /// Current status (running status for channel messages), 0 = none.
    status: u8,
    /// Data bytes of the message in progress.
    data: [u8; 2],
    have: usize,
    /// Inside a SysEx (until F7 or the next status byte).
    sysex: bool,
    sysex_buf: Vec<u8>,
}

/// Data bytes a status byte takes (channel and system common).
fn data_len(status: u8) -> usize {
    match status & 0xf0 {
        0xc0 | 0xd0 => 1,
        0x80..=0xe0 => 2,
        _ => match status {
            0xf1 | 0xf3 => 1,
            0xf2 => 2,
            _ => 0,
        },
    }
}

impl Parser {
    pub fn new() -> Parser {
        Parser::default()
    }

    /// Parse `bytes`, calling `out` for every complete message of a [`Msg`] kind.
    pub fn feed(&mut self, bytes: &[u8], mut out: impl FnMut(Msg)) {
        for &b in bytes {
            if b >= 0xf8 {
                continue; // real-time: does not affect running status
            }
            if b & 0x80 != 0 {
                if b == 0xf7 && self.sysex {
                    self.sysex_buf.push(0xf7);
                    if self.sysex_buf.len() <= MAX_SYSEX {
                        out(Msg::SysEx(std::mem::take(&mut self.sysex_buf)));
                    }
                }
                self.sysex_buf.clear();
                self.have = 0;
                self.sysex = b == 0xf0;
                if self.sysex {
                    self.sysex_buf.push(0xf0);
                }
                // system common cancels running status; F7 ends a SysEx
                self.status = if b < 0xf0 || data_len(b) > 0 { b } else { 0 };
                continue;
            }
            if self.sysex {
                if self.sysex_buf.len() <= MAX_SYSEX {
                    self.sysex_buf.push(b);
                }
                continue;
            }
            if self.status == 0 {
                continue;
            }
            self.data[self.have] = b;
            self.have += 1;
            if self.have < data_len(self.status) {
                continue;
            }
            self.have = 0;
            let ch = self.status & 0x0f;
            let [d0, d1] = self.data;
            match self.status & 0xf0 {
                0xc0 => out(Msg::ProgramChange { ch, program: d0 }),
                0xb0 => out(Msg::ControlChange {
                    ch,
                    cc: d0,
                    value: d1,
                }),
                0x90 => out(Msg::NoteOn {
                    ch,
                    note: d0,
                    vel: d1,
                }),
                0x80 => out(Msg::NoteOn {
                    ch,
                    note: d0,
                    vel: 0,
                }),
                0xe0 => out(Msg::PitchBend {
                    ch,
                    value: (d1 as u16) << 7 | d0 as u16,
                }),
                _ => {}
            }
            if self.status >= 0xf0 {
                self.status = 0; // no running status for system common
            }
        }
    }

    /// All messages in `bytes`.
    #[cfg(test)]
    pub fn parse(&mut self, bytes: &[u8]) -> Vec<Msg> {
        let mut v = Vec::new();
        self.feed(bytes, |m| v.push(m));
        v
    }
}

// ---- preferences -----------------------------------------------------------------------------

/// `/-prefs/remote/ioenable` (14 bits). X32-Edit's Setup > Remote page binds one check box per
/// bit (`midiIO[k] = ioenable >> k & 1`, X32-Edit 4.4.1 at 0x100331b90; layout in
/// `MidiSetup::resized`): the left column is "MIDI Receive", the right "MIDI Transmit".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct IoEnable(pub u32);

#[allow(dead_code)] // every bit is named
impl IoEnable {
    /// "MIDI In/Out" (the DIN ports).
    pub const PORT_MIDI: u32 = 1 << 0;
    /// "Card MIDI" (expansion card MIDI).
    pub const PORT_CARD: u32 = 1 << 1;
    // bit 2: a Cparam X32-Edit creates but does not show on the page (unknown).
    pub const PC_RX: u32 = 1 << 3;
    pub const PC_TX: u32 = 1 << 4;
    pub const FADER_RX: u32 = 1 << 5;
    pub const FADER_TX: u32 = 1 << 6;
    pub const MUTE_RX: u32 = 1 << 7;
    pub const MUTE_TX: u32 = 1 << 8;
    pub const PAN_RX: u32 = 1 << 9;
    pub const PAN_TX: u32 = 1 << 10;
    /// "OSC over MIDI Sysex".
    pub const OSC_SYSEX: u32 = 1 << 11;
    /// "X-TOUCH over MIDI", "X-TOUCH over Ethernet".
    pub const XTOUCH_MIDI: u32 = 1 << 12;
    pub const XTOUCH_ETH: u32 = 1 << 13;
    /// What docs/user/daw-sync.md tells users to enable: MIDI In/Out port, all four receives.
    pub const DAW_SYNC: u32 =
        Self::PORT_MIDI | Self::PC_RX | Self::FADER_RX | Self::MUTE_RX | Self::PAN_RX;
    /// The four transmit check marks.
    pub const ALL_TX: u32 = Self::PC_TX | Self::FADER_TX | Self::MUTE_TX | Self::PAN_TX;

    fn has(self, bit: u32) -> bool {
        self.0 & bit != 0
    }

    /// The virtual port receives and sends when either MIDI port is enabled.
    pub fn port(self) -> bool {
        self.has(Self::PORT_MIDI | Self::PORT_CARD)
    }
}

/// The preferences a message is checked against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prefs {
    pub ioenable: IoEnable,
    /// `/-prefs/remote/enable` ON: DAW-remote mode (control changes not taken as assignments).
    pub remote: bool,
    /// `/-prefs/remote/protocol`.
    pub protocol: Protocol,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            ioenable: IoEnable::default(),
            remote: false,
            protocol: Protocol::Mc,
        }
    }
}

// ---- mapping ---------------------------------------------------------------------------------

/// What a message does to the console.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Scene(usize),
    Snippet(usize),
    Cue(usize),
    /// Strip `0..80`, OSC fader value `0..=1` (0.75 = 0 dB).
    Fader(usize, f32),
    /// Strip `0..80`, muted.
    Mute(usize, bool),
    /// Strip `0..80`, OSC pan value `0..=1` (0.5 = centre).
    Pan(usize, f32),
    /// Mute group `1..=6`, on.
    MuteGroup(usize, bool),
}

/// CC value -> X32 fader position: 0..95 -> 0..0.75 (-oo..0 dB), 95..127 -> 0.75..1 (+10 dB),
/// so 95 is exactly 0 dB as the document states (piecewise linear: the document gives no curve).
pub fn fader_from_cc(v: u8) -> f32 {
    let v = v.min(127) as f32;
    if v <= 95.0 {
        v / 95.0 * 0.75
    } else {
        0.75 + (v - 95.0) / 32.0 * 0.25
    }
}

/// CC value -> X32 pan: 1..127 -> 0..1 (64 = centre; 0 is taken as 1).
pub fn pan_from_cc(v: u8) -> f32 {
    (v.clamp(1, 127) - 1) as f32 / 126.0
}

/// Map one message to its action under `prefs` (`None`: ignored, disabled, or a DAW-remote
/// message).
pub fn map(m: &Msg, prefs: Prefs) -> Option<Action> {
    let io = prefs.ioenable;
    if !io.port() {
        return None;
    }
    match *m {
        Msg::ProgramChange { ch, program } => {
            if !io.has(IoEnable::PC_RX) {
                return None;
            }
            let p = program as usize;
            match ch {
                0 if p < SCENES => Some(Action::Scene(p)),
                1 if p < SNIPPETS => Some(Action::Snippet(p)),
                2..=5 => {
                    let i = (ch as usize - 2) * 128 + p;
                    (i < CUES).then_some(Action::Cue(i))
                }
                _ => None,
            }
        }
        Msg::ControlChange { ch, cc, value } => {
            if prefs.remote {
                return None;
            }
            let s = cc as usize;
            let on = value >= 64;
            match ch {
                0 if s < STRIPS && io.has(IoEnable::FADER_RX) => {
                    Some(Action::Fader(s, fader_from_cc(value)))
                }
                1 if s < STRIPS && io.has(IoEnable::MUTE_RX) => Some(Action::Mute(s, on)),
                1 if (80..86).contains(&s) && io.has(IoEnable::MUTE_RX) => {
                    Some(Action::MuteGroup(s - 79, on))
                }
                2 if s < STRIPS && io.has(IoEnable::PAN_RX) => {
                    Some(Action::Pan(s, pan_from_cc(value)))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

// ---- the MIDI console ------------------------------------------------------------------------

thread_local! {
    /// Set while this thread applies a received message: recalls it causes are not transmitted.
    static APPLYING_RX: Cell<bool> = const { Cell::new(false) };
}

/// Whether the current thread is applying a received MIDI message (recall observers use it to
/// drop recalls a DAW triggered, so they are not sent back).
pub fn applying_rx() -> bool {
    APPLYING_RX.with(Cell::get)
}

/// Message counters (`status.json` `midi`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    pub received: u64,
    pub sent: u64,
}

/// The console's MIDI side: parses and applies received bytes, produces the bytes to transmit
/// (CC feedback, recall events, DAW-remote messages). Not thread-safe by itself: one owner (the
/// worker thread, or a test).
pub struct Remote {
    store: Arc<ParamStore>,
    library: Arc<ShowLibrary>,
    parser: Parser,
    ioenable: Option<ParamId>,
    remote_enable: Option<ParamId>,
    protocol: Option<ParamId>,
    feedback: Feedback,
    pub surface: Surface,
    /// Remote mode and protocol last seen (the surface resets when they change).
    surface_mode: Option<Protocol>,
    out: Vec<u8>,
    pub counters: Counters,
    log: LogFn,
}

impl Remote {
    pub fn new(store: Arc<ParamStore>, library: Arc<ShowLibrary>, log: LogFn) -> Remote {
        let sc = store.schema();
        let ioenable = sc.lookup_param("/-prefs/remote/ioenable");
        let remote_enable = sc.lookup_param("/-prefs/remote/enable");
        let protocol = sc.lookup_param("/-prefs/remote/protocol");
        let feedback = Feedback::new(&store);
        Remote {
            store,
            library,
            parser: Parser::new(),
            ioenable,
            remote_enable,
            protocol,
            feedback,
            surface: Surface::default(),
            surface_mode: None,
            out: Vec::new(),
            counters: Counters::default(),
            log,
        }
    }

    /// The current preferences.
    pub fn prefs(&self) -> Prefs {
        prefs_of(
            &self.store,
            self.ioenable,
            self.remote_enable,
            self.protocol,
        )
    }

    /// The DAW-remote protocol if the remote is on (resets the surface when it changes).
    fn surface_protocol(&mut self, prefs: Prefs) -> Option<Protocol> {
        let mode = prefs.remote.then_some(prefs.protocol);
        if mode != self.surface_mode {
            self.surface_mode = mode;
            self.surface.reset();
        }
        mode
    }

    /// Parse and apply `bytes`; returns the actions that were applied. Replies (HUI ping,
    /// Mackie handshake) are queued for [`Remote::take_output`].
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Action> {
        let mut msgs = Vec::new();
        self.parser.feed(bytes, |m| msgs.push(m));
        let mut done = Vec::new();
        for m in msgs {
            self.counters.received += 1;
            let prefs = self.prefs();
            if !matches!(m, Msg::ProgramChange { .. }) {
                if let Some(p) = self.surface_protocol(prefs) {
                    let n = self.surface.receive(p, &m, &mut self.out);
                    self.counters.sent += n as u64;
                    continue;
                }
            }
            let Some(a) = map(&m, prefs) else {
                continue;
            };
            APPLYING_RX.with(|f| f.set(true));
            let r = self.apply(a);
            APPLYING_RX.with(|f| f.set(false));
            match r {
                Ok(()) => done.push(a),
                Err(e) => (self.log)(&format!("midi {m:?}: {e}")),
            }
        }
        done
    }

    /// Queue the CC feedback for console changes since the last poll; returns the count.
    pub fn poll(&mut self) -> usize {
        let prefs = self.prefs();
        self.surface_protocol(prefs);
        let n = self.feedback.poll(&self.store, prefs, &mut self.out);
        self.counters.sent += n as u64;
        n
    }

    /// Queue the messages a recall transmits (callers drop recalls caused by received MIDI).
    pub fn on_recall(&mut self, r: Recall) -> usize {
        let n = feedback::recall_messages(&self.store, r, self.prefs(), &mut self.out);
        self.counters.sent += n as u64;
        n
    }

    /// Operate the group section in DAW-remote mode (`midi-remote` control command): returns
    /// a description of the messages queued.
    pub fn surface_command(&mut self, cmd: &str) -> Result<String, String> {
        let prefs = self.prefs();
        let Some(p) = self.surface_protocol(prefs) else {
            return Err("DAW remote is off (/-prefs/remote/enable OFF)".into());
        };
        let input = daw::parse_command(cmd)?;
        let start = self.out.len();
        let n = self.surface.input(p, input, &mut self.out)?;
        self.counters.sent += n as u64;
        let hex: Vec<String> = self.out[start..]
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect();
        Ok(format!("{} {n} message(s): {}", p.name(), hex.join(" ")))
    }

    /// The surface state while the remote is on.
    pub fn surface_report(&self) -> Option<SurfaceReport> {
        self.surface_mode.map(|p| self.surface.report(p))
    }

    /// Bytes to transmit (complete messages), emptied.
    pub fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.out)
    }

    fn set_float(&self, path: &str, f: f32) -> Result<(), String> {
        let p = self.param(path)?;
        self.store
            .set_osc_float(p, f, ORIGIN_LOCAL)
            .map(drop)
            .map_err(|e| format!("{path}: {e:?}"))
    }

    fn set_raw(&self, path: &str, raw: i32) -> Result<(), String> {
        let p = self.param(path)?;
        self.store
            .set_raw(p, raw, ORIGIN_LOCAL)
            .map(drop)
            .map_err(|e| format!("{path}: {e:?}"))
    }

    fn param(&self, path: &str) -> Result<ParamId, String> {
        self.store
            .schema()
            .lookup_param(path)
            .ok_or_else(|| format!("no parameter {path}"))
    }

    /// Mix parameter `field` (`fader`, `on`, `pan`) of strip `s`; DCAs have no `mix` node,
    /// and matrices, M/C and DCAs have no pan (`None`).
    pub(crate) fn strip_param(s: usize, field: &str) -> Option<String> {
        let base = strip_path(s)?;
        if base.starts_with("/dca/") {
            return (field != "pan").then(|| format!("{base}/{field}"));
        }
        if field == "pan" && (base.starts_with("/mtx/") || base == "/main/m") {
            return None;
        }
        Some(format!("{base}/mix/{field}"))
    }

    /// Apply one action. Values set here are taken as already transmitted (no echo).
    pub fn apply(&mut self, a: Action) -> Result<(), String> {
        let r = match a {
            Action::Scene(i) => self.library.recall_scene(i).map(drop),
            Action::Snippet(i) => self.library.recall_snippet(i).map(drop),
            Action::Cue(i) => self.library.go_cue(i),
            Action::Fader(s, f) => {
                let p = Self::strip_param(s, "fader").ok_or("no strip")?;
                self.set_float(&p, f)
            }
            Action::Mute(s, muted) => {
                let p = Self::strip_param(s, "on").ok_or("no strip")?;
                self.set_raw(&p, !muted as i32)
            }
            Action::Pan(s, f) => match Self::strip_param(s, "pan") {
                Some(p) => self.set_float(&p, f),
                None => Ok(()), // no pan on this strip: ignored like the console
            },
            Action::MuteGroup(g, on) => self.set_raw(&format!("/config/mute/{g}"), on as i32),
        };
        match a {
            Action::Fader(s, _) => self.feedback.resync(&self.store, Kind::Fader, s),
            Action::Mute(s, _) => self.feedback.resync(&self.store, Kind::Mute, s),
            Action::Pan(s, _) => self.feedback.resync(&self.store, Kind::Pan, s),
            Action::MuteGroup(g, _) => self.feedback.resync(&self.store, Kind::MuteGroup, g - 1),
            _ => {}
        }
        r
    }
}

fn prefs_of(
    store: &ParamStore,
    ioenable: Option<ParamId>,
    remote: Option<ParamId>,
    protocol: Option<ParamId>,
) -> Prefs {
    let raw = |p: Option<ParamId>| p.map_or(0, |p| store.get_raw(p));
    Prefs {
        ioenable: IoEnable(raw(ioenable) as u32),
        remote: raw(remote) != 0,
        protocol: Protocol::from_raw(raw(protocol)),
    }
}

// ---- the service -----------------------------------------------------------------------------

/// What the worker thread handles.
enum Event {
    /// Bytes received on the port.
    Rx(Vec<u8>),
    /// A recall the console made (not caused by received MIDI).
    Recall(Recall),
    /// `midi-remote` control command.
    Surface(String, Sender<Result<String, String>>),
    Stop,
}

/// `status.json` `midi` (X057).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct MidiReport {
    /// CoreMIDI device name (destination and source).
    pub port: String,
    /// The CoreMIDI port exists (false on Linux/Windows, or if CoreMIDI failed: see `error`).
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// `/-prefs/remote/ioenable`.
    pub ioenable: u32,
    /// MIDI In/Out or Card MIDI enabled (the port receives and sends).
    pub enabled: bool,
    /// DAW remote: `OFF`, or the protocol (`MC`, `HUI`, `CC`).
    pub remote: String,
    /// Messages received / sent since start.
    pub received: u64,
    pub sent: u64,
    /// The group section while the DAW remote is on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface: Option<SurfaceReport>,
}

/// State the worker shares with the daemon.
struct Shared {
    #[cfg(target_os = "macos")]
    port: Mutex<Option<coremidi::Port>>,
    /// Port set-up outcome: `None` pending, `Some(Ok)` / `Some(Err(why))`.
    port_state: Mutex<Option<Result<(), String>>>,
    counters: Mutex<Counters>,
    surface: Mutex<Option<SurfaceReport>>,
}

/// Where transmitted bytes go (the CoreMIDI source, or a test capture).
type Sink = Box<dyn FnMut(&[u8]) + Send>;

/// The running MIDI service: the worker thread and (on macOS) the CoreMIDI port. Dropping it
/// disposes the port and joins the worker.
pub struct Midi {
    shared: Arc<Shared>,
    tx: Sender<Event>,
    worker: Option<JoinHandle<()>>,
    store: Arc<ParamStore>,
    library: Arc<ShowLibrary>,
}

impl Midi {
    /// Start the worker (no port yet). Transmitted bytes go to `sink` (`None`: the port).
    fn spawn(
        store: Arc<ParamStore>,
        library: Arc<ShowLibrary>,
        log: LogFn,
        sink: Option<Sink>,
    ) -> std::io::Result<Midi> {
        let shared = Arc::new(Shared {
            #[cfg(target_os = "macos")]
            port: Mutex::new(None),
            port_state: Mutex::new(None),
            counters: Mutex::new(Counters::default()),
            surface: Mutex::new(None),
        });
        let (tx, rx): (Sender<Event>, Receiver<Event>) = mpsc::channel();
        let mut remote = Remote::new(store.clone(), library.clone(), log.clone());
        let sh = shared.clone();
        let mut sink: Sink = match sink {
            Some(s) => s,
            None => {
                let sh = shared.clone();
                let log = log.clone();
                Box::new(move |b: &[u8]| {
                    #[cfg(target_os = "macos")]
                    if let Some(p) = &*lock(&sh.port) {
                        if let Err(e) = p.send(b) {
                            log(&format!("midi send: {e}"));
                        }
                    }
                    let _ = (&sh, &log, b);
                })
            }
        };
        let worker = std::thread::Builder::new()
            .name("x32-midi".into())
            .spawn(move || {
                let mut next_poll = Instant::now();
                loop {
                    let wait = next_poll.saturating_duration_since(Instant::now());
                    match rx.recv_timeout(wait) {
                        Ok(Event::Rx(b)) => {
                            remote.feed(&b);
                        }
                        Ok(Event::Recall(r)) => {
                            remote.on_recall(r);
                        }
                        Ok(Event::Surface(cmd, reply)) => {
                            let _ = reply.send(remote.surface_command(&cmd));
                        }
                        Ok(Event::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                        Err(RecvTimeoutError::Timeout) => {}
                    }
                    if Instant::now() >= next_poll {
                        remote.poll();
                        next_poll = Instant::now() + POLL;
                    }
                    let out = remote.take_output();
                    if !out.is_empty() {
                        sink(&out);
                    }
                    *lock(&sh.counters) = remote.counters;
                    if remote.surface.take_dirty() || remote.surface_mode.is_none() {
                        *lock(&sh.surface) = remote.surface_report();
                    }
                }
            })?;
        // recalls from X32-Edit / OSC / the control socket are transmitted
        let t = Mutex::new(tx.clone());
        library.on_recall(Some(Arc::new(move |r| {
            if !applying_rx() {
                let _ = lock(&t).send(Event::Recall(r));
            }
        })));
        Ok(Midi {
            shared,
            tx,
            worker: Some(worker),
            store,
            library,
        })
    }

    /// Create the CoreMIDI port (macOS; blocking: CoreMIDI's client set-up can take a while).
    fn open_port(&self) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        {
            let tx = Mutex::new(self.tx.clone());
            let r = coremidi::Port::create(PORT_NAME, move |b| {
                let _ = lock(&tx).send(Event::Rx(b));
            })
            .map(|p| {
                *lock(&self.shared.port) = Some(p);
            });
            *lock(&self.shared.port_state) = Some(r.clone());
            r
        }
        #[cfg(not(target_os = "macos"))]
        {
            let e = "MIDI needs CoreMIDI (macOS); use OSC /-action/goscene instead".to_string();
            *lock(&self.shared.port_state) = Some(Err(e.clone()));
            Err(e)
        }
    }

    /// `status.json` `midi`.
    pub fn report(&self) -> MidiReport {
        let sc = self.store.schema();
        let prefs = prefs_of(
            &self.store,
            sc.lookup_param("/-prefs/remote/ioenable"),
            sc.lookup_param("/-prefs/remote/enable"),
            sc.lookup_param("/-prefs/remote/protocol"),
        );
        let c = *lock(&self.shared.counters);
        let state = lock(&self.shared.port_state).clone();
        MidiReport {
            port: PORT_NAME.into(),
            available: matches!(state, Some(Ok(()))),
            error: state.and_then(Result::err),
            ioenable: prefs.ioenable.0,
            enabled: prefs.ioenable.port(),
            remote: if prefs.remote {
                prefs.protocol.name().into()
            } else {
                "OFF".into()
            },
            received: c.received,
            sent: c.sent,
            surface: if prefs.remote {
                lock(&self.shared.surface).clone()
            } else {
                None
            },
        }
    }

    /// Operate the group section in DAW-remote mode (`midi-remote` control command).
    pub fn surface(&self, cmd: &str) -> Result<String, String> {
        let (rtx, rrx) = mpsc::channel();
        self.tx
            .send(Event::Surface(cmd.to_string(), rtx))
            .map_err(|_| "midi worker stopped".to_string())?;
        rrx.recv_timeout(Duration::from_secs(2))
            .map_err(|_| "midi worker did not answer".to_string())?
    }

    /// Feed bytes as if received on the port.
    #[cfg(test)]
    pub fn inject(&self, bytes: &[u8]) {
        let _ = self.tx.send(Event::Rx(bytes.to_vec()));
    }
}

impl Drop for Midi {
    fn drop(&mut self) {
        self.library.on_recall(None);
        #[cfg(target_os = "macos")]
        drop(lock(&self.shared.port).take()); // no more callbacks after this
        let _ = self.tx.send(Event::Stop);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Start the worker and create the port [`PORT_NAME`] (blocking). Elsewhere than macOS: an
/// error saying MIDI is unavailable.
#[cfg_attr(not(test), allow(dead_code))]
pub fn start(
    store: Arc<ParamStore>,
    library: Arc<ShowLibrary>,
    log: LogFn,
) -> Result<Midi, String> {
    let m = Midi::spawn(store, library, log, None).map_err(|e| e.to_string())?;
    m.open_port()?;
    Ok(m)
}

/// The daemon's MIDI: the worker starts at once; the CoreMIDI port is created on a background
/// thread so CoreMIDI's client set-up never delays the OSC server or the audio start. `None`
/// if the worker thread could not start.
pub fn start_daemon(console: &crate::osc::ConsoleState) -> Option<Arc<Midi>> {
    let log: LogFn = Arc::new(|m: &str| eprintln!("{m}"));
    let m = match Midi::spawn(console.store.clone(), console.library.clone(), log, None) {
        Ok(m) => Arc::new(m),
        Err(e) => {
            eprintln!("midi off: {e}");
            return None;
        }
    };
    // the set-up thread holds a clone until it finishes (a set-up still hanging at exit is
    // left behind rather than blocking it); nothing to join
    let m2 = m.clone();
    let _ = std::thread::Builder::new()
        .name("x32-midi-setup".into())
        .spawn(move || match m2.open_port() {
            Ok(()) => println!(
                "midi: \"{PORT_NAME}\" in/out (X32 MIDI assignments, transmit, DAW remote; \
                 enable in X32-Edit Setup > Remote)"
            ),
            Err(e) => eprintln!("midi off: {e}"),
        });
    Some(m)
}

/// Worker only, no port; transmitted bytes are appended to the returned buffer (tests).
#[cfg(test)]
fn start_capture(store: Arc<ParamStore>, library: Arc<ShowLibrary>) -> (Midi, Arc<Mutex<Vec<u8>>>) {
    let cap = Arc::new(Mutex::new(Vec::new()));
    let c = cap.clone();
    let m = Midi::spawn(
        store,
        library,
        Arc::new(|_: &str| {}),
        Some(Box::new(move |b: &[u8]| lock(&c).extend_from_slice(b))),
    )
    .unwrap();
    (m, cap)
}
#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, UdpSocket};
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use x32_proto::{Arg, Message};

    use super::*;
    use crate::library::Recall;
    use crate::osc::{self, ConsoleState, OscOptions};
    use crate::persist::tests::tmp;

    const ALL: Prefs = Prefs {
        ioenable: IoEnable(IoEnable::DAW_SYNC),
        remote: false,
        protocol: Protocol::Mc,
    };

    fn pc(ch: u8, program: u8) -> Msg {
        Msg::ProgramChange { ch, program }
    }

    fn cc(ch: u8, cc: u8, value: u8) -> Msg {
        Msg::ControlChange { ch, cc, value }
    }

    #[test]
    fn parser_handles_running_status_realtime_and_sysex() {
        let mut p = Parser::new();
        // PC ch1 5, CC ch2 7=100, running-status CC 8=0, clock inside a message, aftertouch
        let m = p.parse(&[0xc0, 5, 0xb1, 7, 0xf8, 100, 8, 0, 0xa0, 60, 100, 0xc2, 0x7f]);
        assert_eq!(m, vec![pc(0, 5), cc(1, 7, 100), cc(1, 8, 0), pc(2, 127)]);
        // running-status program changes
        assert_eq!(
            p.parse(&[0xc0, 1, 2, 3]),
            vec![pc(0, 1), pc(0, 2), pc(0, 3)]
        );
        // a message split across feeds
        assert_eq!(p.parse(&[0xb0, 10]), vec![]);
        assert_eq!(p.parse(&[64]), vec![cc(0, 10, 64)]);
        // SysEx is collected and cancels running status; data without status is dropped
        assert_eq!(
            p.parse(&[0xf0, 0x00, 0x20, 0xf8, 0x32, 0xf7, 5, 0xc3, 9]),
            vec![Msg::SysEx(vec![0xf0, 0x00, 0x20, 0x32, 0xf7]), pc(3, 9)]
        );
        // a SysEx interrupted by a status byte is dropped
        assert_eq!(p.parse(&[0xf0, 1, 2, 0xc0, 1]), vec![pc(0, 1)]);
        // notes (note off = velocity 0) and 14-bit pitch bend
        assert_eq!(
            p.parse(&[0x90, 60, 100, 0x80, 60, 64, 0xe2, 0x7f, 0x7f, 0x00, 0x40]),
            vec![
                Msg::NoteOn {
                    ch: 0,
                    note: 60,
                    vel: 100
                },
                Msg::NoteOn {
                    ch: 0,
                    note: 60,
                    vel: 0
                },
                Msg::PitchBend {
                    ch: 2,
                    value: 16383
                },
                Msg::PitchBend { ch: 2, value: 8192 },
            ]
        );
        // system common (song position) cancels running status
        assert_eq!(p.parse(&[0xb0, 1, 2, 0xf2, 0, 0, 3, 4]), vec![cc(0, 1, 2)]);
        // pitch bend parsed, channel pressure consumed with the right data length
        assert_eq!(
            p.parse(&[0xe0, 0, 64, 0xd0, 5, 0xc0, 4]),
            vec![Msg::PitchBend { ch: 0, value: 8192 }, pc(0, 4)]
        );
    }

    #[test]
    fn program_changes_map_to_scene_snippet_cue() {
        assert_eq!(map(&pc(0, 0), ALL), Some(Action::Scene(0)));
        assert_eq!(map(&pc(0, 99), ALL), Some(Action::Scene(99)));
        assert_eq!(map(&pc(0, 100), ALL), None);
        assert_eq!(map(&pc(1, 7), ALL), Some(Action::Snippet(7)));
        assert_eq!(map(&pc(1, 100), ALL), None);
        assert_eq!(map(&pc(2, 0), ALL), Some(Action::Cue(0)));
        assert_eq!(map(&pc(2, 127), ALL), Some(Action::Cue(127)));
        assert_eq!(map(&pc(3, 0), ALL), Some(Action::Cue(128)));
        assert_eq!(map(&pc(5, 115), ALL), Some(Action::Cue(499)));
        assert_eq!(map(&pc(5, 116), ALL), None, "beyond the 500 cue positions");
        assert_eq!(map(&pc(6, 0), ALL), None);
        assert_eq!(map(&pc(15, 0), ALL), None);
    }

    #[test]
    fn control_changes_map_to_strips_and_mute_groups() {
        assert_eq!(map(&cc(0, 0, 95), ALL), Some(Action::Fader(0, 0.75)));
        assert_eq!(map(&cc(0, 79, 127), ALL), Some(Action::Fader(79, 1.0)));
        assert_eq!(map(&cc(0, 80, 0), ALL), None);
        assert_eq!(map(&cc(1, 5, 127), ALL), Some(Action::Mute(5, true)));
        assert_eq!(map(&cc(1, 5, 0), ALL), Some(Action::Mute(5, false)));
        assert_eq!(map(&cc(1, 80, 127), ALL), Some(Action::MuteGroup(1, true)));
        assert_eq!(map(&cc(1, 85, 0), ALL), Some(Action::MuteGroup(6, false)));
        assert_eq!(map(&cc(1, 86, 127), ALL), None);
        assert_eq!(map(&cc(2, 3, 64), ALL), Some(Action::Pan(3, 0.5)));
        assert_eq!(map(&cc(3, 3, 64), ALL), None);
        assert_eq!(fader_from_cc(0), 0.0);
        assert_eq!(fader_from_cc(95), 0.75);
        assert_eq!(fader_from_cc(127), 1.0);
        assert!(fader_from_cc(94) < 0.75 && fader_from_cc(96) > 0.75);
        assert_eq!(pan_from_cc(1), 0.0);
        assert_eq!(pan_from_cc(0), 0.0);
        assert_eq!(pan_from_cc(127), 1.0);
    }

    #[test]
    fn prefs_gate_each_message_class() {
        let with = |bits: u32| Prefs {
            ioenable: IoEnable(bits),
            ..Prefs::default()
        };
        // power-on: everything off
        assert_eq!(map(&pc(0, 1), Prefs::default()), None);
        // receive enabled but no port
        assert_eq!(map(&pc(0, 1), with(IoEnable::PC_RX)), None);
        // Card MIDI counts as a port too
        assert_eq!(
            map(&pc(0, 1), with(IoEnable::PORT_CARD | IoEnable::PC_RX)),
            Some(Action::Scene(1))
        );
        // transmit bits do not enable receiving
        let port = IoEnable::PORT_MIDI;
        assert_eq!(map(&pc(0, 1), with(port | IoEnable::PC_TX)), None);
        assert_eq!(map(&cc(0, 1, 1), with(port | IoEnable::PC_RX)), None);
        assert!(map(&cc(0, 1, 1), with(port | IoEnable::FADER_RX)).is_some());
        assert_eq!(map(&cc(1, 1, 1), with(port | IoEnable::FADER_RX)), None);
        assert!(map(&cc(1, 1, 1), with(port | IoEnable::MUTE_RX)).is_some());
        assert!(map(&cc(1, 80, 1), with(port | IoEnable::MUTE_RX)).is_some());
        assert!(map(&cc(2, 1, 1), with(port | IoEnable::PAN_RX)).is_some());
        assert_eq!(map(&cc(2, 1, 1), with(port | IoEnable::MUTE_RX)), None);
        // remote (DAW control surface) mode: CCs off, program changes still recall
        let remote = Prefs {
            remote: true,
            ..ALL
        };
        assert_eq!(
            map(
                &Msg::NoteOn {
                    ch: 0,
                    note: 0,
                    vel: 1
                },
                ALL
            ),
            None
        );
        assert_eq!(map(&cc(0, 1, 1), remote), None);
        assert_eq!(map(&pc(0, 1), remote), Some(Action::Scene(1)));
    }

    // ---- console rig: OSC server on an ephemeral 127.0.0.1 port, temp state dir ----------------

    struct Rig {
        console: Option<ConsoleState>,
        dir: PathBuf,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            if let Some(c) = self.console.take() {
                c.stop();
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Rig {
        fn new(tag: &str) -> Rig {
            let dir = tmp(&format!("x055-{tag}"));
            let opts = OscOptions {
                port: 0,
                bind: Ipv4Addr::LOCALHOST,
                ip: Some(Ipv4Addr::LOCALHOST),
                autosave: None,
                ..Default::default()
            };
            let bank = x32_engine::meters::LevelBank::shared();
            let console =
                osc::start(&opts, &dir, x32_model::power_on(), &bank, &mut |_| {}).unwrap();
            Rig {
                console: Some(console),
                dir,
            }
        }

        fn c(&self) -> &ConsoleState {
            self.console.as_ref().unwrap()
        }

        fn store(&self) -> &ParamStore {
            &self.c().store
        }

        fn raw(&self, path: &str) -> i32 {
            let st = self.store();
            st.get_raw(st.schema().lookup_param(path).unwrap())
        }

        fn float(&self, path: &str) -> f32 {
            let st = self.store();
            st.get_osc_float(st.schema().lookup_param(path).unwrap())
        }

        fn set_float(&self, path: &str, f: f32) {
            let st = self.store();
            st.set_osc_float(st.schema().lookup_param(path).unwrap(), f, ORIGIN_LOCAL)
                .unwrap();
        }

        fn set_raw(&self, path: &str, v: i32) {
            let st = self.store();
            st.set_raw(st.schema().lookup_param(path).unwrap(), v, ORIGIN_LOCAL)
                .unwrap();
        }

        fn remote(&self) -> Remote {
            Remote::new(
                self.c().store.clone(),
                self.c().library.clone(),
                Arc::new(|_: &str| {}),
            )
        }

        /// Scene 3 = ch 1 fader at 0 dB, the current state = ch 1 fader at -oo.
        fn save_scene3(&self) {
            self.set_float("/ch/01/mix/fader", 0.75);
            self.c().library.save_scene(3, "Verse", "").unwrap();
            self.set_float("/ch/01/mix/fader", 0.0);
        }

        /// Wait until `pred` holds (worker thread / UDP).
        fn until(&self, ms: u64, pred: impl Fn(&Rig) -> bool) -> bool {
            let end = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < end {
                if pred(self) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            pred(self)
        }
    }

    #[test]
    fn program_change_recalls_scene_only_when_enabled() {
        let r = Rig::new("pc");
        r.save_scene3();
        let mut m = r.remote();
        // power-on prefs: ignored
        assert!(m.feed(&[0xc0, 3]).is_empty());
        assert_eq!(r.float("/ch/01/mix/fader"), 0.0);
        // enable the way X32-Edit does (Setup > Remote check boxes)
        r.set_raw("/-prefs/remote/ioenable", IoEnable::DAW_SYNC as i32);
        assert_eq!(m.feed(&[0xc0, 3]), vec![Action::Scene(3)]);
        assert!((r.float("/ch/01/mix/fader") - 0.75).abs() < 1e-3);
        assert_eq!(r.raw("/-show/prepos/current"), 3);
        // an empty scene is not recalled (logged)
        assert!(m.feed(&[0xc0, 4]).is_empty());
    }

    #[test]
    fn snippets_cues_and_control_changes_apply() {
        let r = Rig::new("cc");
        r.set_raw("/-prefs/remote/ioenable", IoEnable::DAW_SYNC as i32);
        r.save_scene3();
        // a cue at position 0 recalling scene 3
        r.c().library.add_cue(100, "Verse").unwrap();
        r.set_raw("/-show/showfile/cue/000/scene", 3);
        let mut m = r.remote();
        assert_eq!(m.feed(&[0xc2, 0]), vec![Action::Cue(0)]);
        assert!((r.float("/ch/01/mix/fader") - 0.75).abs() < 1e-3);
        // faders: ch 2, bus 1 (strip 48), DCA 1 (strip 72), main LR (70)
        m.feed(&[0xb0, 1, 95, 48, 127, 72, 0, 70, 95]);
        assert!((r.float("/ch/02/mix/fader") - 0.75).abs() < 1e-3);
        assert_eq!(r.float("/bus/01/mix/fader"), 1.0);
        assert_eq!(r.float("/dca/1/fader"), 0.0);
        assert!((r.float("/main/st/mix/fader") - 0.75).abs() < 1e-3);
        // mutes: ch 2 muted, DCA 1 muted, then ch 2 unmuted; mute group 3 on
        m.feed(&[0xb1, 1, 127, 72, 127, 82, 127]);
        assert_eq!(r.raw("/ch/02/mix/on"), 0);
        assert_eq!(r.raw("/dca/1/on"), 0);
        assert_eq!(r.raw("/config/mute/3"), 1);
        m.feed(&[0xb1, 1, 0]);
        assert_eq!(r.raw("/ch/02/mix/on"), 1);
        // pans: ch 2 hard left; matrix 1 (strip 64) has no pan: ignored, not an error
        assert_eq!(m.feed(&[0xb2, 1, 1, 64, 1]).len(), 2);
        assert_eq!(r.float("/ch/02/mix/pan"), 0.0);
        // snippet slot without data: nothing applied
        assert!(m.feed(&[0xc1, 0]).is_empty());
    }

    #[test]
    fn worker_applies_injected_bytes() {
        let r = Rig::new("worker");
        r.set_raw("/-prefs/remote/ioenable", IoEnable::DAW_SYNC as i32);
        let (h, _) = start_capture(r.c().store.clone(), r.c().library.clone());
        h.inject(&[0xb0, 0, 95]);
        assert!(r.until(2000, |r| (r.float("/ch/01/mix/fader") - 0.75).abs() < 1e-3));
        drop(h); // joins the worker
    }

    /// The OSC alternative (docs/user/daw-sync.md): `/-action/goscene` with an int, and with a
    /// string as REAPER's `LAST_MARKER_NUMBER` feedback sends it.
    #[test]
    fn osc_goscene_recalls_with_int_and_string() {
        let r = Rig::new("osc");
        r.save_scene3();
        let to = r.c().server.as_ref().unwrap().local_addr();
        let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let send = |addr: &str, a: Arg| {
            sock.send_to(&Message::new(addr, vec![a]).to_vec(), to)
                .unwrap();
        };
        send("/-action/goscene", Arg::Int(3));
        assert!(r.until(2000, |r| (r.float("/ch/01/mix/fader") - 0.75).abs() < 1e-3));
        r.set_float("/ch/01/mix/fader", 0.0);
        send("/-action/goscene", Arg::Str("3".into()));
        assert!(r.until(2000, |r| (r.float("/ch/01/mix/fader") - 0.75).abs() < 1e-3));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn packet_list_walk() {
        // two packets: [C0 03] then [B0 00 5F], arm64 4-byte alignment between them
        let mut b = [0u8; 64];
        b[0] = 2;
        b[4 + 8] = 2; // length
        b[4 + 10] = 0xc0;
        b[4 + 11] = 3;
        let second = 16; // 4 + 10 + 2, already 4-aligned
        b[second + 8] = 3;
        b[second + 10..second + 13].copy_from_slice(&[0xb0, 0, 0x5f]);
        let mut out = Vec::new();
        unsafe { coremidi::packet_bytes(b.as_ptr(), &mut out) };
        assert_eq!(out, vec![0xc0, 3, 0xb0, 0, 0x5f]);
    }

    /// Real CoreMIDI loopback: create the port, send it a program change from another client
    /// and listen to its source for CC feedback. Needs a MIDI server (a logged-in macOS session), so not part of `make check`.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "needs a live CoreMIDI server (macOS GUI session): cargo test -p x32-sim coremidi_loopback -- --ignored"]
    fn coremidi_loopback() {
        let r = Rig::new("coremidi");
        r.set_raw("/-prefs/remote/ioenable", IoEnable::DAW_SYNC as i32);
        r.save_scene3();
        let h = start(
            r.c().store.clone(),
            r.c().library.clone(),
            Arc::new(|m: &str| eprintln!("{m}")),
        )
        .unwrap();
        let (dest, source) = lock(&h.shared.port).as_ref().unwrap().endpoints();
        let (tx, rx) = mpsc::channel();
        let client = coremidi::TestClient::new(source, tx).unwrap();
        r.set_raw(
            "/-prefs/remote/ioenable",
            (IoEnable::DAW_SYNC | IoEnable::ALL_TX) as i32,
        );
        client.send(dest, &[0xc0, 3]).unwrap();
        assert!(r.until(3000, |r| (r.float("/ch/01/mix/fader") - 0.75).abs() < 1e-3));
        // transmit: a fader change from elsewhere comes back as CC feedback on the source
        r.set_float("/ch/05/mix/fader", 0.75);
        let mut got = Vec::new();
        let end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < end && !got.windows(3).any(|w| w == [0xb0, 4, 95]) {
            if let Ok(b) = rx.recv_timeout(Duration::from_millis(50)) {
                got.extend(b);
            }
        }
        assert!(got.windows(3).any(|w| w == [0xb0, 4, 95]), "{got:02x?}");
        // the PC-triggered recall itself was not sent back
        assert!(!got.contains(&0xc0), "{got:02x?}");
        drop(client);
        drop(h);
    }

    // ---- transmit (X057) ---------------------------------------------------------------------

    #[test]
    fn cc_feedback_follows_console_changes_per_tx_bit() {
        let r = Rig::new("fb");
        let mut m = r.remote();
        // nothing enabled: changes are absorbed, nothing sent
        r.set_float("/ch/01/mix/fader", 0.75);
        assert_eq!(m.poll(), 0);
        // port + fader transmit only
        let tx = IoEnable::PORT_MIDI | IoEnable::FADER_TX;
        r.set_raw("/-prefs/remote/ioenable", tx as i32);
        assert_eq!(m.poll(), 0, "enabling transmit does not dump the console");
        r.set_float("/bus/01/mix/fader", 1.0);
        r.set_raw("/ch/02/mix/on", 0); // mute: its bit is off
        assert_eq!(m.poll(), 1);
        assert_eq!(m.take_output(), [0xb0, 48, 127]);
        // all transmit bits: mute, pan (channel 3), mute group (channel 2 CC 80-85), DCA mute
        r.set_raw(
            "/-prefs/remote/ioenable",
            (IoEnable::PORT_MIDI | IoEnable::ALL_TX) as i32,
        );
        m.poll();
        m.take_output();
        r.set_raw("/ch/03/mix/on", 0);
        r.set_float("/ch/03/mix/pan", 0.0);
        r.set_raw("/config/mute/2", 1);
        r.set_raw("/dca/8/on", 0);
        r.set_float("/dca/8/fader", 1.0);
        assert_eq!(m.poll(), 5);
        let out = m.take_output();
        for msg in [
            [0xb1, 2, 127],
            [0xb2, 2, 1],
            [0xb1, 81, 127],
            [0xb1, 79, 127],
            [0xb0, 79, 127],
        ] {
            assert!(out.windows(3).any(|w| w == msg), "{msg:02x?} in {out:02x?}");
        }
        // unchanged: nothing more
        assert_eq!(m.poll(), 0);
        // DAW remote on: the permanent CCs are off in both directions
        r.set_raw("/-prefs/remote/enable", 1);
        r.set_float("/ch/04/mix/fader", 0.75);
        assert_eq!(m.poll(), 0);
    }

    #[test]
    fn received_values_are_not_echoed() {
        let r = Rig::new("echo");
        r.set_raw(
            "/-prefs/remote/ioenable",
            (IoEnable::DAW_SYNC | IoEnable::ALL_TX) as i32,
        );
        let mut m = r.remote();
        // every fader / pan value survives the store's quantisation without an echo
        for v in [0u8, 1, 50, 94, 95, 96, 126, 127] {
            m.feed(&[0xb0, 7, v, 0xb2, 7, v.max(1), 0xb1, 7, v, 0xb1, 83, v]);
            assert_eq!(m.poll(), 0, "value {v}");
            assert!(m.take_output().is_empty());
        }
        // the same strip changed from elsewhere afterwards is sent
        r.set_float("/ch/08/mix/fader", 0.0);
        assert_eq!(m.poll(), 1);
    }

    #[test]
    fn recalls_transmit_program_changes_and_cue_events() {
        let r = Rig::new("recall");
        let mut m = r.remote();
        let rec = |m: &mut Remote, x| {
            m.on_recall(x);
            m.take_output()
        };
        // program change transmit off: nothing
        r.set_raw("/-prefs/remote/ioenable", IoEnable::DAW_SYNC as i32);
        assert!(rec(&mut m, Recall::Scene(3)).is_empty());
        r.set_raw(
            "/-prefs/remote/ioenable",
            (IoEnable::PORT_CARD | IoEnable::PC_TX) as i32,
        );
        assert_eq!(rec(&mut m, Recall::Scene(3)), [0xc0, 3]);
        assert_eq!(rec(&mut m, Recall::Snippet(99)), [0xc1, 99]);
        // cue 300 without its own event: the mirror of the receive table (ch 5, 300-256)
        r.c().library.add_cue(100, "A").unwrap();
        assert_eq!(rec(&mut m, Recall::Cue(300)), [0xc4, 44]);
        // cue 0 with a note event on channel 10, then a CC, then a program change
        let cue = |f: &str, v: i32| r.set_raw(&format!("/-show/showfile/cue/000/{f}"), v);
        cue("miditype", 3);
        cue("midichan", 10);
        cue("midipara1", 60);
        cue("midipara2", 100);
        assert_eq!(
            rec(&mut m, Recall::Cue(0)),
            [0xc2, 0, 0x99, 60, 100, 0x89, 60, 0]
        );
        cue("miditype", 2);
        assert_eq!(rec(&mut m, Recall::Cue(0)), [0xc2, 0, 0xb9, 60, 100]);
        cue("miditype", 1);
        assert_eq!(rec(&mut m, Recall::Cue(0)), [0xc2, 0, 0xc9, 60]);
        // the DAW remote does not stop recall events
        r.set_raw("/-prefs/remote/enable", 1);
        assert_eq!(rec(&mut m, Recall::Scene(1)), [0xc0, 1]);
    }

    #[test]
    fn remote_mode_routes_messages_to_the_surface() {
        let r = Rig::new("daw");
        r.set_raw(
            "/-prefs/remote/ioenable",
            (IoEnable::DAW_SYNC | IoEnable::ALL_TX) as i32,
        );
        r.save_scene3();
        let mut m = r.remote();
        assert!(m.surface_command("select 1").is_err(), "remote off");
        // HUI: ping is answered, a host fader CC moves the group fader, not ch 1
        r.set_raw("/-prefs/remote/enable", 1);
        r.set_raw("/-prefs/remote/protocol", 1);
        assert!(m
            .feed(&[0x90, 0, 0, 0xb0, 0x00, 0x7f, 0xb0, 0x20, 0x7f])
            .is_empty());
        assert_eq!(m.take_output(), [0x90, 0, 0x7f]);
        assert_eq!(r.float("/ch/01/mix/fader"), 0.0);
        let rep = m.surface_report().unwrap();
        assert!(rep.connected && rep.faders[0] == 1.0 && rep.protocol == "HUI");
        // program changes still recall in remote mode
        assert_eq!(m.feed(&[0xc0, 3]), vec![Action::Scene(3)]);
        // a control operation is transmitted
        let s = m.surface_command("mute 2").unwrap();
        assert!(s.starts_with("HUI 4 message(s): B0 0F 01 B0 2F 42"), "{s}");
        assert_eq!(m.take_output().len(), 12);
        // switching protocol resets the surface
        r.set_raw("/-prefs/remote/protocol", 0);
        m.poll();
        assert!(!m.surface_report().unwrap().connected);
        assert!(m.surface_command("fader 9 1").is_err());
        r.set_raw("/-prefs/remote/enable", 0);
        m.poll();
        assert_eq!(m.surface_report(), None);
    }

    /// The worker: recalls made elsewhere (OSC) are transmitted, recalls a received program
    /// change triggered are not (no loop with a DAW echoing MIDI back); status counters.
    #[test]
    fn worker_transmits_recalls_but_not_its_own() {
        let r = Rig::new("worker-tx");
        r.set_raw(
            "/-prefs/remote/ioenable",
            (IoEnable::DAW_SYNC | IoEnable::PC_TX) as i32,
        );
        r.save_scene3();
        let (h, cap) = start_capture(r.c().store.clone(), r.c().library.clone());
        h.inject(&[0xc0, 3]);
        assert!(r.until(2000, |r| (r.float("/ch/01/mix/fader") - 0.75).abs() < 1e-3));
        r.c().library.recall_scene(3).unwrap();
        assert!(r.until(2000, |_| lock(&cap).len() >= 2));
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(
            *lock(&cap),
            [0xc0, 3],
            "only the OSC/library recall is sent"
        );
        let rep = h.report();
        assert_eq!((rep.received, rep.sent), (1, 1));
        assert_eq!(rep.remote, "OFF");
        assert!(rep.enabled && rep.surface.is_none());
        assert_eq!(rep.port, PORT_NAME);
        // surface command through the worker
        assert!(h.surface("sof").is_err());
        r.set_raw("/-prefs/remote/enable", 1);
        r.set_raw("/-prefs/remote/protocol", 2);
        assert!(h
            .surface("sof")
            .unwrap()
            .starts_with("CC 1 message(s): B0 30 7F"));
        assert!(r.until(2000, |_| h
            .report()
            .surface
            .is_some_and(|s| s.sends_on_fader)));
        assert_eq!(h.report().remote, "CC");
        drop(h);
        // the observer is gone with the worker
        r.c().library.recall_scene(3).unwrap();
    }
}
