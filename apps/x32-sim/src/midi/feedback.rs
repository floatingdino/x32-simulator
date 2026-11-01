//! MIDI transmit (X057): what the console sends while the DAW remote is off.
//!
//! * **CC feedback** (Behringer "X32 MIDI Implementation", 06 May 2014, p.2, "MIDI TX" table):
//!   fader of strip n -> channel 1 CC n (95 = 0 dB), mute -> channel 2 CC n (127 muted / 0),
//!   pan -> channel 3 CC n (1-127, 64 = centre), mute groups 1-6 -> channel 2 CC 80-85. Each
//!   class needs its "MIDI Transmit" check mark in `/-prefs/remote/ioenable` (bits 6, 8, 10;
//!   mute groups follow the mute bit). [`Feedback::poll`] compares the console against the last
//!   value sent and emits one CC per change, so a scene recall sends one message per changed
//!   strip and nothing else. Values the console received over MIDI are taken as already sent
//!   ([`Feedback::resync`]), so a DAW never gets its own CC echoed back (no feedback loop).
//! * **Recall events** ("Program change" transmit, bit 4): a recall sends the program change
//!   the receive table maps back to it (scene -> channel 1, snippet -> channel 2, cue position
//!   -> channel 3-6), plus, for a cue, the cue's own "MIDI Commands sent from mixer upon Cue
//!   recall" event (`/-show/showfile/cue/N miditype midichan midipara1 midipara2`; miditype
//!   0 off, 1 program change, 2 control change, 3 note on + note off, order of X32-Edit 4.4.1's
//!   cue MIDI page strings). Recalls the console made because of a received program change are
//!   not transmitted (the caller filters them), so a DAW with MIDI thru cannot loop.

use x32_model::show::STRIPS;
use x32_model::{ParamId, ParamStore, CUES};

use super::{IoEnable, Prefs};
use crate::library::Recall;

/// Number of mute groups (`/config/mute/1..6`).
pub const MUTE_GROUPS: usize = 6;

/// X32 fader position -> CC value: inverse of [`super::fader_from_cc`] (0.75 = 0 dB -> 95).
pub fn fader_to_cc(f: f32) -> u8 {
    let f = f.clamp(0.0, 1.0);
    if f <= 0.75 {
        (f / 0.75 * 95.0).round() as u8
    } else {
        (95.0 + (f - 0.75) / 0.25 * 32.0).round().min(127.0) as u8
    }
}

/// X32 pan -> CC value: inverse of [`super::pan_from_cc`] (0.5 -> 64).
pub fn pan_to_cc(p: f32) -> u8 {
    1 + (p.clamp(0.0, 1.0) * 126.0).round() as u8
}

/// Which strip value a CC reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Fader,
    Mute,
    Pan,
    MuteGroup,
}

impl Kind {
    const ALL: [Kind; 4] = [Kind::Fader, Kind::Mute, Kind::Pan, Kind::MuteGroup];

    /// `(MIDI channel 0-based, transmit bit)`.
    fn wire(self) -> (u8, u32) {
        match self {
            Kind::Fader => (0, IoEnable::FADER_TX),
            Kind::Mute | Kind::MuteGroup => (1, IoEnable::MUTE_TX),
            Kind::Pan => (2, IoEnable::PAN_TX),
        }
    }
}

/// Parameter behind CC `i` of `kind` (`None`: the strip has no such control).
pub fn param_path(kind: Kind, i: usize) -> Option<String> {
    match kind {
        Kind::MuteGroup => (i < MUTE_GROUPS).then(|| format!("/config/mute/{}", i + 1)),
        Kind::Fader => super::Remote::strip_param(i, "fader"),
        Kind::Mute => super::Remote::strip_param(i, "on"),
        Kind::Pan => super::Remote::strip_param(i, "pan"),
    }
}

/// One watched value: its parameter and the CC value last sent (or absorbed).
#[derive(Clone, Copy, Debug)]
struct Slot {
    param: ParamId,
    last: u8,
}

/// The CC feedback state: last value per strip and class.
pub struct Feedback {
    slots: [Vec<Option<Slot>>; 4],
}

impl Feedback {
    /// Watch every fader/mute/pan/mute group of `store`, starting from its current values
    /// (nothing is sent for the state at start).
    pub fn new(store: &ParamStore) -> Feedback {
        let sc = store.schema();
        let slots = Kind::ALL.map(|k| {
            let n = if k == Kind::MuteGroup {
                MUTE_GROUPS
            } else {
                STRIPS
            };
            (0..n)
                .map(|i| {
                    let param = sc.lookup_param(&param_path(k, i)?)?;
                    Some(Slot {
                        param,
                        last: cc_value(store, k, param),
                    })
                })
                .collect()
        });
        Feedback { slots }
    }

    /// Append one control change per value that differs from the last one sent. Classes whose
    /// transmit bit is off (or everything, with no port or with the DAW remote on) are absorbed
    /// silently, so enabling a transmit bit later does not dump the whole console.
    pub fn poll(&mut self, store: &ParamStore, prefs: Prefs, out: &mut Vec<u8>) -> usize {
        let io = prefs.ioenable;
        let live = io.port() && !prefs.remote;
        let mut n = 0;
        for (k, slots) in Kind::ALL.iter().zip(self.slots.iter_mut()) {
            let (ch, bit) = k.wire();
            let send = live && io.0 & bit != 0;
            for (i, s) in slots.iter_mut().enumerate() {
                let Some(s) = s else { continue };
                let v = cc_value(store, *k, s.param);
                if v == s.last {
                    continue;
                }
                s.last = v;
                if send {
                    let cc = if *k == Kind::MuteGroup { 80 + i } else { i };
                    out.extend_from_slice(&[0xb0 | ch, cc as u8, v]);
                    n += 1;
                }
            }
        }
        n
    }

    /// Take value `i` of `kind` as sent (it was just set from a received message).
    pub fn resync(&mut self, store: &ParamStore, kind: Kind, i: usize) {
        let k = Kind::ALL.iter().position(|&x| x == kind).unwrap_or(0);
        if let Some(Some(s)) = self.slots[k].get_mut(i) {
            s.last = cc_value(store, kind, s.param);
        }
    }
}

/// The CC value `param` of `kind` currently reports.
fn cc_value(store: &ParamStore, kind: Kind, param: ParamId) -> u8 {
    match kind {
        Kind::Fader => fader_to_cc(store.get_osc_float(param)),
        // `mix/on` OFF = muted
        Kind::Mute => {
            if store.get_raw(param) == 0 {
                127
            } else {
                0
            }
        }
        Kind::Pan => pan_to_cc(store.get_osc_float(param)),
        Kind::MuteGroup => {
            if store.get_raw(param) != 0 {
                127
            } else {
                0
            }
        }
    }
}

/// The messages a recall transmits (none unless the port and "Program change" transmit are
/// enabled; the DAW remote does not change this, program changes are not part of it).
pub fn recall_messages(store: &ParamStore, r: Recall, prefs: Prefs, out: &mut Vec<u8>) -> usize {
    let io = prefs.ioenable;
    if !io.port() || io.0 & IoEnable::PC_TX == 0 {
        return 0;
    }
    match r {
        Recall::Scene(i) if i < 128 => out.extend_from_slice(&[0xc0, i as u8]),
        Recall::Snippet(i) if i < 128 => out.extend_from_slice(&[0xc1, i as u8]),
        Recall::Cue(i) if i < CUES => {
            out.extend_from_slice(&[0xc2 + (i / 128) as u8, (i % 128) as u8]);
            let c = x32_model::show::cue(store, i);
            let ch = (c.midichan.clamp(1, 16) - 1) as u8;
            let (a, b) = (
                c.midipara1.clamp(0, 127) as u8,
                c.midipara2.clamp(0, 127) as u8,
            );
            match c.miditype {
                1 => out.extend_from_slice(&[0xc0 | ch, a]),
                2 => out.extend_from_slice(&[0xb0 | ch, a, b]),
                3 => out.extend_from_slice(&[0x90 | ch, a, b, 0x80 | ch, a, 0]),
                _ => return 1,
            }
            return 2;
        }
        _ => return 0,
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fader_and_pan_round_trip_through_cc() {
        for v in 0..=127u8 {
            assert_eq!(fader_to_cc(super::super::fader_from_cc(v)), v, "fader {v}");
        }
        for v in 1..=127u8 {
            assert_eq!(pan_to_cc(super::super::pan_from_cc(v)), v, "pan {v}");
        }
        assert_eq!(fader_to_cc(0.75), 95);
        assert_eq!(pan_to_cc(0.5), 64);
    }
}
