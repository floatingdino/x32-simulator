//! MIDI remote (X055): the X32's permanent MIDI assignments, received on a CoreMIDI virtual
//! destination named [`PORT_NAME`] so a DAW (REAPER) can recall scenes, snippets and cues and
//! move faders/mutes/pans from its timeline. Facts and sources: docs/research/midi.md; user
//! recipe: docs/user/daw-sync.md.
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
//! Gating by `/-prefs/remote/ioenable` (X32-Edit Setup > Remote, "MIDI Control Interface";
//! bit layout reverse-engineered from X32-Edit 4.4.1, see [`IoEnable`]): nothing is received
//! unless the "MIDI In/Out" or "Card MIDI" port is enabled (the virtual port stands in for
//! both); each message class needs its "MIDI Receive" check mark (program change, fader pos CC,
//! ch mute CC, ch pan CC). The power-on value is all off, like the console. While
//! `/-prefs/remote/enable` is ON (the DAW-remote mode the document's table excludes: "REMOTE
//! OFF"), the control changes are ignored; program changes still recall.
//!
//! Recalls go through the X015 show library ([`ShowLibrary::recall_scene`] etc.), so they honour
//! scene safes and strip safes and are pushed to every `/xremote` client like a recall from
//! X32-Edit. Bytes from CoreMIDI's thread are handed to a worker thread that parses and applies
//! them (file reads and locks stay off CoreMIDI's thread). On other platforms [`start`] reports
//! that MIDI is unavailable; the parser and mapping are portable.

// the portable parts are only reached through the CoreMIDI port (and the tests) elsewhere
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;

use x32_model::show::{strip_path, STRIPS};
use x32_model::{ParamId, ParamStore, CUES, ORIGIN_LOCAL, SCENES, SNIPPETS};

use crate::library::ShowLibrary;
use crate::persist::LogFn;

/// Name of the CoreMIDI virtual destination (shows up as a MIDI output in a DAW).
pub const PORT_NAME: &str = "X32 Simulator MIDI";

// ---- wire messages ---------------------------------------------------------------------------

/// A received channel message the X32 acts on (channel 0-based).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Msg {
    ProgramChange { ch: u8, program: u8 },
    ControlChange { ch: u8, cc: u8, value: u8 },
}

/// MIDI 1.0 byte-stream parser: running status, real-time bytes (F8-FF) anywhere, SysEx and
/// system common messages skipped, other channel messages (notes, pitch bend, ...) consumed
/// and dropped. State carries across [`Parser::feed`] calls (a message may span packets).
#[derive(Clone, Debug, Default)]
pub struct Parser {
    /// Current status (running status for channel messages), 0 = none.
    status: u8,
    /// Data bytes of the message in progress.
    data: [u8; 2],
    have: usize,
    /// Inside a SysEx (until F7 or the next status byte).
    sysex: bool,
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

    /// Parse `bytes`, calling `out` for every complete program/control change.
    pub fn feed(&mut self, bytes: &[u8], mut out: impl FnMut(Msg)) {
        for &b in bytes {
            if b >= 0xf8 {
                continue; // real-time: does not affect running status
            }
            if b & 0x80 != 0 {
                self.have = 0;
                self.sysex = b == 0xf0;
                // system common cancels running status; F7 ends a SysEx
                self.status = if b < 0xf0 || data_len(b) > 0 { b } else { 0 };
                continue;
            }
            if self.sysex || self.status == 0 {
                continue;
            }
            self.data[self.have] = b;
            self.have += 1;
            if self.have < data_len(self.status) {
                continue;
            }
            self.have = 0;
            let ch = self.status & 0x0f;
            match self.status & 0xf0 {
                0xc0 => out(Msg::ProgramChange {
                    ch,
                    program: self.data[0],
                }),
                0xb0 => out(Msg::ControlChange {
                    ch,
                    cc: self.data[0],
                    value: self.data[1],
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

#[allow(dead_code)] // every bit is named, only the receive side is used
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

    fn has(self, bit: u32) -> bool {
        self.0 & bit != 0
    }

    /// The virtual port receives when either MIDI port is enabled.
    pub fn port(self) -> bool {
        self.has(Self::PORT_MIDI | Self::PORT_CARD)
    }
}

/// The preferences a received message is checked against.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Prefs {
    pub ioenable: IoEnable,
    /// `/-prefs/remote/enable` ON: DAW-remote mode (control changes not taken as assignments).
    pub remote: bool,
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

/// Map one message to its action under `prefs` (`None`: ignored or disabled).
pub fn map(m: Msg, prefs: Prefs) -> Option<Action> {
    let io = prefs.ioenable;
    if !io.port() {
        return None;
    }
    match m {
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
    }
}

// ---- applying --------------------------------------------------------------------------------

/// Parses received bytes and applies them to the console (store + show library).
pub struct Remote {
    store: Arc<ParamStore>,
    library: Arc<ShowLibrary>,
    parser: Parser,
    ioenable: Option<ParamId>,
    remote_enable: Option<ParamId>,
    log: LogFn,
}

impl Remote {
    pub fn new(store: Arc<ParamStore>, library: Arc<ShowLibrary>, log: LogFn) -> Remote {
        let sc = store.schema();
        let ioenable = sc.lookup_param("/-prefs/remote/ioenable");
        let remote_enable = sc.lookup_param("/-prefs/remote/enable");
        Remote {
            store,
            library,
            parser: Parser::new(),
            ioenable,
            remote_enable,
            log,
        }
    }

    /// The current preferences.
    pub fn prefs(&self) -> Prefs {
        let raw = |p: Option<ParamId>| p.map_or(0, |p| self.store.get_raw(p));
        Prefs {
            ioenable: IoEnable(raw(self.ioenable) as u32),
            remote: raw(self.remote_enable) != 0,
        }
    }

    /// Parse and apply `bytes`; returns the actions that were applied.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Action> {
        let mut msgs = Vec::new();
        self.parser.feed(bytes, |m| msgs.push(m));
        let mut done = Vec::new();
        for m in msgs {
            let Some(a) = map(m, self.prefs()) else {
                continue;
            };
            match self.apply(a) {
                Ok(()) => done.push(a),
                Err(e) => (self.log)(&format!("midi {m:?}: {e}")),
            }
        }
        done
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
    fn strip_param(s: usize, field: &str) -> Option<String> {
        let base = strip_path(s)?;
        if base.starts_with("/dca/") {
            return (field != "pan").then(|| format!("{base}/{field}"));
        }
        if field == "pan" && (base.starts_with("/mtx/") || base == "/main/m") {
            return None;
        }
        Some(format!("{base}/mix/{field}"))
    }

    /// Apply one action.
    pub fn apply(&self, a: Action) -> Result<(), String> {
        match a {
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
        }
    }
}

// ---- the port --------------------------------------------------------------------------------

/// A running MIDI input: the CoreMIDI destination plus the worker applying its messages.
/// Dropping it disposes the port and joins the worker.
pub struct MidiHandle {
    #[cfg(target_os = "macos")]
    port: Option<coremidi::Destination>,
    tx: Option<Sender<Vec<u8>>>,
    worker: Option<JoinHandle<()>>,
}

impl MidiHandle {
    /// Start the worker applying bytes sent to the returned handle's channel.
    fn spawn(remote: Remote) -> std::io::Result<(Sender<Vec<u8>>, JoinHandle<()>)> {
        let (tx, rx): (Sender<Vec<u8>>, Receiver<Vec<u8>>) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("x32-midi".into())
            .spawn(move || {
                let mut remote = remote;
                while let Ok(bytes) = rx.recv() {
                    remote.feed(&bytes);
                }
            })?;
        Ok((tx, worker))
    }

    /// Feed bytes as if received on the port.
    #[cfg(test)]
    pub fn inject(&self, bytes: &[u8]) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(bytes.to_vec());
        }
    }
}

impl Drop for MidiHandle {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        drop(self.port.take()); // no more callbacks after this
        drop(self.tx.take());
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

/// Create the virtual destination [`PORT_NAME`] and its worker (macOS). Elsewhere: an error
/// saying MIDI input is unavailable.
pub fn start(
    store: Arc<ParamStore>,
    library: Arc<ShowLibrary>,
    log: LogFn,
) -> Result<MidiHandle, String> {
    #[cfg(target_os = "macos")]
    {
        let (tx, worker) =
            MidiHandle::spawn(Remote::new(store, library, log)).map_err(|e| e.to_string())?;
        let mut h = MidiHandle {
            port: None,
            tx: Some(tx.clone()),
            worker: Some(worker),
        };
        h.port = Some(coremidi::Destination::create(PORT_NAME, tx)?);
        Ok(h)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (store, library, log);
        Err("MIDI input needs CoreMIDI (macOS); use OSC /-action/goscene instead".into())
    }
}

/// The daemon's MIDI input, created on a background thread so CoreMIDI's client set-up never
/// delays the OSC server or the audio start. Dropping it disposes the port (if created).
pub struct DaemonMidi(Option<JoinHandle<Option<MidiHandle>>>);

impl Drop for DaemonMidi {
    fn drop(&mut self) {
        match self.0.take() {
            // a CoreMIDI set-up still hanging at exit is left behind rather than blocking it
            Some(t) if t.is_finished() => drop(t.join()),
            _ => {}
        }
    }
}

/// [`start`] for the daemon, logging the outcome.
pub fn start_daemon(console: &crate::osc::ConsoleState) -> DaemonMidi {
    let (store, library) = (console.store.clone(), console.library.clone());
    let t = std::thread::Builder::new()
        .name("x32-midi-setup".into())
        .spawn(move || {
            let log: LogFn = Arc::new(|m: &str| eprintln!("{m}"));
            match start(store, library, log) {
                Ok(h) => {
                    println!(
                        "midi: input \"{PORT_NAME}\" (X32 MIDI assignments; enable in X32-Edit \
                         Setup > Remote: MIDI In/Out + MIDI Receive)"
                    );
                    Some(h)
                }
                Err(e) => {
                    eprintln!("midi off: {e}");
                    None
                }
            }
        });
    DaemonMidi(t.ok())
}

/// Worker only, no port (tests: drive it with [`MidiHandle::inject`]).
#[cfg(test)]
fn start_without_port(store: Arc<ParamStore>, library: Arc<ShowLibrary>, log: LogFn) -> MidiHandle {
    let (tx, worker) = MidiHandle::spawn(Remote::new(store, library, log)).unwrap();
    MidiHandle {
        #[cfg(target_os = "macos")]
        port: None,
        tx: Some(tx),
        worker: Some(worker),
    }
}

#[cfg(target_os = "macos")]
mod coremidi {
    //! Minimal CoreMIDI FFI: a client with one virtual destination whose read proc forwards
    //! the packet bytes to a channel.

    use std::ffi::{c_char, c_void, CString};
    use std::sync::mpsc::Sender;

    type OSStatus = i32;
    type MIDIObjectRef = u32;
    type CFStringRef = *const c_void;
    type ReadProc = extern "C" fn(*const c_void, *mut c_void, *mut c_void);
    const UTF8: u32 = 0x0800_0100;

    #[link(name = "CoreMIDI", kind = "framework")]
    extern "C" {
        fn MIDIClientCreate(
            name: CFStringRef,
            notify: *const c_void,
            refcon: *mut c_void,
            out: *mut MIDIObjectRef,
        ) -> OSStatus;
        fn MIDIDestinationCreate(
            client: MIDIObjectRef,
            name: CFStringRef,
            read: ReadProc,
            refcon: *mut c_void,
            out: *mut MIDIObjectRef,
        ) -> OSStatus;
        fn MIDIEndpointDispose(e: MIDIObjectRef) -> OSStatus;
        fn MIDIClientDispose(c: MIDIObjectRef) -> OSStatus;
    }

    #[cfg(test)]
    #[link(name = "CoreMIDI", kind = "framework")]
    extern "C" {
        fn MIDIOutputPortCreate(
            client: MIDIObjectRef,
            name: CFStringRef,
            out: *mut MIDIObjectRef,
        ) -> OSStatus;
        fn MIDIPacketListInit(list: *mut c_void) -> *mut c_void;
        fn MIDIPacketListAdd(
            list: *mut c_void,
            list_size: usize,
            cur: *mut c_void,
            time: u64,
            n: usize,
            data: *const u8,
        ) -> *mut c_void;
        fn MIDISend(port: MIDIObjectRef, dest: MIDIObjectRef, list: *const c_void) -> OSStatus;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            s: *const c_char,
            enc: u32,
        ) -> CFStringRef;
        fn CFRelease(cf: *const c_void);
    }

    fn cfstr(s: &str) -> CFStringRef {
        let c = CString::new(s).unwrap_or_default();
        // SAFETY: valid NUL-terminated UTF-8; the caller releases the result.
        unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), UTF8) }
    }

    fn check(what: &str, st: OSStatus) -> Result<(), String> {
        if st == 0 {
            Ok(())
        } else {
            Err(format!("CoreMIDI {what} failed: OSStatus {st}"))
        }
    }

    /// Walk a `MIDIPacketList` (`#pragma pack(4)`: `u32 numPackets`, then packets of
    /// `u64 timeStamp, u16 length, u8 data[length]`; `MIDIPacketNext` aligns to 4 on arm64).
    ///
    /// # Safety
    /// `list` must point at a valid packet list.
    pub(super) unsafe fn packet_bytes(list: *const u8, out: &mut Vec<u8>) {
        let n = (list as *const u32).read_unaligned();
        let mut p = list.add(4);
        for _ in 0..n {
            let len = (p.add(8) as *const u16).read_unaligned() as usize;
            let data = p.add(10);
            out.extend_from_slice(std::slice::from_raw_parts(data, len));
            let next = data.add(len);
            p = if cfg!(target_arch = "aarch64") {
                next.add(next.align_offset(4))
            } else {
                next
            };
        }
    }

    extern "C" fn read_proc(list: *const c_void, refcon: *mut c_void, _src: *mut c_void) {
        if list.is_null() || refcon.is_null() {
            return;
        }
        // SAFETY: refcon is the boxed Sender owned by the Destination, which disposes the
        // endpoint before freeing it; CoreMIDI passes a valid packet list.
        let tx = unsafe { &*(refcon as *const Sender<Vec<u8>>) };
        let mut bytes = Vec::new();
        unsafe { packet_bytes(list as *const u8, &mut bytes) };
        if !bytes.is_empty() {
            let _ = tx.send(bytes);
        }
    }

    /// A client plus its virtual destination.
    pub struct Destination {
        client: MIDIObjectRef,
        endpoint: MIDIObjectRef,
        tx: *mut Sender<Vec<u8>>,
    }

    // SAFETY: the refs are plain ids usable from any thread; `tx` is only freed in Drop.
    unsafe impl Send for Destination {}

    impl Destination {
        pub fn create(name: &str, tx: Sender<Vec<u8>>) -> Result<Destination, String> {
            let tx = Box::into_raw(Box::new(tx));
            let mut d = Destination {
                client: 0,
                endpoint: 0,
                tx,
            };
            let n = cfstr(name);
            // SAFETY: valid out pointers; the CFString is released after use.
            let r = unsafe {
                check(
                    "MIDIClientCreate",
                    MIDIClientCreate(n, std::ptr::null(), std::ptr::null_mut(), &mut d.client),
                )
                .and_then(|_| {
                    check(
                        "MIDIDestinationCreate",
                        MIDIDestinationCreate(d.client, n, read_proc, tx.cast(), &mut d.endpoint),
                    )
                })
            };
            unsafe { CFRelease(n) };
            r.map(|_| d)
        }

        #[cfg(test)]
        pub fn endpoint(&self) -> MIDIObjectRef {
            self.endpoint
        }
    }

    impl Drop for Destination {
        fn drop(&mut self) {
            // SAFETY: refs created in `create`; after disposal no read proc runs.
            unsafe {
                if self.endpoint != 0 {
                    MIDIEndpointDispose(self.endpoint);
                }
                if self.client != 0 {
                    MIDIClientDispose(self.client);
                }
                drop(Box::from_raw(self.tx));
            }
        }
    }

    /// Send `bytes` to `dest` from a fresh client/output port (loopback test).
    #[cfg(test)]
    pub fn send(dest: MIDIObjectRef, bytes: &[u8]) -> Result<(), String> {
        let n = cfstr("x32-sim midi test");
        let (mut client, mut port) = (0, 0);
        let mut buf = vec![0u64; 128]; // 1 KiB, 8-aligned
        let r = unsafe {
            check(
                "MIDIClientCreate",
                MIDIClientCreate(n, std::ptr::null(), std::ptr::null_mut(), &mut client),
            )
            .and_then(|_| {
                check(
                    "MIDIOutputPortCreate",
                    MIDIOutputPortCreate(client, n, &mut port),
                )
            })
            .and_then(|_| {
                let list = buf.as_mut_ptr().cast::<c_void>();
                let cur = MIDIPacketListInit(list);
                let cur = MIDIPacketListAdd(list, 1024, cur, 0, bytes.len(), bytes.as_ptr());
                if cur.is_null() {
                    return Err("MIDIPacketListAdd: no room".into());
                }
                check("MIDISend", MIDISend(port, dest, list))
            })
        };
        // give CoreMIDI time to deliver before the client goes away
        std::thread::sleep(std::time::Duration::from_millis(200));
        unsafe {
            if client != 0 {
                MIDIClientDispose(client);
            }
            CFRelease(n);
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, UdpSocket};
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use x32_proto::{Arg, Message};

    use super::*;
    use crate::osc::{self, ConsoleState, OscOptions};
    use crate::persist::tests::tmp;

    const ALL: Prefs = Prefs {
        ioenable: IoEnable(IoEnable::DAW_SYNC),
        remote: false,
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
        // PC ch1 5, CC ch2 7=100, running-status CC 8=0, clock inside a message, note dropped
        let m = p.parse(&[0xc0, 5, 0xb1, 7, 0xf8, 100, 8, 0, 0x90, 60, 100, 0xc2, 0x7f]);
        assert_eq!(m, vec![pc(0, 5), cc(1, 7, 100), cc(1, 8, 0), pc(2, 127)]);
        // running-status program changes
        assert_eq!(
            p.parse(&[0xc0, 1, 2, 3]),
            vec![pc(0, 1), pc(0, 2), pc(0, 3)]
        );
        // a message split across feeds
        assert_eq!(p.parse(&[0xb0, 10]), vec![]);
        assert_eq!(p.parse(&[64]), vec![cc(0, 10, 64)]);
        // SysEx is skipped and cancels running status; data without status is dropped
        assert_eq!(
            p.parse(&[0xf0, 0x00, 0x20, 0x32, 0xf7, 5, 0xc3, 9]),
            vec![pc(3, 9)]
        );
        // system common (song position) cancels running status
        assert_eq!(p.parse(&[0xb0, 1, 2, 0xf2, 0, 0, 3, 4]), vec![cc(0, 1, 2)]);
        // pitch bend / aftertouch consumed with the right data length
        assert_eq!(p.parse(&[0xe0, 0, 64, 0xd0, 5, 0xc0, 4]), vec![pc(0, 4)]);
    }

    #[test]
    fn program_changes_map_to_scene_snippet_cue() {
        assert_eq!(map(pc(0, 0), ALL), Some(Action::Scene(0)));
        assert_eq!(map(pc(0, 99), ALL), Some(Action::Scene(99)));
        assert_eq!(map(pc(0, 100), ALL), None);
        assert_eq!(map(pc(1, 7), ALL), Some(Action::Snippet(7)));
        assert_eq!(map(pc(1, 100), ALL), None);
        assert_eq!(map(pc(2, 0), ALL), Some(Action::Cue(0)));
        assert_eq!(map(pc(2, 127), ALL), Some(Action::Cue(127)));
        assert_eq!(map(pc(3, 0), ALL), Some(Action::Cue(128)));
        assert_eq!(map(pc(5, 115), ALL), Some(Action::Cue(499)));
        assert_eq!(map(pc(5, 116), ALL), None, "beyond the 500 cue positions");
        assert_eq!(map(pc(6, 0), ALL), None);
        assert_eq!(map(pc(15, 0), ALL), None);
    }

    #[test]
    fn control_changes_map_to_strips_and_mute_groups() {
        assert_eq!(map(cc(0, 0, 95), ALL), Some(Action::Fader(0, 0.75)));
        assert_eq!(map(cc(0, 79, 127), ALL), Some(Action::Fader(79, 1.0)));
        assert_eq!(map(cc(0, 80, 0), ALL), None);
        assert_eq!(map(cc(1, 5, 127), ALL), Some(Action::Mute(5, true)));
        assert_eq!(map(cc(1, 5, 0), ALL), Some(Action::Mute(5, false)));
        assert_eq!(map(cc(1, 80, 127), ALL), Some(Action::MuteGroup(1, true)));
        assert_eq!(map(cc(1, 85, 0), ALL), Some(Action::MuteGroup(6, false)));
        assert_eq!(map(cc(1, 86, 127), ALL), None);
        assert_eq!(map(cc(2, 3, 64), ALL), Some(Action::Pan(3, 0.5)));
        assert_eq!(map(cc(3, 3, 64), ALL), None);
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
            remote: false,
        };
        // power-on: everything off
        assert_eq!(map(pc(0, 1), Prefs::default()), None);
        // receive enabled but no port
        assert_eq!(map(pc(0, 1), with(IoEnable::PC_RX)), None);
        // Card MIDI counts as a port too
        assert_eq!(
            map(pc(0, 1), with(IoEnable::PORT_CARD | IoEnable::PC_RX)),
            Some(Action::Scene(1))
        );
        // transmit bits do not enable receiving
        let port = IoEnable::PORT_MIDI;
        assert_eq!(map(pc(0, 1), with(port | IoEnable::PC_TX)), None);
        assert_eq!(map(cc(0, 1, 1), with(port | IoEnable::PC_RX)), None);
        assert!(map(cc(0, 1, 1), with(port | IoEnable::FADER_RX)).is_some());
        assert_eq!(map(cc(1, 1, 1), with(port | IoEnable::FADER_RX)), None);
        assert!(map(cc(1, 1, 1), with(port | IoEnable::MUTE_RX)).is_some());
        assert!(map(cc(1, 80, 1), with(port | IoEnable::MUTE_RX)).is_some());
        assert!(map(cc(2, 1, 1), with(port | IoEnable::PAN_RX)).is_some());
        assert_eq!(map(cc(2, 1, 1), with(port | IoEnable::MUTE_RX)), None);
        // remote (DAW control surface) mode: CCs off, program changes still recall
        let remote = Prefs {
            remote: true,
            ..ALL
        };
        assert_eq!(map(cc(0, 1, 1), remote), None);
        assert_eq!(map(pc(0, 1), remote), Some(Action::Scene(1)));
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
        let h = start_without_port(
            r.c().store.clone(),
            r.c().library.clone(),
            Arc::new(|_: &str| {}),
        );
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

    /// Real CoreMIDI loopback: create the destination, send it a program change from another
    /// client. Needs a MIDI server (a logged-in macOS session), so not part of `make check`.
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
        let dest = h.port.as_ref().unwrap().endpoint();
        coremidi::send(dest, &[0xc0, 3]).unwrap();
        assert!(r.until(3000, |r| (r.float("/ch/01/mix/fader") - 0.75).abs() < 1e-3));
        drop(h);
    }
}
