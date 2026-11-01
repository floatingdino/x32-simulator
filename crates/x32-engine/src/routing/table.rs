//! [`RoutingConfig`] (the routing-relevant console state, decoded from the model) and the
//! resolved, RT-ready [`RoutingTable`] built from it on the control thread.

use crate::strip::tap;
use crate::topology::{
    Source, StripRef, Topology, AUX_INS, BUSES, CARD_CHANNELS, CHANNELS, EXT_AUX_IN,
    EXT_BUS_FEEDBACK, EXT_CARD_IN, EXT_FX_RETURN, LOCAL_OUTS, NUM_OUTPUTS, OUT_AES, OUT_AES50A,
    OUT_AES50B, OUT_AUX, OUT_CARD, OUT_LOCAL, OUT_P16, OUT_REC,
};

use super::addr::{
    aux_block, input_block, local_out_block, mute_index, output_block, output_source, output_tap,
    strip_source, user_in, user_out, OutSlot, OutSrc, Phys, Sig, StripSrc, AES50_CHANNELS,
    LOCAL_AUX_INS, MUTE_STRIPS,
};

/// Input strips fed by the input router: channels 1-32, then aux in 1-8.
pub const ROUTED_INPUTS: usize = CHANNELS + AUX_INS;
/// "No source" marker in [`RoutingTable`] indices.
pub const NONE: u16 = u16::MAX;

/// One `/outputs/<kind>/NN` entry: `src`, `pos`, `invert` as raw model values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OutCfg {
    /// `src` 0..76 ([`output_source`]).
    pub src: i32,
    /// `pos` enum index 0..8 ([`output_tap`]).
    pub pos: i32,
    /// Polarity inverted (`/outputs/rec` has no such field).
    pub invert: bool,
}

/// Recording / playback input block set (`/config/routing REC|PLAY`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RoutSwitch {
    /// `/config/routing/IN` blocks feed the inputs.
    #[default]
    Rec,
    /// `/config/routing/PLAY` blocks feed the inputs.
    Play,
}

/// Input block set: four 8-channel blocks (inputs 1-32) and the aux block (aux in 1-6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InBlocks {
    /// Enum indices of fields `1-8, 9-16, 17-24, 25-32` ([`input_block`]).
    pub blocks: [u8; 4],
    /// Enum index of field `AUX` ([`aux_block`]).
    pub aux: u8,
}

/// The routing-relevant console state as raw model values (see `RoutingControl::config` for the
/// node each field comes from). [`Default`] is the all-zero state of a fresh `ParamStore`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutingConfig {
    /// `/config/routing`.
    pub switch: RoutSwitch,
    /// `/config/routing/IN`.
    pub rec: InBlocks,
    /// `/config/routing/PLAY`.
    pub play: InBlocks,
    /// `/config/routing/AES50A`, `AES50B` (6 blocks each).
    pub aes50: [[u8; 6]; 2],
    /// `/config/routing/CARD` (4 blocks).
    pub card: [u8; 4],
    /// `/config/routing/OUT` (4 half-blocks of 4 for local outs 1-16).
    pub local_out: [u8; 4],
    /// `/config/userrout/in` 01..32.
    pub user_in: [i32; 32],
    /// `/config/userrout/out` 01..48.
    pub user_out: [i32; 48],
    /// `/ch/01..32/config` source.
    pub ch_source: [i32; CHANNELS],
    /// `/auxin/01..08/config` source.
    pub aux_source: [i32; AUX_INS],
    /// `/outputs/main/01..16`.
    pub out_main: [OutCfg; LOCAL_OUTS],
    /// `/outputs/aux/01..06`.
    pub out_aux: [OutCfg; 6],
    /// `/outputs/p16/01..16`.
    pub out_p16: [OutCfg; 16],
    /// `/outputs/aes/01..02`.
    pub out_aes: [OutCfg; 2],
    /// `/outputs/rec/01..02`.
    pub out_rec: [OutCfg; 2],
    /// `/config/talk` source is `EXT`.
    pub talk_ext: bool,
    /// Effective mute per strip ([`mute_index`]): mix/on OFF, an active mute group or a muted
    /// DCA (`+M` taps follow it).
    pub muted: [bool; MUTE_STRIPS],
}

impl Default for RoutingConfig {
    fn default() -> Self {
        Self {
            switch: RoutSwitch::Rec,
            rec: InBlocks::default(),
            play: InBlocks::default(),
            aes50: [[0; 6]; 2],
            card: [0; 4],
            local_out: [0; 4],
            user_in: [0; 32],
            user_out: [0; 48],
            ch_source: [0; CHANNELS],
            aux_source: [0; AUX_INS],
            out_main: [OutCfg::default(); LOCAL_OUTS],
            out_aux: [OutCfg::default(); 6],
            out_p16: [OutCfg::default(); 16],
            out_aes: [OutCfg::default(); 2],
            out_rec: [OutCfg::default(); 2],
            talk_ext: false,
            muted: [false; MUTE_STRIPS],
        }
    }
}

impl RoutingConfig {
    fn out_cfg(&self, s: OutSlot) -> Option<OutCfg> {
        let k = |x: u8| x as usize;
        match s {
            OutSlot::Main(i) => self.out_main.get(k(i)),
            OutSlot::Aux(i) => self.out_aux.get(k(i)),
            OutSlot::P16(i) => self.out_p16.get(k(i)),
            OutSlot::Aes(i) => self.out_aes.get(k(i)),
            OutSlot::Rec(i) => self.out_rec.get(k(i)),
        }
        .copied()
    }

    /// The raw input feeding routed input `In k` (`0..32`) with the active block set.
    pub fn routed_input(&self, k: usize) -> Option<Phys> {
        let set = self.blocks();
        self.to_phys(input_block(set.blocks[k / 8])[k % 8])
    }

    /// The raw input feeding routed aux input `Aux k` (`0..6`).
    pub fn routed_aux(&self, k: usize) -> Option<Phys> {
        self.to_phys(aux_block(self.blocks().aux)[k])
    }

    fn blocks(&self) -> &InBlocks {
        match self.switch {
            RoutSwitch::Rec => &self.rec,
            RoutSwitch::Play => &self.play,
        }
    }

    /// Follow user-in entries down to a raw input.
    pub(crate) fn to_phys(&self, s: Sig) -> Option<Phys> {
        match s {
            Sig::Phys(p) if p.is_valid() => Some(p),
            Sig::UserIn(k) => match user_in(*self.user_in.get(k as usize)?) {
                Sig::Phys(p) if p.is_valid() => Some(p),
                _ => None,
            },
            _ => None,
        }
    }

    /// What input strip `i` (`0..ROUTED_INPUTS`: ch 1-32, aux 1-8) reads, as an engine external.
    pub fn strip_input(&self, i: usize) -> Option<usize> {
        let v = if i < CHANNELS {
            self.ch_source[i]
        } else {
            self.aux_source[i - CHANNELS]
        };
        match strip_source(v) {
            StripSrc::Off => None,
            StripSrc::In(k) => self.routed_input(k as usize).map(Phys::external),
            StripSrc::Aux(k) => self.routed_aux(k as usize).map(Phys::external),
            StripSrc::Usb(s) => Some(Phys::Usb(s).external()),
            StripSrc::FxRtn(k) => Some(EXT_FX_RETURN + k as usize),
            StripSrc::Bus(b) => Some(EXT_BUS_FEEDBACK + b as usize),
        }
    }
}

/// One output of the output router: copy patch input `src` scaled by `gain` (`src == NONE` or
/// `gain == 0`: silence).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Route {
    /// Output-router input index ([`Topology::output_source`]) or [`NONE`].
    pub src: u16,
    /// `1`, `-1` (polarity invert) or `0` (`+M` tap of a muted strip).
    pub gain: f32,
}

impl Route {
    /// Silence.
    pub const OFF: Route = Route {
        src: NONE,
        gain: 0.0,
    };
}

/// The resolved routing the RT nodes run: per input strip the external it reads, per physical
/// output the patch input and gain. Built off the RT thread, handed over with
/// [`crate::swap`].
#[derive(Debug, Clone, PartialEq)]
pub struct RoutingTable {
    /// Engine external read by input strip `i` (ch 1-32, aux 1-8), or [`NONE`].
    pub inputs: [u16; ROUTED_INPUTS],
    /// Per router output ([`crate::topology`] `OUT_*` layout).
    pub outputs: [Route; NUM_OUTPUTS],
    /// Per router output: `k + 1` when it carries the output signal `/outputs/main/k+1` (local
    /// XLR out, or an AES50 / card / user-patch copy of it: `OUT1-8`-style blocks), so the
    /// output router applies that output's delay; `0` = undelayed (X037).
    pub delay: [u8; NUM_OUTPUTS],
}

impl RoutingTable {
    /// Everything silent.
    pub fn silent() -> Self {
        Self {
            inputs: [NONE; ROUTED_INPUTS],
            outputs: [Route::OFF; NUM_OUTPUTS],
            delay: [0; NUM_OUTPUTS],
        }
    }

    /// The X021 skeleton routing (used until a model is attached): ch *n* <- card in *n*, aux in
    /// *k* <- aux source external *k*; card out *n* <- ch *n* POST, local out 1/2 <- main L/R
    /// POST, local out 3 <- M/C POST.
    pub fn passthrough(topo: &Topology) -> Self {
        let mut t = Self::silent();
        for (i, x) in t.inputs.iter_mut().enumerate() {
            *x = if i < CHANNELS {
                EXT_CARD_IN + i
            } else {
                EXT_AUX_IN + i - CHANNELS
            } as u16;
        }
        let r = |s: Source| route_to(topo, s, 1.0);
        for k in 0..CARD_CHANNELS {
            t.outputs[OUT_CARD + k] = r(Source::tap(StripRef::Ch(k as u8), tap::POST));
        }
        for ch in 0..2 {
            let s = Source::Tap {
                strip: StripRef::Main,
                tap: tap::POST,
                ch,
            };
            t.outputs[OUT_LOCAL + ch as usize] = r(s);
        }
        t.outputs[OUT_LOCAL + 2] = r(Source::tap(StripRef::Mc, tap::POST));
        for k in 0..LOCAL_OUTS {
            t.delay[OUT_LOCAL + k] = k as u8 + 1;
        }
        t
    }

    /// Resolve `cfg` against the router input layout of `topo` (control thread).
    pub fn resolve(cfg: &RoutingConfig, topo: &Topology) -> Self {
        let mut t = Self::silent();
        for (i, x) in t.inputs.iter_mut().enumerate() {
            *x = cfg.strip_input(i).map_or(NONE, |e| e as u16);
        }
        let r = Resolver { cfg, topo };
        let mut put = |j: usize, s: Sig| {
            t.outputs[j] = r.sig(s);
            t.delay[j] = r.main_out(s).map_or(0, |k| k + 1);
        };
        for k in 0..CARD_CHANNELS {
            put(OUT_CARD + k, output_block(cfg.card[k / 8])[k % 8]);
        }
        for k in 0..LOCAL_OUTS {
            let f = k / 4;
            put(OUT_LOCAL + k, local_out_block(f, cfg.local_out[f])[k % 4]);
        }
        for (port, first) in [OUT_AES50A, OUT_AES50B].into_iter().enumerate() {
            for k in 0..AES50_CHANNELS {
                let b = output_block(cfg.aes50[port][k / 8]);
                put(first + k, b[k % 8]);
            }
        }
        let fixed = [
            (OUT_AUX, 6, OutSlot::Aux as fn(u8) -> OutSlot),
            (OUT_P16, 16, OutSlot::P16),
            (OUT_AES, 2, OutSlot::Aes),
            (OUT_REC, 2, OutSlot::Rec),
        ];
        for (first, n, slot) in fixed {
            for k in 0..n {
                t.outputs[first + k] = r.sig(Sig::Out(slot(k as u8)));
            }
        }
        t
    }

    /// External read by input strip `i`, if any.
    pub fn input(&self, i: usize) -> Option<usize> {
        self.inputs
            .get(i)
            .filter(|&&x| x != NONE)
            .map(|&x| x as usize)
    }
}

fn route_to(topo: &Topology, s: Source, gain: f32) -> Route {
    match topo.output_source(s) {
        Some(src) => Route { src, gain },
        None => Route::OFF,
    }
}

struct Resolver<'a> {
    cfg: &'a RoutingConfig,
    topo: &'a Topology,
}

impl Resolver<'_> {
    /// The `/outputs/main` output (0-based) signal `s` carries, if any (through the user patch).
    fn main_out(&self, s: Sig) -> Option<u8> {
        match s {
            Sig::Out(OutSlot::Main(k)) => Some(k),
            Sig::UserIn(k) => self
                .cfg
                .user_in
                .get(k as usize)
                .and_then(|&v| match user_in(v) {
                    Sig::Out(OutSlot::Main(k)) => Some(k),
                    _ => None,
                }),
            Sig::UserOut(k) => self
                .cfg
                .user_out
                .get(k as usize)
                .and_then(|&v| match user_out(v) {
                    Sig::Out(OutSlot::Main(k)) => Some(k),
                    _ => None,
                }),
            _ => None,
        }
    }

    fn sig(&self, s: Sig) -> Route {
        match s {
            Sig::None => Route::OFF,
            Sig::Monitor(k) => route_to(self.topo, Source::Monitor(k), 1.0),
            Sig::Phys(p) if p.is_valid() => route_to(self.topo, Source::input(p), 1.0),
            Sig::Phys(_) => Route::OFF,
            Sig::Out(slot) => self.slot(slot),
            Sig::UserIn(k) => match self.cfg.user_in.get(k as usize) {
                Some(&v) => self.sig(user_in(v)),
                None => Route::OFF,
            },
            Sig::UserOut(k) => match self.cfg.user_out.get(k as usize) {
                // user_out never yields UserIn/UserOut: no recursion beyond one level
                Some(&v) => self.sig(user_out(v)),
                None => Route::OFF,
            },
        }
    }

    fn slot(&self, slot: OutSlot) -> Route {
        let Some(o) = self.cfg.out_cfg(slot) else {
            return Route::OFF;
        };
        let sign = if o.invert { -1.0 } else { 1.0 };
        match output_source(o.src) {
            OutSrc::Off => Route::OFF,
            OutSrc::Monitor(k) => route_to(self.topo, Source::Monitor(k), sign),
            OutSrc::Talkback => {
                let p = Phys::Talkback(self.cfg.talk_ext as u8);
                route_to(self.topo, Source::input(p), sign)
            }
            OutSrc::Strip(strip, ch) => {
                let (t, follow) = output_tap(o.pos);
                let muted = follow && self.cfg.muted[mute_index(strip)];
                let s = Source::Tap { strip, tap: t, ch };
                route_to(self.topo, s, if muted { 0.0 } else { sign })
            }
        }
    }
}

/// `LOCAL_AUX_INS` is part of the external layout contract (aux externals 0..6 = jacks).
const _: () = assert!(LOCAL_AUX_INS + 2 == AUX_INS && BUSES == 16);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::topology::{self, Placeholders, EXT_AES50A_IN, EXT_LOCAL_IN};

    #[test]
    fn default_config_is_silent_and_sources_resolve() {
        let (_, topo) = topology::build(16, 48_000.0, &mut Placeholders).unwrap();
        // all-zero store: every source OFF, every /outputs src OFF
        let t = RoutingTable::resolve(&RoutingConfig::default(), &topo);
        assert!(t.inputs.iter().all(|&x| x == NONE));
        // card / AES50 blocks at index 0 = AN1-8: local inputs patched straight through
        assert_eq!(
            t.outputs[OUT_CARD + 3].src,
            topo.output_source(Source::input(Phys::Local(3))).unwrap()
        );
        assert!(t.outputs[OUT_AUX..OUT_P16].iter().all(|r| r.src == NONE));

        let mut c = RoutingConfig::default();
        c.ch_source[0] = 1; // In01 <- AN1-8
        c.ch_source[1] = 40; // USB R
        c.aux_source[0] = 33; // Aux 1 <- aux block
        c.rec.blocks[0] = 4; // A1-8
        c.rec.aux = 1 + 2; // AN1-6
        assert_eq!(c.strip_input(0), Some(EXT_AES50A_IN));
        assert_eq!(c.strip_input(1), Some(Phys::Usb(1).external()));
        assert_eq!(c.strip_input(CHANNELS), Some(EXT_LOCAL_IN));
        c.rec.blocks[0] = 20; // UIN1-8, user in 1 = 0 (OFF)
        assert_eq!(c.strip_input(0), None);
        c.user_in[0] = 129; // card 1
        assert_eq!(c.strip_input(0), Some(EXT_CARD_IN));
    }
}
