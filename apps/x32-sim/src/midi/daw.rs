//! DAW remote (X057): the X32's group fader section as a DAW control surface, at MIDI message
//! level. Facts and sources: docs/research/midi.md section 3.
//!
//! While `/-prefs/remote/enable` is ON, the console's 8 group faders with their SELECT, SOLO and
//! MUTE buttons, the "Sends on Fader" button and the four layer buttons (Group DCA 1-8, BUS 1-8,
//! BUS 9-16, MTX 1-6) stop controlling the mixer and talk to a DAW in one of three protocols
//! (`/-prefs/remote/protocol`) [MIDI p.3-4]:
//!
//! * **CC** (raw): the document's table, all on MIDI channel 1: SELECT 1-8 note 64-71 (push),
//!   SOLO 1-8 CC 32-39 and MUTE 1-8 CC 40-47 (toggle latching, 127/0), Sends on Fader CC 48
//!   (toggle), layer buttons note 72-75 (push), group faders CC 0-7 (0-127). The same messages
//!   received set the button LEDs / fader positions.
//! * **MC** (Mackie Control Universal) and **HUI**: SELECT/SOLO select or solo DAW tracks in banks
//!   of 8; the layer buttons choose what MUTE 1-8 do (DCA: bank/channel moves, BUS 1-8: record
//!   ready, BUS 9-16: track mute, MTX: transport); Sends on Fader enables touch-writing fader
//!   automation (the simulator sends the protocol's fader touch messages only while it is on).
//!   Wire format from the published Mackie Control (Logic Control) and HUI protocol tables.
//!
//! The simulator has no physical surface: the controls are operated with the control-socket
//! command `midi-remote` ([`parse_command`]); the DAW's feedback (motor faders, LEDs, scribble
//! strips) is kept here and reported in `status.json` `midi.surface`.

use serde::Serialize;

use super::Msg;

/// Group section width.
pub const STRIPS: usize = 8;

/// `/-prefs/remote/protocol`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    Mc,
    Hui,
    Cc,
}

impl Protocol {
    /// From the raw enum step (`MC HUI CC`).
    pub fn from_raw(r: i32) -> Protocol {
        match r {
            1 => Protocol::Hui,
            2 => Protocol::Cc,
            _ => Protocol::Mc,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Protocol::Mc => "MC",
            Protocol::Hui => "HUI",
            Protocol::Cc => "CC",
        }
    }
}

/// The layer button lit in the group section (decides what MUTE 1-8 do in MC/HUI).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    Dca,
    Bus1to8,
    Bus9to16,
    Mtx,
}

impl Layer {
    const ALL: [Layer; 4] = [Layer::Dca, Layer::Bus1to8, Layer::Bus9to16, Layer::Mtx];

    pub fn name(self) -> &'static str {
        match self {
            Layer::Dca => "DCA",
            Layer::Bus1to8 => "BUS 1-8",
            Layer::Bus9to16 => "BUS 9-16",
            Layer::Mtx => "MTX",
        }
    }

    fn index(self) -> u8 {
        Layer::ALL.iter().position(|&l| l == self).unwrap_or(0) as u8
    }
}

/// An operation on the group section (strip indices 0-based).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    /// Move fader `n` to `0..=1`.
    Fader(usize, f32),
    Select(usize),
    Solo(usize),
    Mute(usize),
    SendsOnFader,
    Layer(Layer),
}

/// Parse a `midi-remote` command: `fader N V` (N 1-8, V 0-1), `select N`, `solo N`, `mute N`,
/// `sof`, `layer dca|bus1-8|bus9-16|mtx`.
pub fn parse_command(s: &str) -> Result<Input, String> {
    let t: Vec<&str> = s.split_whitespace().collect();
    let strip = |i: usize| -> Result<usize, String> {
        t.get(i)
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|n| (1..=STRIPS).contains(n))
            .map(|n| n - 1)
            .ok_or_else(|| format!("{} needs a strip 1-8", t[0]))
    };
    let one = |i: Input| {
        if t.len() == 2 {
            Ok(i)
        } else {
            Err(format!("{} takes one strip 1-8", t[0]))
        }
    };
    match t.first().copied() {
        Some("fader") => {
            let n = strip(1)?;
            let v: f32 = t
                .get(2)
                .and_then(|v| v.parse().ok())
                .filter(|v: &f32| (0.0..=1.0).contains(v))
                .ok_or("fader needs a position 0-1")?;
            if t.len() != 3 {
                return Err("fader takes a strip and a position".into());
            }
            Ok(Input::Fader(n, v))
        }
        Some("select") => one(Input::Select(strip(1)?)),
        Some("solo") => one(Input::Solo(strip(1)?)),
        Some("mute") => one(Input::Mute(strip(1)?)),
        Some("sof") if t.len() == 1 => Ok(Input::SendsOnFader),
        Some("layer") if t.len() == 2 => match t[1].to_ascii_lowercase().as_str() {
            "dca" => Ok(Input::Layer(Layer::Dca)),
            "bus1-8" => Ok(Input::Layer(Layer::Bus1to8)),
            "bus9-16" => Ok(Input::Layer(Layer::Bus9to16)),
            "mtx" => Ok(Input::Layer(Layer::Mtx)),
            l => Err(format!("unknown layer {l:?} (dca, bus1-8, bus9-16, mtx)")),
        },
        _ => Err(
            "midi-remote: fader N V | select N | solo N | mute N | sof | layer \
                  dca|bus1-8|bus9-16|mtx"
                .into(),
        ),
    }
}

// ---- protocol tables -------------------------------------------------------------------------

/// Mackie Control note numbers (channel 1).
mod mc {
    pub const REC: u8 = 0x00;
    pub const SOLO: u8 = 0x08;
    pub const MUTE: u8 = 0x10;
    pub const SELECT: u8 = 0x18;
    /// Bank left, bank right, channel left, channel right.
    pub const BANK: [u8; 4] = [0x2e, 0x2f, 0x30, 0x31];
    /// Rewind, fast forward, stop, play, record, cycle.
    pub const TRANSPORT: [u8; 6] = [0x5b, 0x5c, 0x5d, 0x5e, 0x5f, 0x56];
    pub const TOUCH: u8 = 0x68;
    /// SysEx header (Mackie, Mackie Control main unit).
    pub const SYSEX: [u8; 5] = [0xf0, 0x00, 0x00, 0x66, 0x14];
    pub const SERIAL: [u8; 7] = *b"X32SIM1";
}

/// HUI zones and ports (zone select CC 0x0F + port CC 0x2F from the surface, CC 0x0C + 0x2C
/// from the host; port value | 0x40 = pressed / LED on).
mod hui {
    /// Channel strip zone n (0-7) ports.
    pub const SELECT: u8 = 1;
    pub const MUTE: u8 = 2;
    pub const SOLO: u8 = 3;
    pub const REC: u8 = 7;
    pub const TOUCH: u8 = 0;
    /// Bank zone: bank left, bank right, channel left, channel right.
    pub const BANK_ZONE: u8 = 0x0a;
    pub const BANK: [u8; 4] = [1, 3, 0, 2];
    /// Transport zone: rewind, fast forward, stop, play, record.
    pub const TRANSPORT_ZONE: u8 = 0x0e;
    pub const TRANSPORT: [u8; 5] = [1, 2, 3, 4, 5];
    pub const SYSEX: [u8; 6] = [0xf0, 0x00, 0x00, 0x66, 0x05, 0x00];
}

/// Raw CC mode numbers (channel 1) [MIDI p.3-4].
mod raw {
    pub const FADER: u8 = 0;
    pub const SOLO: u8 = 32;
    pub const MUTE: u8 = 40;
    pub const SOF: u8 = 48;
    pub const SELECT_NOTE: u8 = 64;
    pub const LAYER_NOTE: u8 = 72;
}

// ---- the surface -----------------------------------------------------------------------------

/// The group section in remote mode: what the DAW last told it, and the local latching state.
#[derive(Clone, Debug)]
pub struct Surface {
    pub faders: [f32; STRIPS],
    pub select: [bool; STRIPS],
    pub solo: [bool; STRIPS],
    /// DAW track record-ready LEDs (MC/HUI).
    pub rec: [bool; STRIPS],
    /// DAW track mute LEDs (MC/HUI) / MUTE button state (CC).
    pub mute: [bool; STRIPS],
    /// Transport LEDs: rewind, fast forward, stop, play, record, cycle.
    pub transport: [bool; 6],
    pub sends_on_fader: bool,
    pub layer: Layer,
    /// MC: the host completed the connection handshake; HUI: the host pings.
    pub connected: bool,
    /// MC: 2 x 56 character LCD.
    lcd: [u8; 112],
    /// HUI: 4-character scribble strips.
    hui_names: [[u8; 4]; STRIPS],
    hui_zone: u8,
    hui_hi: [u8; STRIPS],
    /// Changed since the last [`Surface::take_dirty`].
    dirty: bool,
}

impl Default for Surface {
    fn default() -> Self {
        Surface {
            faders: [0.0; STRIPS],
            select: [false; STRIPS],
            solo: [false; STRIPS],
            rec: [false; STRIPS],
            mute: [false; STRIPS],
            transport: [false; 6],
            sends_on_fader: false,
            layer: Layer::Bus9to16,
            connected: false,
            lcd: [b' '; 112],
            hui_names: [[b' '; 4]; STRIPS],
            hui_zone: 0,
            hui_hi: [0; STRIPS],
            dirty: true,
        }
    }
}

/// `status.json` `midi.surface` (X057).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SurfaceReport {
    /// `MC`, `HUI` or `CC`.
    pub protocol: String,
    /// MC handshake done / HUI pinged (CC: always false).
    pub connected: bool,
    /// Lit layer button (`DCA`, `BUS 1-8`, `BUS 9-16`, `MTX`).
    pub layer: String,
    pub sends_on_fader: bool,
    /// Group fader positions 0-1 (as last moved by the DAW or the user).
    pub faders: Vec<f32>,
    pub select: Vec<bool>,
    pub solo: Vec<bool>,
    /// MUTE button LEDs (their meaning follows `layer` in MC/HUI).
    pub mute_leds: Vec<bool>,
    /// Scribble strip text from the DAW (MC: LCD upper row, 7 characters; HUI: 4).
    pub names: Vec<String>,
}

fn bang_note(out: &mut Vec<u8>, note: u8) {
    out.extend_from_slice(&[0x90, note, 0x7f, 0x90, note, 0x00]);
}

fn hui_port(out: &mut Vec<u8>, zone: u8, port: u8, on: bool) {
    out.extend_from_slice(&[
        0xb0,
        0x0f,
        zone,
        0xb0,
        0x2f,
        port | if on { 0x40 } else { 0 },
    ]);
}

fn hui_press(out: &mut Vec<u8>, zone: u8, port: u8) {
    hui_port(out, zone, port, true);
    hui_port(out, zone, port, false);
}

fn cc127(on: bool) -> u8 {
    if on {
        127
    } else {
        0
    }
}

impl Surface {
    /// Whether the state changed since the last call.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::replace(&mut self.dirty, false)
    }

    /// Forget the connection and DAW feedback (protocol change / remote switched on).
    pub fn reset(&mut self) {
        *self = Surface {
            layer: self.layer,
            ..Surface::default()
        };
    }

    /// The MUTE button LEDs as the console shows them.
    pub fn mute_leds(&self, p: Protocol) -> [bool; STRIPS] {
        if p == Protocol::Cc {
            return self.mute;
        }
        match self.layer {
            Layer::Dca => [false; STRIPS],
            Layer::Bus1to8 => self.rec,
            Layer::Bus9to16 => self.mute,
            Layer::Mtx => std::array::from_fn(|i| self.transport.get(i).copied().unwrap_or(false)),
        }
    }

    /// Scribble strip texts.
    pub fn names(&self, p: Protocol) -> Vec<String> {
        let text = |b: &[u8]| String::from_utf8_lossy(b).trim().to_string();
        match p {
            Protocol::Mc => self.lcd[..56].chunks(7).map(text).collect(),
            Protocol::Hui => self.hui_names.iter().map(|n| text(n)).collect(),
            Protocol::Cc => vec![String::new(); STRIPS],
        }
    }

    pub fn report(&self, p: Protocol) -> SurfaceReport {
        SurfaceReport {
            protocol: p.name().into(),
            connected: self.connected,
            layer: self.layer.name().into(),
            sends_on_fader: self.sends_on_fader,
            faders: self.faders.to_vec(),
            select: self.select.to_vec(),
            solo: self.solo.to_vec(),
            mute_leds: self.mute_leds(p).to_vec(),
            names: self.names(p),
        }
    }

    /// Operate a control: append the messages the console transmits; returns how many.
    pub fn input(&mut self, p: Protocol, i: Input, out: &mut Vec<u8>) -> Result<usize, String> {
        self.dirty = true;
        let start = out.len();
        let mut n = 0;
        match (p, i) {
            (_, Input::Fader(s, v)) if s < STRIPS => {
                self.faders[s] = v.clamp(0.0, 1.0);
                let v14 = (self.faders[s] * 16383.0).round() as u16;
                let (s8, touch) = (s as u8, self.sends_on_fader);
                match p {
                    Protocol::Mc => {
                        if touch {
                            out.extend_from_slice(&[0x90, mc::TOUCH + s8, 0x7f]);
                        }
                        out.extend_from_slice(&[0xe0 | s8, (v14 & 0x7f) as u8, (v14 >> 7) as u8]);
                        if touch {
                            out.extend_from_slice(&[0x90, mc::TOUCH + s8, 0x00]);
                        }
                        n = 1 + 2 * touch as usize;
                    }
                    Protocol::Hui => {
                        if touch {
                            hui_port(out, s8, hui::TOUCH, true);
                        }
                        out.extend_from_slice(&[0xb0, s8, (v14 >> 7) as u8]);
                        out.extend_from_slice(&[0xb0, 0x20 + s8, (v14 & 0x7f) as u8]);
                        if touch {
                            hui_port(out, s8, hui::TOUCH, false);
                        }
                        n = 2 + 4 * touch as usize;
                    }
                    Protocol::Cc => {
                        let v7 = (self.faders[s] * 127.0).round() as u8;
                        out.extend_from_slice(&[0xb0, raw::FADER + s8, v7]);
                        n = 1;
                    }
                }
            }
            (Protocol::Mc, Input::Select(s)) if s < STRIPS => bang_note(out, mc::SELECT + s as u8),
            (Protocol::Mc, Input::Solo(s)) if s < STRIPS => bang_note(out, mc::SOLO + s as u8),
            (Protocol::Hui, Input::Select(s)) if s < STRIPS => hui_press(out, s as u8, hui::SELECT),
            (Protocol::Hui, Input::Solo(s)) if s < STRIPS => hui_press(out, s as u8, hui::SOLO),
            (Protocol::Cc, Input::Select(s)) if s < STRIPS => {
                bang_note(out, raw::SELECT_NOTE + s as u8)
            }
            (Protocol::Cc, Input::Solo(s)) if s < STRIPS => {
                self.solo[s] = !self.solo[s];
                out.extend_from_slice(&[0xb0, raw::SOLO + s as u8, cc127(self.solo[s])]);
            }
            (Protocol::Cc, Input::Mute(s)) if s < STRIPS => {
                self.mute[s] = !self.mute[s];
                out.extend_from_slice(&[0xb0, raw::MUTE + s as u8, cc127(self.mute[s])]);
            }
            (_, Input::Mute(s)) if s < STRIPS => self.mute_button(p, s, out)?,
            (_, Input::SendsOnFader) => {
                self.sends_on_fader = !self.sends_on_fader;
                if p == Protocol::Cc {
                    out.extend_from_slice(&[0xb0, raw::SOF, cc127(self.sends_on_fader)]);
                }
            }
            (_, Input::Layer(l)) => {
                self.layer = l;
                if p == Protocol::Cc {
                    bang_note(out, raw::LAYER_NOTE + l.index());
                }
            }
            _ => return Err("no such strip".into()),
        }
        if n == 0 {
            n = count_messages(&out[start..]);
        }
        Ok(n)
    }

    /// MUTE n in MC/HUI: its function follows the layer.
    fn mute_button(&mut self, p: Protocol, s: usize, out: &mut Vec<u8>) -> Result<(), String> {
        let none = || {
            Err(format!(
                "MUTE {} has no function in layer {}",
                s + 1,
                self.layer.name()
            ))
        };
        match (p, self.layer) {
            (Protocol::Mc, Layer::Bus9to16) => bang_note(out, mc::MUTE + s as u8),
            (Protocol::Mc, Layer::Bus1to8) => bang_note(out, mc::REC + s as u8),
            (Protocol::Mc, Layer::Dca) => match mc::BANK.get(s) {
                Some(&n) => bang_note(out, n),
                None => return none(),
            },
            (Protocol::Mc, Layer::Mtx) => match mc::TRANSPORT.get(s) {
                Some(&n) => bang_note(out, n),
                None => return none(),
            },
            (Protocol::Hui, Layer::Bus9to16) => hui_press(out, s as u8, hui::MUTE),
            (Protocol::Hui, Layer::Bus1to8) => hui_press(out, s as u8, hui::REC),
            (Protocol::Hui, Layer::Dca) => match hui::BANK.get(s) {
                Some(&port) => hui_press(out, hui::BANK_ZONE, port),
                None => return none(),
            },
            (Protocol::Hui, Layer::Mtx) => match hui::TRANSPORT.get(s) {
                Some(&port) => hui_press(out, hui::TRANSPORT_ZONE, port),
                None => return none(),
            },
            (Protocol::Cc, _) => unreachable!("CC mutes are handled in input"),
        }
        Ok(())
    }

    /// A message from the DAW: update faders/LEDs/scribble strips; append any reply the
    /// protocol requires (HUI ping, MC handshake). Returns the number of reply messages.
    pub fn receive(&mut self, p: Protocol, m: &Msg, out: &mut Vec<u8>) -> usize {
        let before = (
            self.faders,
            self.select,
            self.solo,
            self.rec,
            self.mute,
            self.transport,
            self.sends_on_fader,
            self.connected,
            self.lcd,
            self.hui_names,
        );
        let start = out.len();
        match p {
            Protocol::Mc => self.receive_mc(m, out),
            Protocol::Hui => self.receive_hui(m, out),
            Protocol::Cc => self.receive_cc(m),
        }
        let after = (
            self.faders,
            self.select,
            self.solo,
            self.rec,
            self.mute,
            self.transport,
            self.sends_on_fader,
            self.connected,
            self.lcd,
            self.hui_names,
        );
        if before != after {
            self.dirty = true;
        }
        count_messages(&out[start..])
    }

    fn receive_mc(&mut self, m: &Msg, out: &mut Vec<u8>) {
        match *m {
            Msg::PitchBend { ch, value } if (ch as usize) < STRIPS => {
                self.faders[ch as usize] = value as f32 / 16383.0;
            }
            Msg::NoteOn { ch: 0, note, vel } => {
                let on = vel > 0;
                let n = note as usize;
                let set = |a: &mut [bool; STRIPS], base: u8| a[n - base as usize] = on;
                match note {
                    0x00..=0x07 => set(&mut self.rec, mc::REC),
                    0x08..=0x0f => set(&mut self.solo, mc::SOLO),
                    0x10..=0x17 => set(&mut self.mute, mc::MUTE),
                    0x18..=0x1f => set(&mut self.select, mc::SELECT),
                    _ => {
                        if let Some(i) = mc::TRANSPORT.iter().position(|&t| t == note) {
                            self.transport[i] = on;
                        }
                    }
                }
            }
            Msg::SysEx(ref b) if b.len() >= 7 && b[..5] == mc::SYSEX => {
                let body = &b[5..b.len() - 1];
                match body[0] {
                    // device query -> host connection query (serial + challenge)
                    0x00 => {
                        out.extend_from_slice(&mc::SYSEX);
                        out.push(0x01);
                        out.extend_from_slice(&mc::SERIAL);
                        out.extend_from_slice(&[0x01, 0x02, 0x03, 0x04, 0xf7]);
                    }
                    // host connection reply -> confirmation (the response is not checked)
                    0x02 => {
                        out.extend_from_slice(&mc::SYSEX);
                        out.push(0x03);
                        out.extend_from_slice(&mc::SERIAL);
                        out.push(0xf7);
                        self.connected = true;
                    }
                    // LCD: offset, characters
                    0x12 if body.len() >= 2 => {
                        let off = body[1] as usize;
                        for (k, &c) in body[2..].iter().enumerate() {
                            if let Some(slot) = self.lcd.get_mut(off + k) {
                                *slot = if (0x20..0x7f).contains(&c) { c } else { b' ' };
                            }
                        }
                        self.connected = true;
                    }
                    // firmware version request
                    0x13 => {
                        out.extend_from_slice(&mc::SYSEX);
                        out.push(0x14);
                        out.extend_from_slice(b"1.0.0");
                        out.push(0xf7);
                    }
                    // go offline
                    0x0f => self.connected = false,
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn receive_hui(&mut self, m: &Msg, out: &mut Vec<u8>) {
        match *m {
            // ping: answer note-on 0 velocity 127
            Msg::NoteOn {
                ch: 0,
                note: 0,
                vel: 0,
            } => {
                out.extend_from_slice(&[0x90, 0x00, 0x7f]);
                self.connected = true;
            }
            Msg::ControlChange { ch: 0, cc, value } => match cc {
                0x00..=0x07 => self.hui_hi[cc as usize] = value,
                0x20..=0x27 => {
                    let s = (cc - 0x20) as usize;
                    let v = (self.hui_hi[s] as u16) << 7 | value as u16;
                    self.faders[s] = v as f32 / 16383.0;
                }
                0x0c => self.hui_zone = value,
                0x2c => {
                    let (port, on) = (value & 0x0f, value & 0x40 != 0);
                    let z = self.hui_zone;
                    if (z as usize) < STRIPS {
                        let s = z as usize;
                        match port {
                            hui::SELECT => self.select[s] = on,
                            hui::MUTE => self.mute[s] = on,
                            hui::SOLO => self.solo[s] = on,
                            hui::REC => self.rec[s] = on,
                            _ => {}
                        }
                    } else if z == hui::TRANSPORT_ZONE {
                        if let Some(i) = hui::TRANSPORT.iter().position(|&t| t == port) {
                            self.transport[i] = on;
                        }
                    }
                }
                _ => {}
            },
            // scribble strip: F0 00 00 66 05 00 10 <strip> c c c c F7
            Msg::SysEx(ref b) if b.len() >= 13 && b[..6] == hui::SYSEX && b[6] == 0x10 => {
                if let Some(n) = self.hui_names.get_mut(b[7] as usize) {
                    for (k, &c) in b[8..12].iter().enumerate() {
                        n[k] = if (0x20..0x7f).contains(&c) { c } else { b' ' };
                    }
                }
            }
            _ => {}
        }
    }

    fn receive_cc(&mut self, m: &Msg) {
        match *m {
            Msg::ControlChange { ch: 0, cc, value } => {
                let on = value >= 64;
                match cc {
                    0..=7 => self.faders[cc as usize] = value as f32 / 127.0,
                    32..=39 => self.solo[(cc - raw::SOLO) as usize] = on,
                    40..=47 => self.mute[(cc - raw::MUTE) as usize] = on,
                    48 => self.sends_on_fader = on,
                    _ => {}
                }
            }
            Msg::NoteOn { ch: 0, note, vel } if (64..72).contains(&note) => {
                self.select[(note - raw::SELECT_NOTE) as usize] = vel > 0;
            }
            _ => {}
        }
    }
}

/// Number of complete messages in `b` (status bytes; a SysEx counts once).
fn count_messages(b: &[u8]) -> usize {
    b.iter().filter(|&&x| x & 0x80 != 0 && x != 0xf7).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(s: &mut Surface, p: Protocol, i: Input) -> Vec<u8> {
        let mut out = Vec::new();
        s.input(p, i, &mut out).unwrap();
        out
    }

    fn recv(s: &mut Surface, p: Protocol, m: Msg) -> Vec<u8> {
        let mut out = Vec::new();
        s.receive(p, &m, &mut out);
        out
    }

    #[test]
    fn commands_parse() {
        assert_eq!(parse_command("fader 1 0.5"), Ok(Input::Fader(0, 0.5)));
        assert_eq!(parse_command("select 8"), Ok(Input::Select(7)));
        assert_eq!(parse_command("solo 2"), Ok(Input::Solo(1)));
        assert_eq!(parse_command("mute 3"), Ok(Input::Mute(2)));
        assert_eq!(parse_command("sof"), Ok(Input::SendsOnFader));
        assert_eq!(parse_command("layer MTX"), Ok(Input::Layer(Layer::Mtx)));
        assert_eq!(
            parse_command("layer bus1-8"),
            Ok(Input::Layer(Layer::Bus1to8))
        );
        for bad in [
            "",
            "fader 9 0.5",
            "fader 1 2",
            "fader 1",
            "select 0",
            "mute",
            "layer x",
            "solo 1 2",
            "bogus",
        ] {
            assert!(parse_command(bad).is_err(), "{bad}");
        }
    }

    /// [MIDI p.3-4] "MIDI CC (raw)" table, channel 1.
    #[test]
    fn raw_cc_mode_matches_the_document() {
        let p = Protocol::Cc;
        let mut s = Surface::default();
        assert_eq!(
            input(&mut s, p, Input::Select(0)),
            [0x90, 64, 127, 0x90, 64, 0]
        );
        assert_eq!(input(&mut s, p, Input::Solo(7)), [0xb0, 39, 127]);
        assert_eq!(input(&mut s, p, Input::Solo(7)), [0xb0, 39, 0]);
        assert_eq!(input(&mut s, p, Input::Mute(0)), [0xb0, 40, 127]);
        assert_eq!(input(&mut s, p, Input::SendsOnFader), [0xb0, 48, 127]);
        assert_eq!(
            input(&mut s, p, Input::Layer(Layer::Dca)),
            [0x90, 72, 127, 0x90, 72, 0]
        );
        assert_eq!(
            input(&mut s, p, Input::Layer(Layer::Mtx)),
            [0x90, 75, 127, 0x90, 75, 0]
        );
        assert_eq!(input(&mut s, p, Input::Fader(6, 1.0)), [0xb0, 6, 127]);
        // receive: the same messages move faders / light LEDs
        recv(
            &mut s,
            p,
            Msg::ControlChange {
                ch: 0,
                cc: 2,
                value: 127,
            },
        );
        recv(
            &mut s,
            p,
            Msg::ControlChange {
                ch: 0,
                cc: 41,
                value: 127,
            },
        );
        recv(
            &mut s,
            p,
            Msg::NoteOn {
                ch: 0,
                note: 65,
                vel: 127,
            },
        );
        assert_eq!(s.faders[2], 1.0);
        assert!(s.mute[1] && s.select[1]);
        assert!(s.mute_leds(p)[1]);
        // other channels are not the group section's
        recv(
            &mut s,
            p,
            Msg::ControlChange {
                ch: 1,
                cc: 3,
                value: 127,
            },
        );
        assert_eq!(s.faders[3], 0.0);
    }

    #[test]
    fn mackie_control_buttons_faders_and_layers() {
        let p = Protocol::Mc;
        let mut s = Surface::default();
        // default layer BUS 9-16: MUTE = track mute
        assert_eq!(
            input(&mut s, p, Input::Mute(2)),
            [0x90, 0x12, 0x7f, 0x90, 0x12, 0]
        );
        assert_eq!(input(&mut s, p, Input::Select(0))[1], 0x18);
        assert_eq!(input(&mut s, p, Input::Solo(1))[1], 0x09);
        // fader without Sends on Fader: pitch bend only; with it: touch, bend, release
        assert_eq!(input(&mut s, p, Input::Fader(3, 1.0)), [0xe3, 0x7f, 0x7f]);
        input(&mut s, p, Input::SendsOnFader);
        assert_eq!(
            input(&mut s, p, Input::Fader(0, 0.5)),
            [0x90, 0x68, 0x7f, 0xe0, 0x00, 0x40, 0x90, 0x68, 0x00]
        );
        input(&mut s, p, Input::Layer(Layer::Bus1to8));
        assert_eq!(input(&mut s, p, Input::Mute(7))[1], 0x07); // record ready 8
        input(&mut s, p, Input::Layer(Layer::Dca));
        assert_eq!(input(&mut s, p, Input::Mute(1))[1], 0x2f); // bank right
        assert!(s.input(p, Input::Mute(5), &mut Vec::new()).is_err());
        input(&mut s, p, Input::Layer(Layer::Mtx));
        assert_eq!(input(&mut s, p, Input::Mute(3))[1], 0x5e); // play
                                                               // receive: motor fader, LEDs, transport LEDs shown on the MUTE buttons in MTX
        recv(
            &mut s,
            p,
            Msg::PitchBend {
                ch: 2,
                value: 16383,
            },
        );
        assert_eq!(s.faders[2], 1.0);
        recv(&mut s, p, Msg::PitchBend { ch: 8, value: 0 }); // master: not in the section
        recv(
            &mut s,
            p,
            Msg::NoteOn {
                ch: 0,
                note: 0x5e,
                vel: 0x7f,
            },
        );
        recv(
            &mut s,
            p,
            Msg::NoteOn {
                ch: 0,
                note: 0x19,
                vel: 0x7f,
            },
        );
        recv(
            &mut s,
            p,
            Msg::NoteOn {
                ch: 0,
                note: 0x11,
                vel: 0x01,
            },
        ); // blink = on
        assert!(s.mute_leds(p)[3], "play LED on MUTE 4");
        assert!(s.select[1] && s.mute[1]);
        input(&mut s, p, Input::Layer(Layer::Bus9to16));
        assert!(s.mute_leds(p)[1]);
    }

    #[test]
    fn mackie_control_handshake_and_lcd() {
        let p = Protocol::Mc;
        let mut s = Surface::default();
        let query = Msg::SysEx(vec![0xf0, 0, 0, 0x66, 0x14, 0x00, 0xf7]);
        let r = recv(&mut s, p, query);
        assert_eq!(&r[..6], &[0xf0, 0, 0, 0x66, 0x14, 0x01]);
        assert_eq!(r.len(), 6 + 7 + 4 + 1);
        assert!(!s.connected);
        let mut reply = vec![0xf0, 0, 0, 0x66, 0x14, 0x02];
        reply.extend_from_slice(&[0; 11]);
        reply.push(0xf7);
        let r = recv(&mut s, p, Msg::SysEx(reply));
        assert_eq!(r[5], 0x03);
        assert!(s.connected);
        // LCD upper row: strip 2 starts at offset 7
        let mut lcd = vec![0xf0, 0, 0, 0x66, 0x14, 0x12, 7];
        lcd.extend_from_slice(b"Vocals ");
        lcd.push(0xf7);
        recv(&mut s, p, Msg::SysEx(lcd));
        assert_eq!(s.names(p)[1], "Vocals");
        assert_eq!(s.names(p)[0], "");
        let r = recv(
            &mut s,
            p,
            Msg::SysEx(vec![0xf0, 0, 0, 0x66, 0x14, 0x13, 0, 0xf7]),
        );
        assert_eq!(r[5], 0x14);
        assert!(s.take_dirty());
        assert!(!s.take_dirty());
    }

    #[test]
    fn hui_zones_ping_faders_and_scribble() {
        let p = Protocol::Hui;
        let mut s = Surface::default();
        // ping -> reply, connected
        assert_eq!(
            recv(
                &mut s,
                p,
                Msg::NoteOn {
                    ch: 0,
                    note: 0,
                    vel: 0
                }
            ),
            [0x90, 0, 0x7f]
        );
        assert!(s.connected);
        // MUTE 3 in BUS 9-16 = zone 2 port 2 press + release
        assert_eq!(
            input(&mut s, p, Input::Mute(2)),
            [0xb0, 0x0f, 2, 0xb0, 0x2f, 0x42, 0xb0, 0x0f, 2, 0xb0, 0x2f, 0x02]
        );
        assert_eq!(input(&mut s, p, Input::Select(5))[2], 5);
        assert_eq!(input(&mut s, p, Input::Solo(5))[5], 0x43);
        input(&mut s, p, Input::Layer(Layer::Mtx));
        assert_eq!(
            &input(&mut s, p, Input::Mute(4))[..6],
            &[0xb0, 0x0f, 0x0e, 0xb0, 0x2f, 0x45]
        );
        assert!(s.input(p, Input::Mute(5), &mut Vec::new()).is_err());
        input(&mut s, p, Input::Layer(Layer::Dca));
        assert_eq!(
            &input(&mut s, p, Input::Mute(0))[..6],
            &[0xb0, 0x0f, 0x0a, 0xb0, 0x2f, 0x41]
        );
        // fader: hi then lo; with Sends on Fader the touch zone/port messages around it
        assert_eq!(
            input(&mut s, p, Input::Fader(1, 1.0)),
            [0xb0, 0x01, 0x7f, 0xb0, 0x21, 0x7f]
        );
        input(&mut s, p, Input::SendsOnFader);
        let f = input(&mut s, p, Input::Fader(1, 0.0));
        assert_eq!(&f[..6], &[0xb0, 0x0f, 1, 0xb0, 0x2f, 0x40]);
        assert_eq!(&f[f.len() - 6..], &[0xb0, 0x0f, 1, 0xb0, 0x2f, 0x00]);
        // host LEDs: zone 4 port 3 (solo) on; transport play on
        let cc = |cc, value| Msg::ControlChange { ch: 0, cc, value };
        recv(&mut s, p, cc(0x0c, 4));
        recv(&mut s, p, cc(0x2c, 0x43));
        recv(&mut s, p, cc(0x0c, 0x0e));
        recv(&mut s, p, cc(0x2c, 0x44));
        assert!(s.solo[4] && s.transport[3]);
        // host fader: hi, lo
        recv(&mut s, p, cc(0x03, 0x40));
        recv(&mut s, p, cc(0x23, 0x00));
        assert!((s.faders[3] - 0.5).abs() < 1e-3);
        // scribble strip 2
        let mut sx = vec![0xf0, 0, 0, 0x66, 0x05, 0x00, 0x10, 2];
        sx.extend_from_slice(b"Kick");
        sx.push(0xf7);
        recv(&mut s, p, Msg::SysEx(sx));
        assert_eq!(s.names(p)[2], "Kick");
        let r = s.report(p);
        assert_eq!((r.protocol.as_str(), r.layer.as_str()), ("HUI", "DCA"));
        assert_eq!(r.faders.len(), 8);
    }
}
