//! [`MixLogic`]: the RT-side composer that turns the console's mix parameters into strip-node
//! gains (fader, mute, pan legs) and send-sum gains (bus, LR, M/C, matrix sends).
//!
//! The pipeline ([`crate::params::ParamPipeline`]) hands it every changed mix field
//! ([`MixLogic::set`], already decoded: levels as linear gain, pans -100..100, enums as index);
//! after the cycle's changes [`MixLogic::flush`] recomputes the strips marked dirty and emits
//! only the gains that changed. Everything is preallocated: no allocation, locks or syscalls.
//!
//! X065: `/config/mono/link` ([`MixField::MonoLink`]) makes M/C follow main LR like a DCA: M/C
//! `FADER` = its own fader x main LR's (x DCAs), and main LR's mute mutes M/C
//! ([`MuteState::muted`]). "Use Master Fader" ([`MonitorLogic::master_hold`]): while it holds,
//! main LR's `FADER` / `MUTE` (and what M/C follows) stay at the values latched when the hold
//! began, and the live main fader / mute go to the monitor level instead.

use super::law::{
    lcr_gains, GRP_USES_LEVEL, MAIN_BALANCE_LAW, PAN_LAW, SENDS_FOLLOW_MUTE, STEREO_TO_MONO,
};
use super::monitor::{MonField, MonNodes, MonitorLogic};
use super::mute::{MuteState, DCAS, MUTE_GROUPS, STRIPS};
use crate::routing::addr::mute_index;
use crate::strip::{param, tap};
use crate::topology::{StripRef, Topology, BUSES, INPUT_STRIPS, MATRICES};

/// Sends per strip at most (input strips: 16 busses; bus / main / M-C: 6 matrices).
pub const MAX_SENDS: usize = BUSES;
/// Send `type` value of a `GRP` (subgroup) send.
pub const TYPE_GRP: u8 = 5;

const BUS0: usize = INPUT_STRIPS;
const MAIN: usize = BUS0 + BUSES;
const MC: usize = MAIN + 1;
const MTX0: usize = MC + 1;
const _: () = assert!(MTX0 + MATRICES == STRIPS);
/// Gain slots per strip in the shadow (most: input strip = 4 own + 16 x 7 bus + 2 LR + 1 M/C).
const SLOTS: usize = 4 + BUSES * tap::MONO_COUNT as usize + 3;
const _: () = assert!(SLOTS >= 4 + 6 * tap::STEREO_COUNT as usize);

/// One mix parameter, as bound by `console_map` (`s` = strip index in
/// [`crate::routing::addr::mute_index`] order, `d` = send number `0..16` / `0..6`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MixField {
    /// `mix/on`.
    On(u8),
    /// `mix/fader` (linear gain).
    Fader(u8),
    /// `mix/pan` (-100..100).
    Pan(u8),
    /// `mix/st` (LR assign).
    St(u8),
    /// `mix/mono` (M/C assign).
    Mono(u8),
    /// `mix/mlevel` (linear gain).
    Mlevel(u8),
    /// `grp/dca` (bits).
    Dca(u8),
    /// `grp/mute` (bits).
    MuteGrp(u8),
    /// Send `mix/NN/on`.
    SendOn(u8, u8),
    /// Send `mix/NN/level` (linear gain).
    SendLevel(u8, u8),
    /// Send `mix/NN/pan` (odd sends).
    SendPan(u8, u8),
    /// Send `mix/NN/type` (odd sends; `IN/LC, <-EQ, EQ->, PRE, POST, GRP`).
    SendType(u8, u8),
    /// Send `mix/NN/panFollow` (odd sends).
    SendFollow(u8, u8),
    /// `/config/mute/N`.
    MuteGroup(u8),
    /// `/dca/N` `on`.
    DcaOn(u8),
    /// `/dca/N` `fader` (linear gain).
    DcaFader(u8),
    /// `/config/buslink/<pair>`.
    BusLink(u8),
    /// `/config/mtxlink/<pair>`.
    MtxLink(u8),
    /// `/config/mono/mode` (0 = LR+M, 1 = LCR).
    MonoMode,
    /// `/config/mono/link` ("M/C depends on Main LR").
    MonoLink,
    /// Solo / monitor / talkback / oscillator (X038, [`super::monitor`]).
    Mon(MonField),
}

#[derive(Debug, Clone, Copy)]
struct StripMix {
    fader: f32,
    pan: f32,
    st: bool,
    mono: bool,
    mlevel: f32,
}

#[derive(Debug, Clone, Copy)]
struct SendMix {
    on: bool,
    level: f32,
    pan: f32,
    ty: u8,
    follow: bool,
}

/// Graph nodes the composer writes to.
#[derive(Debug, Clone)]
pub struct MixNodes {
    /// Node of every strip ([`mute_index`] order).
    pub strip: [u32; STRIPS],
    /// Monitor and generator nodes (X038).
    pub mon: MonNodes,
}

impl MixNodes {
    /// The console graph's strips, monitor and generator.
    pub fn new(t: &Topology) -> Self {
        Self {
            strip: std::array::from_fn(|i| t.strip(crate::routing::addr::mute_strip(i)).0),
            mon: MonNodes {
                monitor: t.monitor.0,
                gen: t.gen.0,
            },
        }
    }
}

/// The RT mix composer (module docs). Built off-RT ([`MixLogic::new`]); [`MixLogic::set`] and
/// [`MixLogic::flush`] are RT-safe.
pub struct MixLogic {
    nodes: MixNodes,
    strips: Box<[StripMix; STRIPS]>,
    sends: Box<[[SendMix; MAX_SENDS]; STRIPS]>,
    mute: Box<MuteState>,
    mon: Box<MonitorLogic>,
    buslink: u8,
    mtxlink: u8,
    lcr: bool,
    dirty: [bool; STRIPS],
    any_dirty: bool,
    shadow: Box<[f32]>,
    /// Bus / matrix partner node by node id (`u32::MAX`: none): send gains into a bus / matrix
    /// are mirrored to its odd/even partner's `PAIR_SEND` (linked detection, X037).
    pair: Box<[u32]>,
    /// `(buslink, mtxlink)` last emitted as `LINK_PAIR` (`None`: never).
    links_sent: Option<(u8, u8)>,
    /// Main LR fader gain (x DCAs) and mute latched by "Use Master Fader" (module docs).
    main_hold: Option<(f32, bool)>,
}

impl MixLogic {
    /// A composer writing to `nodes`, every strip at the store's power-on state until set.
    /// Allocates (control thread).
    pub fn new(nodes: MixNodes) -> Self {
        let strip = StripMix {
            fader: 0.0,
            pan: 0.0,
            st: false,
            mono: false,
            mlevel: 0.0,
        };
        let send = SendMix {
            on: false,
            level: 0.0,
            pan: 0.0,
            ty: 0,
            follow: false,
        };
        let max = nodes
            .strip
            .iter()
            .map(|&n| n as usize + 1)
            .max()
            .unwrap_or(0);
        let mut pair = vec![u32::MAX; max];
        for (first, count) in [(BUS0, BUSES), (MTX0, MATRICES)] {
            for k in 0..count {
                pair[nodes.strip[first + k] as usize] = nodes.strip[first + (k ^ 1)];
            }
        }
        Self {
            pair: pair.into(),
            links_sent: None,
            main_hold: None,
            nodes,
            strips: Box::new([strip; STRIPS]),
            sends: Box::new([[send; MAX_SENDS]; STRIPS]),
            mute: Box::default(),
            mon: Box::default(),
            buslink: 0,
            mtxlink: 0,
            lcr: false,
            dirty: [true; STRIPS],
            any_dirty: true,
            shadow: vec![f32::NAN; STRIPS * SLOTS].into(),
        }
    }

    /// The shared effective-mute state (as composed so far).
    pub fn mute_state(&self) -> &MuteState {
        &self.mute
    }

    /// The solo / monitor composer (X038).
    pub fn monitor(&self) -> &MonitorLogic {
        &self.mon
    }

    /// Whether the console is in LCR mode.
    pub fn is_lcr(&self) -> bool {
        self.lcr
    }

    fn touch(&mut self, s: usize) {
        if let Some(d) = self.dirty.get_mut(s) {
            *d = true;
            self.any_dirty = true;
        }
    }

    fn touch_range(&mut self, r: std::ops::Range<usize>) {
        for d in &mut self.dirty[r] {
            *d = true;
        }
        self.any_dirty = true;
    }

    /// Mark every strip for recomputation (next [`MixLogic::flush`] re-derives every gain).
    pub fn touch_all(&mut self) {
        self.touch_range(0..STRIPS);
    }

    /// Apply one decoded field value. RT-safe.
    #[inline]
    pub fn set(&mut self, f: MixField, v: f32) {
        let on = v >= 0.5;
        let fin = |x: f32| if x.is_finite() { x } else { 0.0 };
        match f {
            MixField::On(s) => {
                if let Some(o) = self.mute.on.get_mut(s as usize) {
                    *o = on;
                }
                self.touch(s as usize);
            }
            MixField::Dca(s) | MixField::MuteGrp(s) => {
                let bits = fin(v) as u32 as u8;
                let a = if matches!(f, MixField::Dca(_)) {
                    &mut self.mute.dca
                } else {
                    &mut self.mute.mgrp
                };
                if let Some(x) = a.get_mut(s as usize) {
                    *x = bits;
                }
                self.touch(s as usize);
                self.mon.touch();
            }
            MixField::Fader(s)
            | MixField::Pan(s)
            | MixField::St(s)
            | MixField::Mono(s)
            | MixField::Mlevel(s) => {
                let Some(x) = self.strips.get_mut(s as usize) else {
                    return;
                };
                match f {
                    MixField::Fader(_) => x.fader = fin(v),
                    MixField::Pan(_) => x.pan = fin(v),
                    MixField::St(_) => x.st = on,
                    MixField::Mono(_) => x.mono = on,
                    _ => x.mlevel = fin(v),
                }
                self.touch(s as usize);
            }
            MixField::SendOn(s, d)
            | MixField::SendLevel(s, d)
            | MixField::SendPan(s, d)
            | MixField::SendType(s, d)
            | MixField::SendFollow(s, d) => {
                let Some(x) = self
                    .sends
                    .get_mut(s as usize)
                    .and_then(|a| a.get_mut(d as usize))
                else {
                    return;
                };
                match f {
                    MixField::SendOn(..) => x.on = on,
                    MixField::SendLevel(..) => x.level = fin(v),
                    MixField::SendPan(..) => x.pan = fin(v),
                    MixField::SendType(..) => x.ty = fin(v).clamp(0.0, 255.0) as u8,
                    _ => x.follow = on,
                }
                self.touch(s as usize);
            }
            MixField::MuteGroup(k) if (k as usize) < MUTE_GROUPS => {
                set_bit(&mut self.mute.groups, k, on);
                self.touch_all();
            }
            MixField::DcaOn(k) if (k as usize) < DCAS => {
                set_bit(&mut self.mute.dca_muted, k, !on);
                self.touch_all();
            }
            MixField::DcaFader(k) if (k as usize) < DCAS => {
                self.mute.dca_gain[k as usize] = fin(v);
                self.touch_all();
            }
            MixField::BusLink(k) => {
                set_bit(&mut self.buslink, k, on);
                self.touch_range(0..INPUT_STRIPS);
            }
            MixField::MtxLink(k) => {
                set_bit(&mut self.mtxlink, k, on);
                self.touch_range(BUS0..MTX0);
            }
            MixField::MonoMode => {
                self.lcr = on;
                self.touch_range(0..MAIN);
            }
            MixField::MonoLink => {
                self.mute.mc_link = on;
                self.touch(MC);
            }
            MixField::Mon(m) => {
                self.mon.set(m, v);
                self.update_hold();
            }
            MixField::MuteGroup(_) | MixField::DcaOn(_) | MixField::DcaFader(_) => {}
        }
    }

    /// Main LR's live fader gain (x DCAs) and own mute.
    fn main_live(&self) -> (f32, bool) {
        (
            self.strips[MAIN].fader * self.mute.dca_gain(MAIN),
            self.mute.own_muted(MAIN),
        )
    }

    /// Main LR's fader gain and mute as applied to its output (latched while "Use Master Fader"
    /// holds).
    fn main_eff(&self) -> (f32, bool) {
        self.main_hold.unwrap_or_else(|| self.main_live())
    }

    /// Latch / release main LR for "Use Master Fader" after a monitor change.
    fn update_hold(&mut self) {
        match (self.mon.master_hold(), self.main_hold.is_some()) {
            (true, false) => self.main_hold = Some(self.main_live()),
            (false, true) => {
                self.main_hold = None;
                self.touch(MAIN);
                self.touch(MC);
            }
            _ => {}
        }
    }

    /// Recompute every dirty strip and call `out(node, param, value)` (block `MIX`) for each gain
    /// that changed since it was last emitted (`force`: every gain of every strip). RT-safe.
    ///
    /// Every send gain into a bus / matrix is also emitted to its odd/even partner as
    /// `PAIR_SEND + n`, and the bus / matrix link flags as `LINK_PAIR` (X037: linked pairs detect
    /// their dynamics on both sides, `StripNode::with_partner_sum`).
    pub fn flush(&mut self, force: bool, mut out: impl FnMut(u32, u16, f32)) {
        if !force && !self.any_dirty && !self.mon.is_dirty() {
            return;
        }
        // main LR's live fader / mute (monitor level under "Use Master Fader"); M/C follows
        // main LR with /config/mono/link
        let (g, m) = self.main_live();
        self.mon.set_master(g, m);
        if self.dirty[MAIN] {
            self.dirty[MC] = true;
        }
        // taken out for the duration (an empty boxed slice does not allocate)
        let pair = std::mem::take(&mut self.pair);
        let mut out = |node: u32, p: u16, v: f32| {
            out(node, p, v);
            if p >= param::SEND {
                if let Some(&pn) = pair.get(node as usize).filter(|&&n| n != u32::MAX) {
                    out(pn, param::PAIR_SEND + (p - param::SEND), v);
                }
            }
        };
        // monitor / generator (X038); its bus / matrix injection gains are mirrored to the
        // partner sums like every other send
        if force || self.mon.is_dirty() {
            let nodes = self.nodes.mon;
            self.mon
                .flush(force, &self.mute, &self.nodes.strip, nodes, &mut out);
        }
        if !self.any_dirty && !force {
            self.pair = pair;
            return;
        }
        for s in 0..STRIPS {
            if force || std::mem::replace(&mut self.dirty[s], false) {
                self.emit_strip(s, force, &mut out);
            }
        }
        let links = (self.buslink, self.mtxlink);
        if force || self.links_sent != Some(links) {
            for (first, count, bits) in [(BUS0, BUSES, links.0), (MTX0, MATRICES, links.1)] {
                for k in 0..count {
                    let on = bits >> (k / 2) & 1;
                    out(self.nodes.strip[first + k], param::LINK_PAIR, on as f32);
                }
            }
            self.links_sent = Some(links);
        }
        self.pair = pair;
        self.dirty = [false; STRIPS];
        self.any_dirty = false;
    }

    /// `(L, R, C)` legs of mono strip `s` (input strip or bus): its LR pan gains and the factor
    /// on its M/C send (LCR mode, signal-flow.md 6.1).
    fn legs(&self, s: usize) -> (f32, f32, f32) {
        let x = &self.strips[s];
        if self.lcr && x.st && x.mono {
            let (l, c, r) = lcr_gains(x.pan);
            (l, r, c)
        } else {
            let (l, r) = PAN_LAW.gains(x.pan);
            (l, r, 1.0)
        }
    }

    /// The gains of one send into a destination `side` (0 = odd, 1 = even) of pair `pair` whose
    /// linked state is `linked`: returns `(tap index, gain)` with `tap` < 5 for the
    /// `IN/LC..POST` taps, 5 / 6 for the post-pan L / R taps (`GRP` into a linked pair).
    fn send_gain(&self, s: usize, d: usize, linked: bool, src_pan: f32) -> (usize, f32) {
        let odd = d & !1;
        let ty = self.sends[s][odd].ty;
        let snd = if linked {
            &self.sends[s][odd]
        } else {
            &self.sends[s][d]
        };
        let level = if !snd.on {
            0.0
        } else if ty == TYPE_GRP && !GRP_USES_LEVEL {
            1.0
        } else {
            snd.level
        };
        let side = d & 1;
        if ty == TYPE_GRP {
            // subgroup: post-fader; into a stereo pair post-pan (the strip's own LR pan)
            return match (linked, side) {
                (false, _) => (tap::POST as usize, level),
                (true, 0) => (tap::L as usize, level),
                (true, _) => (tap::R as usize, level),
            };
        }
        let t = (ty as usize).min(tap::POST as usize);
        if !linked {
            return (t, level);
        }
        let pan = if snd.follow { src_pan } else { snd.pan };
        let (pl, pr) = PAN_LAW.gains(pan);
        (t, level * if side == 0 { pl } else { pr })
    }

    fn emit_strip(&mut self, s: usize, force: bool, out: &mut impl FnMut(u32, u16, f32)) {
        let (main_g, main_m) = self.main_eff();
        let link = self.mute.mc_link;
        let (fader, muted) = match s {
            MAIN => (main_g, main_m),
            MC if link => (
                self.strips[MC].fader * self.mute.dca_gain(MC) * main_g,
                self.mute.own_muted(MC) || main_m,
            ),
            _ => (
                self.strips[s].fader * self.mute.dca_gain(s),
                self.mute.muted(s),
            ),
        };
        let live = if muted && SENDS_FOLLOW_MUTE { 0.0 } else { 1.0 };
        let x = self.strips[s];
        let node = self.nodes.strip[s];
        let base = s * SLOTS;
        let mut k = 0usize;
        // taken out for the duration (an empty boxed slice does not allocate)
        let mut shadow = std::mem::take(&mut self.shadow);
        let mut put = |node: u32, p: u16, v: f32| {
            let slot = &mut shadow[base + k];
            k += 1;
            if force || slot.to_bits() != v.to_bits() {
                *slot = v;
                out(node, p, v);
            }
        };
        // own fader section
        let (pl, pr, pc) = match s {
            _ if s < MAIN => self.legs(s),
            MAIN => {
                let (l, r) = MAIN_BALANCE_LAW.gains(x.pan);
                (l, r, 1.0)
            }
            _ => (1.0, 1.0, 1.0),
        };
        put(node, param::FADER, fader);
        put(node, param::MUTE, muted as u8 as f32);
        put(node, param::PAN_L, pl);
        put(node, param::PAN_R, pr);

        let n = &self.nodes.strip;
        if s < MAIN {
            // input strip -> 16 busses; bus -> nothing here (matrices below)
            if s < INPUT_STRIPS {
                for b in 0..BUSES {
                    let linked = self.buslink >> (b / 2) & 1 != 0;
                    let (t, g) = self.send_gain(s, b, linked, x.pan);
                    for tp in 0..tap::MONO_COUNT {
                        let v = if tp as usize == t { g * live } else { 0.0 };
                        put(n[BUS0 + b], param::SEND + Topology::bus_send(s, tp), v);
                    }
                }
            }
            // LR and M/C assign
            let (l, r) = if s < INPUT_STRIPS {
                Topology::main_send_strip(s)
            } else {
                Topology::main_send_bus(s - BUS0)
            };
            let lr = if x.st { live } else { 0.0 };
            put(n[MAIN], param::SEND + l, lr);
            put(n[MAIN], param::SEND + r, lr);
            let mc = if s < INPUT_STRIPS {
                Topology::mc_send_strip(s)
            } else {
                Topology::mc_send_bus(s - BUS0)
            };
            let m = if x.mono { x.mlevel * pc * live } else { 0.0 };
            put(n[MC], param::SEND + mc, m);
        }
        // bus / main LR / M/C -> 6 matrices
        if (BUS0..MTX0).contains(&s) {
            for m in 0..MATRICES {
                let linked = self.mtxlink >> (m / 2) & 1 != 0;
                let dst = n[MTX0 + m];
                if s == MAIN {
                    // stereo source: balance into a linked pair, (L + R) / 2 into a mono matrix
                    let odd = &self.sends[s][m & !1];
                    let snd = if linked { odd } else { &self.sends[s][m] };
                    let t = (odd.ty as usize).min(tap::POST as usize);
                    let g = if snd.on { snd.level } else { 0.0 };
                    let (gl, gr) = if linked {
                        let pan = if odd.follow { x.pan } else { odd.pan };
                        let (bl, br) = MAIN_BALANCE_LAW.gains(pan);
                        if m & 1 == 0 {
                            (g * bl, 0.0)
                        } else {
                            (0.0, g * br)
                        }
                    } else {
                        (g * STEREO_TO_MONO, g * STEREO_TO_MONO)
                    };
                    for tp in 0..tap::STEREO_TAPS {
                        let on = tp as usize == t;
                        for (ch, gc) in [(0, gl), (1, gr)] {
                            let v = if on { gc * live } else { 0.0 };
                            put(dst, param::SEND + Topology::mtx_send_main(tp, ch), v);
                        }
                    }
                } else {
                    let pan = if s == MC { 0.0 } else { x.pan };
                    let (t, g) = self.send_gain(s, m, linked, pan);
                    for tp in 0..tap::STEREO_TAPS {
                        let v = if tp as usize == t { g * live } else { 0.0 };
                        let i = if s == MC {
                            Topology::mtx_send_mc(tp)
                        } else {
                            Topology::mtx_send_bus(s - BUS0, tp)
                        };
                        put(dst, param::SEND + i, v);
                    }
                }
            }
        }
        debug_assert!(k <= SLOTS);
        self.shadow = shadow;
    }
}

fn set_bit(b: &mut u8, k: u8, on: bool) {
    if k < 8 {
        if on {
            *b |= 1 << k;
        } else {
            *b &= !(1 << k);
        }
    }
}

/// Strip index of `s` in the composer (= [`mute_index`]).
pub fn strip_index(s: StripRef) -> u8 {
    mute_index(s) as u8
}
