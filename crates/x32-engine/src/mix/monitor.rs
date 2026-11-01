//! Solo bus and monitor (control room / phones) section (X038): [`MonitorNode`] (graph node
//! after the matrices) and [`MonitorLogic`] (its RT-side composer inside [`super::MixLogic`],
//! which also drives the oscillator / talkback [`super::generator::GenNode`]).
//!
//! ```text
//! per strip (72, mute_index order) 6 monitor inputs:  PFL L/R | AFL L/R | KEY L/R  (+ aux in 5-8)
//!   sum (ramped gains) -- any solo active:  soloed strips (own /-stat/solosw or a soloed DCA)
//!                       -- no solo:         /config/solo source x sourcetrim
//!   -> mono (blend to (L+R)/2) -> x level x dim -> delay -> monitor L/R  (= cr, phones, Mon L/R)
//! ```
//!
//! | strip | PFL | AFL | KEY |
//! |---|---|---|---|
//! | ch / aux / fxrtn | `PRE` to both sides | post-pan `L` / `R` | gate key ([`crate::strip::tap::KEY`]) to both sides |
//! | bus / matrix | `PRE` to both | `L` / `R` (bus pan; matrix legs are unity) | - |
//! | main LR | `PRE` L / R | `POST` L / R | - |
//! | M/C | `PRE` to both | `POST` to both | - |
//!
//! * **Solo**: `/-stat/solosw/01..80` (01-48 inputs, 49-64 bus, 65-70 matrix, 71 LR, 72 M/C,
//!   73-80 DCA 1-8). A soloed DCA solos its members (`grp/dca`, the shared
//!   [`super::MuteState`] bits). Mode: `/config/solo chmode` for input strips, `busmode` for
//!   bus / matrix / main / M/C, `dcamode` for strips soloed through a DCA (PFL / AFL). With
//!   `/-stat/keysolo` ON a soloed input strip plays its gate key instead \[I]. Solo replaces the
//!   monitor source while any switch is on \[I]. PFL of a mono strip is the mono signal at unity on
//!   both sides \[I]; `dimpfl` ON attenuates PFL solos by `dimatt` \[I].
//! * **Source** (no solo): `OFF`, `LR` / `LRAFL` = main LR `POST`, `LR+C` = main LR + M/C `POST`
//!   (L+C / R+C), `LRPFL` = main LR `PRE`, `AUX56` / `AUX78` = aux in 5/6, 7/8 (USB player)
//!   raw inputs \[I], x `sourcetrim`.
//! * **Monitor**: `mono`, `dim` (x `dimatt`; also while a talkback with `dim` ON is active),
//!   `level` (161-step level law), `delay` / `delaytime` (0.3..500 ms). `cr` and `phones` (and
//!   the output sources Monitor L/R) carry the same signal: the phones level knob is a hardware
//!   control the console does not expose \[I]. `followsel` / `followsolo` / `exclusive` are switch
//!   bookkeeping (done by `x32_proto::Service` on the store), talkback `latch` is button behaviour.
//! * **Monitor mute** (`/config/solo/mute`, X065): ON silences the monitor output (cr, phones,
//!   Monitor L/R), ramped like `level`. Evidence: X32-Edit's monitor solo options are exactly
//!   `exclusive` .. `dimpfl` + "Use Master Fader" (labels in the X32-Edit 4.4.1 binary), so
//!   `mute` is the monitor section's own mute, the "ability to mute" of the X32-Mix monitor tab \[S].
//! * **Use Master Fader** (`/config/solo/masterctrl`, X065): "allows the Main Fader/mute button to
//!   control the solo/mon output" (X32 manual 7.10.1, Monitor tab); "the master output level
//!   cannot be changed in this mode" (preliminary manual, same section). Modelled \[I]: while ON
//!   and any solo is active, the monitor level is also x the main LR fader (x its DCAs) and
//!   silenced by the main LR mute (live values, [`MonitorLogic::set_master`]), while main LR's
//!   own output holds the fader / mute it had when the solo engaged ([`MonitorLogic::master_hold`],
//!   applied by [`super::MixLogic`]); releasing the solo returns main LR to its live fader / mute
//!   (ramped).
//! * **Oscillator** (`/config/osc`, `/-stat/osc/on`): `dest` 0-15 bus 1-16, 16 L, 17 R, 18 L+R,
//!   19 M/C, 20-25 matrix 1-6; **talkback** A / B (`/config/talk/A|B`, `/-stat/talk/A|B`):
//!   `destmap` bit 0-15 bus 1-16, 16 LR, 17 M/C. Both are summed into the destination's send sum
//!   \[I] (signal-flow.md 16.8).
//! * **Glitch-free**: every gain (solo / source / destinations / level / dim / mono) ramps over one
//!   block; a delay change crossfades the old and new delay over one block.
//! * **RT**: [`MonitorLogic::set`] / [`MonitorLogic::flush`] and the nodes never allocate.

use super::mute::{MuteState, DCAS, STRIPS};
use crate::graph::{NodeIo, ProcessCtx, Processor};
use crate::params::ParamMsg;
use crate::strip::{block, param as sparam, SendSum};
use crate::topology::{Topology, BUSES, INPUT_STRIPS, MATRICES};

use super::generator::{out as gen_out, param as gen_param};

const BUS0: usize = INPUT_STRIPS;
const MAIN: usize = BUS0 + BUSES;
const MC: usize = MAIN + 1;
const MTX0: usize = MC + 1;

/// Solo switches (`/-stat/solosw/01..80`).
pub const SOLO_SWITCHES: usize = 80;
/// First DCA solo switch (0-based).
pub const SOLO_DCA: usize = 72;

/// Strip ([`crate::routing::addr::mute_index`] order) of solo switch `k` (0-based, `0..72`).
pub const fn solo_strip(k: usize) -> usize {
    match k {
        k if k < MAIN => k,   // inputs, busses
        k if k < 70 => k + 2, // matrices: 64..70 -> 66..72
        70 => MAIN,           // LR
        _ => MC,              // M/C
    }
}

/// Monitor-node inputs.
pub mod input {
    use super::STRIPS;
    /// Inputs per strip.
    pub const PER_STRIP: usize = 6;
    /// PFL left / right.
    pub const PFL_L: usize = 0;
    pub const PFL_R: usize = 1;
    /// AFL left / right.
    pub const AFL_L: usize = 2;
    pub const AFL_R: usize = 3;
    /// Key left / right (input strips).
    pub const KEY_L: usize = 4;
    pub const KEY_R: usize = 5;
    /// First of aux in 5, 6, 7, 8 (raw inputs; left, right, left, right).
    pub const AUX: usize = STRIPS * PER_STRIP;
    /// Inputs of the monitor node.
    pub const COUNT: usize = AUX + 4;

    /// Input `k` of strip `s`.
    pub const fn strip(s: usize, k: usize) -> usize {
        s * PER_STRIP + k
    }
}

/// Monitor-node parameters (block [`block::MIX`]); send gains are `strip::param::SEND + input`.
pub mod param {
    /// Monitor level, linear.
    pub const LEVEL: u16 = 0;
    /// Dim gain, linear (1 = not dimmed).
    pub const DIM: u16 = 1;
    /// Mono, 0/1.
    pub const MONO: u16 = 2;
    /// Delay, ms (0 = off).
    pub const DELAY_MS: u16 = 3;
}

/// Monitor-node outputs: monitor L, R.
pub const OUTPUTS: u32 = 2;

/// Longest monitor delay (ms).
pub const MAX_DELAY_MS: f32 = 500.0;

/// `(dest channel, port)` of every monitor-node input, given each strip's node
/// ([`crate::routing::addr::mute_strip`] order) (control thread, graph build).
pub fn monitor_inputs(
    t_strip: impl Fn(usize) -> crate::graph::NodeId,
    aux_in: impl Fn(usize) -> crate::graph::Port,
) -> Vec<(u8, crate::graph::Port)> {
    use crate::graph::Port;
    use crate::strip::tap;
    let mut v = Vec::with_capacity(input::COUNT);
    for s in 0..STRIPS {
        let n = t_strip(s);
        let p = |t| Port::node(n, t);
        let ports: [Port; 6] = match s {
            MAIN => {
                let st = |t, c| Port::node(n, tap::stereo(t, c));
                let (pl, pr) = (st(tap::PRE, 0), st(tap::PRE, 1));
                [pl, pr, st(tap::POST, 0), st(tap::POST, 1), pl, pr]
            }
            MC => [
                p(tap::PRE),
                p(tap::PRE),
                p(tap::POST),
                p(tap::POST),
                p(tap::PRE),
                p(tap::PRE),
            ],
            s if s < INPUT_STRIPS => [
                p(tap::PRE),
                p(tap::PRE),
                p(tap::L),
                p(tap::R),
                p(tap::KEY),
                p(tap::KEY),
            ],
            _ => [
                p(tap::PRE),
                p(tap::PRE),
                p(tap::L),
                p(tap::R),
                p(tap::PRE),
                p(tap::PRE),
            ],
        };
        for (k, port) in ports.into_iter().enumerate() {
            v.push(((k & 1) as u8, port));
        }
    }
    for k in 0..4 {
        v.push(((k & 1) as u8, aux_in(4 + k)));
    }
    debug_assert_eq!(v.len(), input::COUNT);
    v
}

// ------------------------------------------------------------------------------------ node

/// The monitor node (module docs). Inputs: [`input`]; outputs: monitor L, R.
pub struct MonitorNode {
    sum: SendSum,
    level: f32,
    dim: f32,
    mono: f32,
    delay: usize,
    applied: [f32; 2],
    delay_applied: usize,
    ms_to_samples: f32,
    ring: [Box<[f32]>; 2],
    pos: usize,
}

impl MonitorNode {
    /// A monitor at `sample_rate` (silent until its gains are set). Allocates the 500 ms delay
    /// lines (control thread, graph build).
    pub fn new(sample_rate: f32, block: usize) -> Self {
        let len = (MAX_DELAY_MS * 1e-3 * sample_rate).ceil() as usize + block.max(1) + 1;
        Self {
            sum: SendSum::new((0..input::COUNT).map(|i| ((i & 1) as u8, 0.0))),
            level: 0.0,
            dim: 1.0,
            mono: 0.0,
            delay: 0,
            applied: [0.0, 0.0],
            delay_applied: 0,
            ms_to_samples: sample_rate * 1e-3,
            ring: [
                vec![0.0; len].into_boxed_slice(),
                vec![0.0; len].into_boxed_slice(),
            ],
            pos: 0,
        }
    }

    /// The monitor node's send sum (gains of the [`input`]s).
    pub fn sum(&self) -> &SendSum {
        &self.sum
    }
}

impl Processor for MonitorNode {
    fn process(&mut self, _ctx: &ProcessCtx, io: &mut NodeIo<'_>) {
        let n = io.block_size();
        let ins = io.inputs();
        let all = io.outputs();
        let (l, r) = all.split_at_mut(n);
        self.sum.run_ramped(ins, &mut [&mut *l, &mut *r]);
        let g1 = self.level * self.dim;
        let m1 = self.mono;
        let [g0, m0] = std::mem::replace(&mut self.applied, [g1, m1]);
        let inv = 1.0 / n.max(1) as f32;
        let (dg, dm) = ((g1 - g0) * inv, (m1 - m0) * inv);
        for i in 0..n {
            let k = (i + 1) as f32;
            let (g, m) = (g0 + dg * k, m0 + dm * k);
            let (a, b) = (l[i], r[i]);
            let mid = 0.5 * (a + b);
            l[i] = g * (a + m * (mid - a));
            r[i] = g * (b + m * (mid - b));
        }
        // delay line (always written, so switching it on has history)
        let len = self.ring[0].len();
        let (d0, d1) = (self.delay_applied, self.delay);
        if d0 == 0 && d1 == 0 {
            for (c, x) in [&*l, &*r].into_iter().enumerate() {
                let ring = &mut self.ring[c];
                let mut w = self.pos;
                for &v in x.iter() {
                    ring[w] = v;
                    w = if w + 1 == len { 0 } else { w + 1 };
                }
            }
        } else {
            for (c, x) in [&mut *l, &mut *r].into_iter().enumerate() {
                let ring = &mut self.ring[c];
                let mut w = self.pos;
                for (i, v) in x.iter_mut().enumerate() {
                    ring[w] = *v;
                    let at = |d: usize| ring[(w + len - d) % len];
                    *v = if d0 == d1 {
                        at(d1)
                    } else {
                        let k = (i + 1) as f32 * inv;
                        at(d0) + k * (at(d1) - at(d0))
                    };
                    w = if w + 1 == len { 0 } else { w + 1 };
                }
            }
        }
        self.pos = (self.pos + n) % len;
        self.delay_applied = d1;
    }

    fn set_param(&mut self, msg: &ParamMsg) {
        let ParamMsg::Set {
            block: block::MIX,
            param: p,
            value: v,
        } = *msg
        else {
            return;
        };
        if !v.is_finite() {
            return;
        }
        match p {
            param::LEVEL => self.level = v.max(0.0),
            param::DIM => self.dim = v.max(0.0),
            param::MONO => self.mono = if v >= 0.5 { 1.0 } else { 0.0 },
            param::DELAY_MS => {
                let max = self.ring[0].len().saturating_sub(1);
                self.delay = ((v.max(0.0) * self.ms_to_samples).round() as usize).min(max);
            }
            p if p >= sparam::SEND => {
                self.sum.set_gain((p - sparam::SEND) as usize, v);
            }
            _ => {}
        }
    }
}

// ----------------------------------------------------------------------------------- logic

/// One monitor / solo / talkback / oscillator parameter, as bound by `console_map`
/// ([`super::MixField::Mon`]). Values arrive decoded (levels linear, enums as index).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonField {
    /// `/-stat/solosw/NN` (0-based switch).
    Solo(u8),
    /// `/-stat/keysolo`.
    KeySolo,
    /// `/config/solo/level` (linear).
    Level,
    /// `/config/solo/source` (index: OFF, LR, LR+C, LRPFL, LRAFL, AUX56, AUX78).
    Source,
    /// `/config/solo/sourcetrim` (linear).
    SourceTrim,
    /// `/config/solo/chmode` (0 PFL, 1 AFL).
    ChMode,
    /// `/config/solo/busmode`.
    BusMode,
    /// `/config/solo/dcamode`.
    DcaMode,
    /// `/config/solo/dimatt` (linear).
    DimAtt,
    /// `/config/solo/dim`.
    Dim,
    /// `/config/solo/mono`.
    Mono,
    /// `/config/solo/delay`.
    Delay,
    /// `/config/solo/delaytime` (ms).
    DelayTime,
    /// `/config/solo/dimpfl`.
    DimPfl,
    /// `/config/solo/masterctrl` ("Use Master Fader").
    MasterCtrl,
    /// `/config/solo/mute` (monitor mute).
    Mute,
    /// `/config/talk/enable`.
    TalkEnable,
    /// `/config/talk/source` (0 INT, 1 EXT).
    TalkSource,
    /// `/config/talk/{A,B}/level` (linear).
    TalkLevel(u8),
    /// `/config/talk/{A,B}/dim`.
    TalkDim(u8),
    /// `/config/talk/{A,B}/destmap` (bits).
    TalkDest(u8),
    /// `/-stat/talk/{A,B}`.
    TalkOn(u8),
    /// `/config/osc/level` (linear).
    OscLevel,
    /// `/config/osc/f1` (Hz).
    OscF1,
    /// `/config/osc/f2` (Hz).
    OscF2,
    /// `/config/osc/fsel` (0 F1, 1 F2).
    OscFsel,
    /// `/config/osc/type` (0 SINE, 1 PINK, 2 WHITE).
    OscType,
    /// `/config/osc/dest` (0..25).
    OscDest,
    /// `/-stat/osc/on`.
    OscOn,
}

/// Monitor sources (`/config/solo/source`).
pub mod source {
    pub const OFF: u8 = 0;
    pub const LR: u8 = 1;
    pub const LR_C: u8 = 2;
    pub const LR_PFL: u8 = 3;
    pub const LR_AFL: u8 = 4;
    pub const AUX56: u8 = 5;
    pub const AUX78: u8 = 6;
}

/// Graph nodes the monitor composer writes to.
#[derive(Debug, Clone, Copy)]
pub struct MonNodes {
    /// [`MonitorNode`].
    pub monitor: u32,
    /// [`super::generator::GenNode`].
    pub gen: u32,
}

/// Values the composer emits per flush (shadow slots).
const SLOTS: usize = input::COUNT + 4 + 6 + BUSES * 3 + 6 + 3 + MATRICES;

/// The RT monitor composer (module docs). Built off-RT; [`MonitorLogic::set`] and
/// [`MonitorLogic::flush`] are RT-safe.
pub struct MonitorLogic {
    solo: [bool; SOLO_SWITCHES],
    key_solo: bool,
    level: f32,
    source: u8,
    trim: f32,
    afl: [bool; 3],
    dimatt: f32,
    dim: bool,
    mono: bool,
    delay: bool,
    delay_ms: f32,
    dimpfl: bool,
    masterctrl: bool,
    mute: bool,
    /// Main LR live fader gain (x DCAs) and effective mute ([`MonitorLogic::set_master`]).
    master: (f32, bool),
    talk_enable: bool,
    talk_ext: bool,
    talk_level: [f32; 2],
    talk_dim: [bool; 2],
    talk_dest: [u32; 2],
    talk_on: [bool; 2],
    osc_level: f32,
    osc_f: [f32; 2],
    osc_f2: bool,
    osc_type: u8,
    osc_dest: u8,
    osc_on: bool,
    dirty: bool,
    shadow: Box<[f32]>,
    gains: Box<[f32]>,
}

impl Default for MonitorLogic {
    fn default() -> Self {
        Self::new()
    }
}

impl MonitorLogic {
    /// Everything off / silent until set. Allocates (control thread).
    pub fn new() -> Self {
        Self {
            solo: [false; SOLO_SWITCHES],
            key_solo: false,
            level: 0.0,
            source: source::OFF,
            trim: 1.0,
            afl: [false; 3],
            dimatt: 0.1,
            dim: false,
            mono: false,
            delay: false,
            delay_ms: 0.3,
            dimpfl: false,
            masterctrl: false,
            mute: false,
            master: (1.0, false),
            talk_enable: false,
            talk_ext: false,
            talk_level: [0.0; 2],
            talk_dim: [false; 2],
            talk_dest: [0; 2],
            talk_on: [false; 2],
            osc_level: 0.0,
            osc_f: [1000.0; 2],
            osc_f2: false,
            osc_type: 0,
            osc_dest: 0,
            osc_on: false,
            dirty: true,
            shadow: vec![f32::NAN; SLOTS].into(),
            gains: vec![0.0; input::COUNT].into(),
        }
    }

    /// Whether any solo switch is on.
    pub fn any_solo(&self) -> bool {
        self.solo.iter().any(|&s| s)
    }

    /// Whether main LR holds its output level / mute and lends its fader / mute to the monitor
    /// ("Use Master Fader" ON while any solo is active; module docs).
    pub fn master_hold(&self) -> bool {
        self.masterctrl && self.any_solo()
    }

    /// Main LR's live fader gain (x its DCAs) and effective mute, for "Use Master Fader".
    /// Marks dirty only when they changed. RT-safe.
    pub fn set_master(&mut self, gain: f32, muted: bool) {
        let gain = if gain.is_finite() { gain } else { 0.0 };
        if (gain.to_bits(), muted) != (self.master.0.to_bits(), self.master.1) {
            self.master = (gain, muted);
            self.dirty = true;
        }
    }

    /// The monitor level emitted to the node: `level`, 0 while muted, x main LR's fader / mute
    /// under [`MonitorLogic::master_hold`].
    pub fn output_level(&self) -> f32 {
        if self.mute {
            return 0.0;
        }
        if self.master_hold() {
            let (g, m) = self.master;
            return if m { 0.0 } else { self.level * g };
        }
        self.level
    }

    /// Whether a recomputation is pending.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Mark for recomputation (e.g. DCA membership changed).
    pub fn touch(&mut self) {
        self.dirty = true;
    }

    /// Apply one decoded field value. RT-safe.
    pub fn set(&mut self, f: MonField, v: f32) {
        let v = if v.is_finite() { v } else { 0.0 };
        let on = v >= 0.5;
        let ab = |k: u8| (k as usize).min(1);
        match f {
            MonField::Solo(k) => {
                if let Some(s) = self.solo.get_mut(k as usize) {
                    *s = on;
                }
            }
            MonField::KeySolo => self.key_solo = on,
            MonField::Level => self.level = v,
            MonField::Source => self.source = v.clamp(0.0, 255.0) as u8,
            MonField::SourceTrim => self.trim = v,
            MonField::ChMode => self.afl[0] = on,
            MonField::BusMode => self.afl[1] = on,
            MonField::DcaMode => self.afl[2] = on,
            MonField::DimAtt => self.dimatt = v,
            MonField::Dim => self.dim = on,
            MonField::Mono => self.mono = on,
            MonField::Delay => self.delay = on,
            MonField::DelayTime => self.delay_ms = v,
            MonField::DimPfl => self.dimpfl = on,
            MonField::MasterCtrl => self.masterctrl = on,
            MonField::Mute => self.mute = on,
            MonField::TalkEnable => self.talk_enable = on,
            MonField::TalkSource => self.talk_ext = on,
            MonField::TalkLevel(k) => self.talk_level[ab(k)] = v,
            MonField::TalkDim(k) => self.talk_dim[ab(k)] = on,
            MonField::TalkDest(k) => self.talk_dest[ab(k)] = v.max(0.0) as u32,
            MonField::TalkOn(k) => self.talk_on[ab(k)] = on,
            MonField::OscLevel => self.osc_level = v,
            MonField::OscF1 => self.osc_f[0] = v,
            MonField::OscF2 => self.osc_f[1] = v,
            MonField::OscFsel => self.osc_f2 = on,
            MonField::OscType => self.osc_type = v.clamp(0.0, 2.0) as u8,
            MonField::OscDest => self.osc_dest = v.clamp(0.0, 255.0) as u8,
            MonField::OscOn => self.osc_on = on,
        }
        self.dirty = true;
    }

    fn talking(&self, k: usize) -> bool {
        self.talk_enable && self.talk_on[k]
    }

    /// Monitor-input gains for the current state into `self.gains`.
    fn compose(&mut self, mute: &MuteState) {
        let any = self.any_solo();
        let g = &mut self.gains;
        g.fill(0.0);
        let mut dca_solo = 0u8;
        for k in 0..DCAS {
            if self.solo[SOLO_DCA + k] {
                dca_solo |= 1 << k;
            }
        }
        if any {
            let pfl = if self.dimpfl { self.dimatt } else { 1.0 };
            for k in 0..SOLO_DCA {
                let s = solo_strip(k);
                let own = self.solo[k];
                let via = mute.dca[s] & dca_solo != 0;
                if !own && !via {
                    continue;
                }
                let mode = if !own {
                    2
                } else if s < INPUT_STRIPS {
                    0
                } else {
                    1
                };
                let (a, b, x) = if own && self.key_solo && s < INPUT_STRIPS {
                    (input::KEY_L, input::KEY_R, 1.0)
                } else if self.afl[mode] {
                    (input::AFL_L, input::AFL_R, 1.0)
                } else {
                    (input::PFL_L, input::PFL_R, pfl)
                };
                g[input::strip(s, a)] = x;
                g[input::strip(s, b)] = x;
            }
            return;
        }
        let t = self.trim;
        let mut put = |s: usize, l: usize, r: usize| {
            g[input::strip(s, l)] = t;
            g[input::strip(s, r)] = t;
        };
        match self.source {
            source::LR | source::LR_AFL => put(MAIN, input::AFL_L, input::AFL_R),
            source::LR_C => {
                put(MAIN, input::AFL_L, input::AFL_R);
                put(MC, input::AFL_L, input::AFL_R);
            }
            source::LR_PFL => put(MAIN, input::PFL_L, input::PFL_R),
            source::AUX56 => {
                g[input::AUX] = t;
                g[input::AUX + 1] = t;
            }
            source::AUX78 => {
                g[input::AUX + 2] = t;
                g[input::AUX + 3] = t;
            }
            _ => {}
        }
    }

    /// Recompute (when dirty or `force`) and call `out(node, param, value)` (block `MIX`) for
    /// every value that changed since it was last emitted. `strip` = the strip nodes
    /// ([`crate::routing::addr::mute_index`] order). RT-safe.
    pub fn flush(
        &mut self,
        force: bool,
        mute: &MuteState,
        strip: &[u32; STRIPS],
        nodes: MonNodes,
        out: &mut impl FnMut(u32, u16, f32),
    ) {
        if !self.dirty && !force {
            return;
        }
        self.dirty = false;
        self.compose(mute);
        let mut shadow = std::mem::take(&mut self.shadow);
        let mut k = 0usize;
        let mut put = |node: u32, p: u16, v: f32| {
            let slot = &mut shadow[k];
            k += 1;
            if force || slot.to_bits() != v.to_bits() {
                *slot = v;
                out(node, p, v);
            }
        };
        let m = nodes.monitor;
        for (i, &g) in self.gains.iter().enumerate() {
            put(m, sparam::SEND + i as u16, g);
        }
        let talk_dim = (0..2).any(|k| self.talking(k) && self.talk_dim[k]);
        let dim = if self.dim || talk_dim {
            self.dimatt
        } else {
            1.0
        };
        put(m, param::LEVEL, self.output_level());
        put(m, param::DIM, dim);
        put(m, param::MONO, self.mono as u8 as f32);
        let d = if self.delay { self.delay_ms } else { 0.0 };
        put(m, param::DELAY_MS, d);

        let gn = nodes.gen;
        let osc = if self.osc_on { self.osc_level } else { 0.0 };
        put(gn, gen_param::OSC_GAIN, osc);
        put(gn, gen_param::OSC_FREQ, self.osc_f[self.osc_f2 as usize]);
        put(gn, gen_param::OSC_TYPE, self.osc_type as f32);
        let tb = |k: usize| {
            if self.talking(k) {
                self.talk_level[k]
            } else {
                0.0
            }
        };
        put(gn, gen_param::TB_A, tb(0));
        put(gn, gen_param::TB_B, tb(1));
        put(gn, gen_param::TB_SRC, self.talk_ext as u8 as f32);

        // destinations: osc one-hot, talkback bitmaps (generator output k = OSC, TB_A, TB_B)
        let od = self.osc_dest as usize;
        let dest = |out_k: u32, bit: usize| -> f32 {
            let on = match out_k {
                gen_out::OSC => bit == od,
                k => self.talk_dest[(k - 1) as usize] >> bit & 1 != 0,
            };
            on as u8 as f32
        };
        for b in 0..BUSES {
            for o in 0..gen_out::COUNT {
                let i = Topology::bus_gen_send(o);
                put(strip[BUS0 + b], sparam::SEND + i, dest(o, b));
            }
        }
        for o in 0..gen_out::COUNT {
            // osc: 16 L, 17 R, 18 L+R; talkback: bit 16 LR
            let (gl, gr) = match o {
                gen_out::OSC => (
                    (od == 16 || od == 18) as u8 as f32,
                    (od == 17 || od == 18) as u8 as f32,
                ),
                _ => (dest(o, 16), dest(o, 16)),
            };
            put(
                strip[MAIN],
                sparam::SEND + Topology::main_gen_send(o, 0),
                gl,
            );
            put(
                strip[MAIN],
                sparam::SEND + Topology::main_gen_send(o, 1),
                gr,
            );
            let mc = match o {
                gen_out::OSC => dest(o, 19),
                _ => dest(o, 17),
            };
            put(strip[MC], sparam::SEND + Topology::mc_gen_send(o), mc);
        }
        for mx in 0..MATRICES {
            let v = dest(gen_out::OSC, 20 + mx);
            put(strip[MTX0 + mx], sparam::SEND + Topology::mtx_osc_send(), v);
        }
        debug_assert!(k <= SLOTS);
        self.shadow = shadow;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solo_switch_order() {
        assert_eq!(solo_strip(0), 0);
        assert_eq!(solo_strip(47), 47);
        assert_eq!(solo_strip(48), BUS0);
        assert_eq!(solo_strip(63), BUS0 + 15);
        assert_eq!(solo_strip(64), MTX0);
        assert_eq!(solo_strip(69), MTX0 + 5);
        assert_eq!(solo_strip(70), MAIN);
        assert_eq!(solo_strip(71), MC);
    }

    fn gains(l: &mut MonitorLogic, m: &MuteState) -> Vec<f32> {
        l.compose(m);
        l.gains.to_vec()
    }

    #[test]
    fn solo_modes_and_source() {
        let mut l = MonitorLogic::new();
        let mut m = MuteState::default();
        l.set(MonField::Source, source::LR_C as f32);
        l.set(MonField::SourceTrim, 0.5);
        let g = gains(&mut l, &m);
        assert_eq!(g[input::strip(MAIN, input::AFL_L)], 0.5);
        assert_eq!(g[input::strip(MC, input::AFL_R)], 0.5);
        assert_eq!(g.iter().filter(|&&x| x != 0.0).count(), 4);

        // ch 3 PFL: replaces the source
        l.set(MonField::Solo(2), 1.0);
        let g = gains(&mut l, &m);
        assert_eq!(g[input::strip(2, input::PFL_L)], 1.0);
        assert_eq!(g[input::strip(2, input::PFL_R)], 1.0);
        assert_eq!(g.iter().filter(|&&x| x != 0.0).count(), 2);
        // AFL, dimpfl (only PFL dimmed), key solo
        l.set(MonField::ChMode, 1.0);
        assert_eq!(gains(&mut l, &m)[input::strip(2, input::AFL_R)], 1.0);
        l.set(MonField::ChMode, 0.0);
        l.set(MonField::DimPfl, 1.0);
        l.set(MonField::DimAtt, 0.1);
        assert_eq!(gains(&mut l, &m)[input::strip(2, input::PFL_L)], 0.1);
        l.set(MonField::KeySolo, 1.0);
        assert_eq!(gains(&mut l, &m)[input::strip(2, input::KEY_L)], 1.0);
        l.set(MonField::KeySolo, 0.0);
        l.set(MonField::DimPfl, 0.0);
        l.set(MonField::Solo(2), 0.0);

        // bus 5 (busmode AFL), LR, DCA 2 (dcamode PFL) with ch 7 + bus 1 as members
        l.set(MonField::BusMode, 1.0);
        l.set(MonField::Solo(52), 1.0);
        l.set(MonField::Solo(70), 1.0);
        l.set(MonField::Solo(SOLO_DCA as u8 + 1), 1.0);
        m.dca[6] = 0b10;
        m.dca[BUS0] = 0b11;
        let g = gains(&mut l, &m);
        assert_eq!(g[input::strip(BUS0 + 4, input::AFL_L)], 1.0);
        assert_eq!(g[input::strip(MAIN, input::AFL_R)], 1.0);
        assert_eq!(g[input::strip(6, input::PFL_L)], 1.0);
        assert_eq!(g[input::strip(BUS0, input::PFL_R)], 1.0);
        assert_eq!(g.iter().filter(|&&x| x != 0.0).count(), 8);
    }

    #[test]
    fn monitor_mute_and_master_fader_level() {
        let mut l = MonitorLogic::new();
        l.set(MonField::Level, 0.5);
        assert_eq!(l.output_level(), 0.5);
        l.set(MonField::Mute, 1.0);
        assert_eq!(l.output_level(), 0.0);
        l.set(MonField::Mute, 0.0);
        // Use Master Fader: only while a solo is active
        l.set(MonField::MasterCtrl, 1.0);
        l.set_master(0.25, false);
        assert!(!l.master_hold());
        assert_eq!(l.output_level(), 0.5);
        l.set(MonField::Solo(3), 1.0);
        assert!(l.master_hold());
        assert_eq!(l.output_level(), 0.125);
        l.set_master(0.25, true);
        assert_eq!(l.output_level(), 0.0);
        l.set(MonField::MasterCtrl, 0.0);
        assert!(!l.master_hold());
        assert_eq!(l.output_level(), 0.5);
    }
}
