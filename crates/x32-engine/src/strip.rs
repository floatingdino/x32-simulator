//! Strip processing skeleton: the [`StripBlock`] trait that the DSP tasks implement, the
//! [`StripChain`] that runs them in X32 processing order, and the [`StripNode`] graph processor
//! (send sum -> chain -> fader/mute -> pan) used for every input, bus, main, M/C and matrix
//! strip.
//!
//! # Where later tasks slot in
//!
//! | slot | input strips (ch / aux / fxrtn) | bus / main / M/C / matrix | task |
//! |---|---|---|---|
//! | [`Slot::Input`] | preamp/trim, polarity, low cut, delay | (trim, if any) | X031 |
//! | [`Slot::Gate`] | gate / expander / ducker | unused (bypass) | X032 |
//! | [`Slot::Dyn`] | compressor / expander | compressor / expander | X034, X037 |
//! | [`Slot::Eq`] | 4-band EQ | 6-band EQ | X033, X037 |
//! | [`Slot::Insert`] | insert FX handle | insert FX handle | X040 |
//!
//! The chain order is a permutation ([`StripChain::set_order`]) so X035 can model the dynamics
//! pre/post-EQ and insert pre/post positions. Fader, mute and pan ([`FaderPan`]) and the send
//! sum ([`SendSum`]) apply the gains composed by [`crate::mix::MixLogic`] (X036: taper, pan law,
//! sends, mutes), ramped across one block; the node's output taps ([`tap`], incl. the stereo taps [`tap::STEREO_TAPS`]) are what busses, matrices and the output patch
//! read.
//!
//! # Parameter addressing ([`ParamMsg`] `block` / `param`)
//!
//! See [`block`] and [`param`]: block [`block::MIX`] holds the node's own parameters (fader,
//! mute, pan, send gains, routes); block `block::slot(s)` is forwarded to the [`StripBlock`] in
//! slot `s` (`Set` -> [`StripBlock::set_param`], `Model` -> [`StripBlock::set_model`], `Commit`
//! -> [`StripBlock::commit`] on every slot). Telemetry from slot `s` is tagged
//! `block::slot(s)`.
//!
//! Everything a strip needs is allocated when it is built; [`StripBlock::process`] and
//! [`StripBlock::set_param`] run on RT threads (no allocation, locks, syscalls or logging).
//! Replacing a block ([`StripChain::replace`]) is a control-thread operation between cycles.

use crate::graph::{InputList, NodeIo, ProcessCtx, Processor};
use crate::params::{ParamMsg, TelemetryWriter};

/// Number of [`Slot`]s per strip.
pub const SLOTS: usize = 5;

/// A processing slot of a strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Slot {
    /// Input stage: preamp/trim, polarity, low cut, channel delay (X031).
    Input = 0,
    /// Gate (X032).
    Gate = 1,
    /// Dynamics (X034 / X037).
    Dyn = 2,
    /// EQ (X033 / X037).
    Eq = 3,
    /// Insert FX (X040).
    Insert = 4,
}

impl Slot {
    /// All slots in index order.
    pub const ALL: [Slot; SLOTS] = [Slot::Input, Slot::Gate, Slot::Dyn, Slot::Eq, Slot::Insert];

    /// Index `0..SLOTS`.
    #[inline]
    pub fn index(self) -> usize {
        self as usize
    }
}

/// Default (placeholder) processing order; X035 sets the X32 order and its variants.
/// X32 factory order: input, gate, EQ, dynamics (`dyn/pos` POST), insert (`insert/pos` POST)
/// (signal-flow.md 3.1). X035 switches the dyn / insert PRE variants with
/// [`StripChain::set_order`].
pub const DEFAULT_ORDER: [Slot; SLOTS] =
    [Slot::Input, Slot::Gate, Slot::Eq, Slot::Dyn, Slot::Insert];

/// The audio a [`StripBlock`] processes in place: one (mono strips) or two (main LR, stereo
/// FX) channels of `block_size` samples.
pub struct StripAudio<'a> {
    left: &'a mut [f32],
    right: Option<&'a mut [f32]>,
}

impl<'a> StripAudio<'a> {
    /// Mono audio.
    pub fn mono(x: &'a mut [f32]) -> Self {
        Self {
            left: x,
            right: None,
        }
    }

    /// Stereo audio (equal lengths).
    pub fn stereo(l: &'a mut [f32], r: &'a mut [f32]) -> Self {
        debug_assert_eq!(l.len(), r.len());
        Self {
            left: l,
            right: Some(r),
        }
    }

    /// 1 or 2.
    #[inline]
    pub fn channels(&self) -> usize {
        1 + self.right.is_some() as usize
    }

    /// Samples per channel.
    #[inline]
    pub fn frames(&self) -> usize {
        self.left.len()
    }

    /// Channel `i` (`0`, or `1` for stereo; panics otherwise).
    #[inline]
    pub fn channel(&mut self, i: usize) -> &mut [f32] {
        match (i, &mut self.right) {
            (0, _) => self.left,
            (1, Some(r)) => r,
            _ => panic!("strip channel out of range"),
        }
    }

    /// Both channels at once (`right` is `None` for mono).
    #[inline]
    pub fn split(&mut self) -> (&mut [f32], Option<&mut [f32]>) {
        (self.left, self.right.as_deref_mut())
    }
}

/// A DSP block in a strip slot (or an FX slot). Runs on RT threads.
pub trait StripBlock: Send {
    /// Process one block in place.
    fn process(&mut self, ctx: &ProcessCtx, audio: &mut StripAudio<'_>);

    /// Set block parameter `param` to an engineering value (between cycles, RT thread; unknown
    /// parameters are ignored). Typed parameter sets may be deferred to [`StripBlock::commit`].
    fn set_param(&mut self, param: u16, value: f32) {
        let _ = (param, value);
    }

    /// The block's model / type selector changed (precedes the new model's parameters).
    fn set_model(&mut self, model: u16) {
        let _ = model;
    }

    /// End of this cycle's parameter messages for the node.
    fn commit(&mut self) {}

    /// Publish telemetry; `block` is the tag to push records with (`block::slot(s)`).
    fn telemetry(&mut self, block: u8, out: &mut TelemetryWriter<'_>) {
        let _ = (block, out);
    }

    /// FX models (X040/X041): write this slot's FX-specific meter words (`/meters/10`, `/14`)
    /// and, for inserts, send / return levels ([`crate::meters::FxMeterWords`]). Called after
    /// [`StripBlock::telemetry`] on FX nodes at every telemetry poll while metering is on (the
    /// console measures an FX node's send and return itself). RT thread: no allocation.
    fn fx_meters(&mut self, words: &crate::meters::FxMeterWords<'_>) {
        let _ = words;
    }

    /// Processing latency in samples (for alignment, X03x).
    fn latency(&self) -> usize {
        0
    }

    /// Clear internal state (filters, envelopes, delay lines).
    fn reset(&mut self) {}

    /// Where a movable block (the Dyn and Insert slots: `dyn/pos`, `insert/pos`) wants to sit
    /// relative to the EQ: `Some(true)` = after it (POST), `Some(false)` = before it (PRE), `None`
    /// = no preference (POST). Read by [`StripChain::sync_order`] after every commit (X035).
    fn post_eq(&self) -> Option<bool> {
        None
    }

    /// The linear gain the block currently applies to its audio (a compressor's gain incl. mix
    /// and make-up; 1 for blocks that are not a plain gain). Used to keep the EQ's filter state
    /// consistent when the block moves across the EQ ([`StripChain::sync_order`]).
    fn current_gain(&self) -> f32 {
        1.0
    }

    /// Scale the block's internal (linear) filter state by `k`: the EQ slot's hook for a gain
    /// stage moving across it, so the reorder produces no step ([`StripChain::sync_order`]).
    fn scale_state(&mut self, k: f32) {
        let _ = k;
    }

    /// The side-chain key this block detected on in its last [`StripBlock::process`] (the gate's
    /// filtered key, X032), for key solo (X038: the strip's [`tap::KEY`] output). `None`: the
    /// block has no key.
    fn key_signal(&self) -> Option<&[f32]> {
        None
    }
}

/// Unity placeholder block: leaves the audio untouched.
#[derive(Debug, Default, Clone, Copy)]
pub struct Bypass;

impl StripBlock for Bypass {
    #[inline]
    fn process(&mut self, _ctx: &ProcessCtx, _audio: &mut StripAudio<'_>) {}
}

/// The ordered blocks of one strip.
pub struct StripChain {
    blocks: [Box<dyn StripBlock>; SLOTS],
    order: [Slot; SLOTS],
}

impl StripChain {
    /// A chain whose slot `s` holds `make(s)`, in [`DEFAULT_ORDER`].
    pub fn new(mut make: impl FnMut(Slot) -> Box<dyn StripBlock>) -> Self {
        Self {
            blocks: Slot::ALL.map(&mut make),
            order: DEFAULT_ORDER,
        }
    }

    /// All slots [`Bypass`].
    pub fn bypass() -> Self {
        Self::new(|_| Box::new(Bypass))
    }

    /// Current processing order.
    pub fn order(&self) -> [Slot; SLOTS] {
        self.order
    }

    /// Set the processing order; rejected (false) unless it is a permutation of all slots.
    /// RT-safe.
    pub fn set_order(&mut self, order: [Slot; SLOTS]) -> bool {
        let mut seen = [false; SLOTS];
        for s in order {
            if std::mem::replace(&mut seen[s.index()], true) {
                return false;
            }
        }
        self.order = order;
        true
    }

    /// The block in slot `s` (shared).
    pub fn block(&self, s: Slot) -> &dyn StripBlock {
        self.blocks[s.index()].as_ref()
    }

    /// The block in slot `s`.
    pub fn block_mut(&mut self, s: Slot) -> &mut dyn StripBlock {
        self.blocks[s.index()].as_mut()
    }

    /// Swap in a new block for slot `s`, returning the old one. Control thread only (the
    /// caller drops the old block off the RT thread).
    pub fn replace(&mut self, s: Slot, b: Box<dyn StripBlock>) -> Box<dyn StripBlock> {
        std::mem::replace(&mut self.blocks[s.index()], b)
    }

    /// Sum of the blocks' latencies.
    pub fn latency(&self) -> usize {
        self.blocks.iter().map(|b| b.latency()).sum()
    }

    /// Re-derive the processing order from the Dyn and Insert slots' [`StripBlock::post_eq`]
    /// (signal-flow.md 3.1): `Input, Gate, [Insert PRE], [Dyn PRE], Eq, [Dyn POST], [Insert POST]`.
    /// When a block moves across the EQ, the EQ's filter state is scaled by that block's
    /// [`StripBlock::current_gain`] (or its inverse), which is exactly the state the EQ would have
    /// had in the new order for a constant gain: the switch is step-free. Returns whether the
    /// order changed. RT-safe (called by [`StripNode`] after every `Commit`).
    pub fn sync_order(&mut self) -> bool {
        let post = |s: Slot| self.blocks[s.index()].post_eq().unwrap_or(true);
        let new = x32_order(post(Slot::Dyn), post(Slot::Insert));
        if new == self.order {
            return false;
        }
        let after_eq = |o: &[Slot; SLOTS], s: Slot| {
            o.iter().position(|&x| x == s) > o.iter().position(|&x| x == Slot::Eq)
        };
        let mut k = 1.0f32;
        for s in [Slot::Dyn, Slot::Insert] {
            let (was, now) = (after_eq(&self.order, s), after_eq(&new, s));
            if was != now {
                let g = self.blocks[s.index()].current_gain();
                if g.is_finite() && g > 0.0 {
                    // before -> after: the EQ used to see g x, now sees x: state / g
                    k *= if now { 1.0 / g } else { g };
                }
            }
        }
        if k != 1.0 {
            self.blocks[Slot::Eq.index()].scale_state(k.clamp(1e-4, 1e4));
        }
        self.order = new;
        true
    }

    /// Run every slot in order, in place.
    #[inline]
    pub fn process(&mut self, ctx: &ProcessCtx, audio: &mut StripAudio<'_>) {
        self.process_tapped(ctx, audio, |_, _| {});
    }

    /// As [`StripChain::process`], calling `tap(t, audio)` at the X32 tap points
    /// (signal-flow.md 3.2), wherever the order puts the slots: [`tap::IN`] after
    /// [`Slot::Input`], [`tap::PRE_EQ`] immediately before [`Slot::Eq`], [`tap::POST_EQ`]
    /// immediately after it.
    #[inline]
    pub fn process_tapped(
        &mut self,
        ctx: &ProcessCtx,
        audio: &mut StripAudio<'_>,
        mut tap: impl FnMut(u32, &mut StripAudio<'_>),
    ) {
        for s in self.order {
            if s == Slot::Eq {
                tap(tap::PRE_EQ, audio);
            }
            self.blocks[s.index()].process(ctx, audio);
            match s {
                Slot::Input => tap(tap::IN, audio),
                Slot::Eq => tap(tap::POST_EQ, audio),
                _ => {}
            }
        }
    }
}

/// The X32 processing order for dynamics / insert positions (signal-flow.md 3.1; the relative
/// order of a PRE insert and PRE dynamics is open question 4, the insert is taken first).
pub const fn x32_order(dyn_post: bool, insert_post: bool) -> [Slot; SLOTS] {
    use Slot::*;
    match (dyn_post, insert_post) {
        (true, true) => [Input, Gate, Eq, Dyn, Insert],
        (false, true) => [Input, Gate, Dyn, Eq, Insert],
        (true, false) => [Input, Gate, Insert, Eq, Dyn],
        (false, false) => [Input, Gate, Insert, Dyn, Eq],
    }
}

/// Fader / mute / pan targets of a strip (X036: the gains come from [`crate::mix::MixLogic`];
/// the node ramps every change linearly across the next block).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FaderPan {
    /// Linear fader gain (incl. DCA gains).
    pub gain: f32,
    /// Muted (effective mute).
    pub mute: bool,
    /// Left leg gain of the pan (post-pan tap `L`; main LR: left channel).
    pub pan_l: f32,
    /// Right leg gain of the pan.
    pub pan_r: f32,
}

impl Default for FaderPan {
    fn default() -> Self {
        Self {
            gain: 1.0,
            mute: false,
            pan_l: 1.0,
            pan_r: 1.0,
        }
    }
}

impl FaderPan {
    /// Effective post-fader gain.
    #[inline]
    pub fn post_gain(&self) -> f32 {
        if self.mute {
            0.0
        } else {
            self.gain
        }
    }

    /// `(left, right)` pan gains.
    #[inline]
    pub fn pan_gains(&self) -> (f32, f32) {
        (self.pan_l, self.pan_r)
    }

    /// Set the legs from a pan position `-1..=1` with `law` ([`param::PAN`]).
    pub fn set_pan(&mut self, law: crate::mix::PanLaw, pan: f32) {
        (self.pan_l, self.pan_r) = law.gains(pan * 100.0);
    }
}

/// Gain-weighted sum of a node's inputs into its 1 or 2 channels: input `i` goes to channel
/// `dest[i]` with linear gain `gain[i]`. Zero-gain inputs cost nothing (sends that are off).
#[derive(Debug, Clone)]
pub struct SendSum {
    gain: Box<[f32]>,
    dest: Box<[u8]>,
    /// Gain each input had at the end of the last [`SendSum::run_ramped`] block (X03A).
    applied: Box<[f32]>,
}

impl SendSum {
    /// `inputs` entries of `(dest channel, initial gain)`.
    pub fn new(inputs: impl IntoIterator<Item = (u8, f32)>) -> Self {
        let (dest, gain): (Vec<u8>, Vec<f32>) = inputs.into_iter().unzip();
        Self {
            applied: gain.clone().into(),
            gain: gain.into(),
            dest: dest.into(),
        }
    }

    /// Number of inputs.
    pub fn len(&self) -> usize {
        self.gain.len()
    }

    /// True if there are no inputs.
    pub fn is_empty(&self) -> bool {
        self.gain.is_empty()
    }

    /// Gain of input `i`.
    pub fn gain(&self, i: usize) -> f32 {
        self.gain[i]
    }

    /// Set the gain of input `i` (false if out of range or not finite).
    pub fn set_gain(&mut self, i: usize, g: f32) -> bool {
        match self.gain.get_mut(i) {
            Some(x) if g.is_finite() => {
                *x = g;
                true
            }
            _ => false,
        }
    }

    /// Sum `ins` into `outs[dest]`, overwriting them.
    #[inline]
    pub fn run(&self, ins: InputList<'_>, outs: &mut [&mut [f32]]) {
        let mut written = [false; 2];
        for (i, (&g, &d)) in self.gain.iter().zip(self.dest.iter()).enumerate() {
            if g == 0.0 {
                continue;
            }
            let (d, x) = (d as usize, ins.get(i));
            let o = &mut *outs[d];
            if written[d] {
                for (o, &x) in o.iter_mut().zip(x) {
                    *o += g * x;
                }
            } else if g == 1.0 {
                o.copy_from_slice(x);
            } else {
                for (o, &x) in o.iter_mut().zip(x) {
                    *o = g * x;
                }
            }
            written[d] = true;
        }
        for (o, w) in outs.iter_mut().zip(written) {
            if !w {
                o.fill(0.0);
            }
        }
    }

    /// As [`SendSum::run`], but an input whose gain changed since the last call is ramped
    /// linearly from the old to the new gain across this block (X03A: no zipper / steps when
    /// sends, assigns or recalls change gains). Unchanged inputs cost the same as in `run`.
    #[inline]
    pub fn run_ramped(&mut self, ins: InputList<'_>, outs: &mut [&mut [f32]]) {
        let mut written = [false; 2];
        for i in 0..self.gain.len() {
            let (g, a) = (self.gain[i], self.applied[i]);
            if g == 0.0 && a == 0.0 {
                continue;
            }
            let (d, x) = (self.dest[i] as usize, ins.get(i));
            let o = &mut *outs[d];
            if g == a {
                if written[d] {
                    for (o, &x) in o.iter_mut().zip(x) {
                        *o += g * x;
                    }
                } else if g == 1.0 {
                    o.copy_from_slice(x);
                } else {
                    for (o, &x) in o.iter_mut().zip(x) {
                        *o = g * x;
                    }
                }
            } else {
                let step = (g - a) / x.len().max(1) as f32;
                let ramp = |k: usize| a + step * (k + 1) as f32;
                if written[d] {
                    for (k, (o, &x)) in o.iter_mut().zip(x).enumerate() {
                        *o += ramp(k) * x;
                    }
                } else {
                    for (k, (o, &x)) in o.iter_mut().zip(x).enumerate() {
                        *o = ramp(k) * x;
                    }
                }
                self.applied[i] = g;
            }
            written[d] = true;
        }
        for (o, w) in outs.iter_mut().zip(written) {
            if !w {
                o.fill(0.0);
            }
        }
    }
}

/// [`ParamMsg`] block numbers in strip, FX and output-patch nodes.
pub mod block {
    use super::Slot;

    /// The node's own parameters ([`super::param`]).
    pub const MIX: u8 = 0;
    /// FX node: the effect block.
    pub const FX_EFFECT: u8 = 1;

    /// Block number of strip slot `s`.
    pub const fn slot(s: Slot) -> u8 {
        1 + s as u8
    }

    /// Strip slot of block number `b`, if it is one.
    pub fn to_slot(b: u8) -> Option<Slot> {
        Slot::ALL.get((b as usize).checked_sub(1)?).copied()
    }
}

/// Parameter numbers in block [`block::MIX`].
pub mod param {
    /// Strip: fader, linear gain.
    pub const FADER: u16 = 0;
    /// Strip: mute (`>= 0.5` mutes).
    pub const MUTE: u16 = 1;
    /// Strip: pan / balance `-1..=1` through the X32 law (mono strips [`crate::mix::law::PAN_LAW`],
    /// main LR [`crate::mix::law::MAIN_BALANCE_LAW`]); the console's composer sends the legs
    /// ([`PAN_L`], [`PAN_R`]) instead.
    pub const PAN: u16 = 2;
    /// Input channel / bus / matrix: stereo link with its odd/even partner (`/config/chlink`,
    /// `buslink`, `mtxlink`), `>= 0.5` = on.
    pub const LINK_PAIR: u16 = 3;
    /// Input channel: the pair's gate + dynamics are linked (`/config/linkcfg/dyn`).
    pub const LINK_DYN: u16 = 4;
    /// Strip: linear gain of the left pan leg (post-pan tap `L`, main LR left) (X036).
    pub const PAN_L: u16 = 5;
    /// Strip: linear gain of the right pan leg (X036).
    pub const PAN_R: u16 = 6;
    /// Channel 1-8: automix group 0 OFF / 1 X / 2 Y (`/ch/NN/automix/group`, X03B,
    /// [`crate::mix::automix`]).
    pub const AUTOMIX_GROUP: u16 = 12;
    /// Channel 1-8: automix weight, dB (`/ch/NN/automix/weight`).
    pub const AUTOMIX_WEIGHT: u16 = 13;
    /// Channel 1-8: automix group X (`+ 0`) / Y (`+ 1`) enabled, 0/1 (`/config/amixenable`).
    pub const AUTOMIX_ENABLE: u16 = 14;
    /// Strip: linear gain of send-sum input `n` is parameter `SEND + n`.
    pub const SEND: u16 = 16;
    /// Bus / matrix strip: linear gain of input `n` in its odd/even partner's send sum
    /// (stereo-linked detection, X037; mirrored by the mix composer) is `PAIR_SEND + n`.
    pub const PAIR_SEND: u16 = 0x4000;
    /// FX node / output patch: output `n` (FX: 0 = L, 1 = R) takes node input `value`
    /// (`value < 0`: silence) is parameter `ROUTE + n`.
    pub const ROUTE: u16 = 0;
}

/// Output taps of a [`StripNode`], named as on the console (signal-flow.md 3.2). Mono strips
/// output the taps in this order; the stereo main LR outputs channel `c` of tap `t` (`t <=
/// POST`) at [`tap::stereo`]`(t, c)`. The `+M` (mute-following) output variants are derived by
/// the output patch (X023).
pub mod tap {
    /// `IN/LC`: after the input stage (trim, polarity, low cut); for bus/main/matrix the sum.
    pub const IN: u32 = 0;
    /// `<-EQ`: immediately before the EQ (after gate, PRE insert, PRE dyn).
    pub const PRE_EQ: u32 = 1;
    /// `EQ->`: immediately after the EQ.
    pub const POST_EQ: u32 = 2;
    /// `PRE`: after the whole chain, pre-mute, pre-fader.
    pub const PRE: u32 = 3;
    /// `POST`: post mute and fader (M/C send source).
    pub const POST: u32 = 4;
    /// POST through the pan, left (LR assign, `GRP` sends). Mono strips only.
    pub const L: u32 = 5;
    /// POST through the pan, right. Mono strips only.
    pub const R: u32 = 6;
    /// Outputs of a mono strip.
    pub const MONO_COUNT: u32 = 7;
    /// Input strips only (X038): the gate's side-chain key ([`super::StripBlock::key_signal`],
    /// silence without one), read by the monitor for key solo. Not a send / output-patch tap.
    pub const KEY: u32 = MONO_COUNT;
    /// Taps per channel of the stereo strip (`IN..=POST`).
    pub const STEREO_TAPS: u32 = 5;
    /// Outputs of the stereo strip.
    pub const STEREO_COUNT: u32 = 2 * STEREO_TAPS;

    /// Output index of channel `ch` (0 = L, 1 = R) of tap `t` (`IN..=POST`) on the stereo strip.
    pub const fn stereo(t: u32, ch: u32) -> u32 {
        2 * t + ch
    }
}

/// Graph processor for one strip: [`SendSum`] -> [`StripChain`] -> [`FaderPan`] -> taps.
///
/// Mono strips (input channels, busses, M/C, matrices) and the stereo main LR output the
/// [`tap`]s. Parameters: see [`block`] / [`param`].
pub struct StripNode {
    /// Input sum (sources / sends).
    pub sum: SendSum,
    /// Processing blocks.
    pub chain: StripChain,
    /// Fader, mute, pan (targets; the gains are ramped across the block after a change).
    pub fader: FaderPan,
    stereo: bool,
    /// `(post gain, pan L, pan R)` applied at the end of the last block (X03A ramps).
    applied: [f32; 3],
    partner: Option<Partner>,
    key_out: bool,
    /// Automixer of channels 1-8 (X03B).
    automix: Option<crate::mix::automix::Automix>,
}

/// Stereo-link partner of a mono strip: while the pair (and, on input channels, its dynamics)
/// is linked, the chain runs on `[own, partner]` so the gate and dynamics detect on both sides
/// (max of L/R, exactly as one stereo block) and apply one gain; only the own side is output. The
/// partner side runs through this strip's own blocks, which mirror the partner's parameters while
/// linked (the console links the parameters too; `linkcfg` categories that are off are
/// approximated).
///
/// * Input channels (X035): the partner's source is a node input ([`PartnerSrc::Input`]).
/// * Busses and matrices (X037): every bus (matrix) node reads the same inputs, so the partner's
///   send sum is recomputed here from those inputs with the partner's send gains, which the mix
///   composer mirrors to [`param::PAIR_SEND`] ([`PartnerSrc::Sum`]); their dynamics are always
///   linked with the pair (`buslink` / `mtxlink`, no `linkcfg`).
struct Partner {
    src: PartnerSrc,
    pair: bool,
    dyn_link: bool,
    buf: Box<[f32]>,
}

/// Where a [`Partner`]'s signal comes from.
enum PartnerSrc {
    /// Node input carrying the partner's source (send-sum gain 0).
    Input(u16),
    /// The partner's send sum over this node's inputs.
    Sum(SendSum),
}

impl StripNode {
    /// A strip with `sum` feeding `chain`; `stereo` selects the main-LR tap layout.
    pub fn new(sum: SendSum, chain: StripChain, stereo: bool) -> Self {
        Self {
            sum,
            chain,
            fader: FaderPan::default(),
            stereo,
            applied: [1.0; 3],
            partner: None,
            key_out: false,
            automix: None,
        }
    }

    /// Also output the [`Slot::Gate`] block's key at [`tap::KEY`] (mono strips; X038 key solo).
    pub fn with_key_tap(mut self) -> Self {
        self.key_out = !self.stereo;
        self
    }

    /// Number of output channels of this node ([`StripNode::outputs`], plus [`tap::KEY`]).
    pub fn num_outputs(&self) -> u32 {
        Self::outputs(self.stereo) + self.key_out as u32
    }

    /// Make this (mono) strip stereo-linkable: node input `input` is its odd/even partner's
    /// source, blocks of up to `block` samples. Allocates (control thread, at build time).
    pub fn with_partner(mut self, input: u16, block: usize) -> Self {
        self.partner = Some(Partner {
            src: PartnerSrc::Input(input),
            pair: false,
            dyn_link: false,
            buf: vec![0.0; block.max(1)].into_boxed_slice(),
        });
        self
    }

    /// Make this (mono) bus / matrix strip stereo-linkable with a partner whose send sum runs
    /// over the same inputs (gains [`param::PAIR_SEND`]` + n`, linked by [`param::LINK_PAIR`]).
    /// Allocates (control thread, at build time).
    pub fn with_partner_sum(mut self, block: usize) -> Self {
        let sum = SendSum::new(self.sum.dest.iter().map(|&d| (d, 0.0)));
        self.partner = Some(Partner {
            src: PartnerSrc::Sum(sum),
            pair: false,
            dyn_link: true,
            buf: vec![0.0; block.max(1)].into_boxed_slice(),
        });
        self
    }

    /// Make this (mono) strip an automix member channel (X03B): the automix gain multiplies the
    /// post-fader outputs, detected on `PRE`.
    pub fn with_automix(mut self, am: crate::mix::automix::Automix) -> Self {
        self.automix = Some(am);
        self
    }

    /// The automixer of this strip, if it has one.
    pub fn automix(&self) -> Option<&crate::mix::automix::Automix> {
        self.automix.as_ref()
    }

    /// True while the gate/dynamics detect on the linked pair.
    pub fn is_linked(&self) -> bool {
        self.partner.as_ref().is_some_and(|p| p.pair && p.dyn_link)
    }

    /// Number of output channels for the mono or stereo layout.
    pub const fn outputs(stereo: bool) -> u32 {
        if stereo {
            tap::STEREO_COUNT
        } else {
            tap::MONO_COUNT
        }
    }

    /// True for the main-LR layout.
    pub fn is_stereo(&self) -> bool {
        self.stereo
    }
}

impl Processor for StripNode {
    #[inline]
    fn process(&mut self, ctx: &ProcessCtx, io: &mut NodeIo<'_>) {
        let n = io.block_size();
        let ins = io.inputs();
        let all = io.outputs();
        let (gl, gr) = self.fader.pan_gains();
        let g = self.fader.post_gain();
        // block-linear ramps from the previous block's gains (X03A); exact when unchanged
        let [g0, gl0, gr0] = std::mem::replace(&mut self.applied, [g, gl, gr]);
        let inv = 1.0 / n.max(1) as f32;
        let (dg, dgl, dgr) = ((g - g0) * inv, (gl - gl0) * inv, (gr - gr0) * inv);
        let ramp = dg != 0.0 || dgl != 0.0 || dgr != 0.0;
        if self.stereo {
            let (taps, rest) = all.split_at_mut(6 * n);
            let (pre_l, rest) = rest.split_at_mut(n);
            let (pre_r, rest) = rest.split_at_mut(n);
            let (post_l, post_r) = rest.split_at_mut(n);
            self.sum.run_ramped(ins, &mut [&mut *pre_l, &mut *pre_r]);
            self.chain
                .process_tapped(ctx, &mut StripAudio::stereo(pre_l, pre_r), |t, a| {
                    for c in 0..2 {
                        let o = tap::stereo(t, c) as usize * n;
                        taps[o..o + n].copy_from_slice(a.channel(c as usize));
                    }
                });
            if ramp {
                for i in 0..n {
                    let k = (i + 1) as f32;
                    let gi = g0 + dg * k;
                    post_l[i] = gi * (gl0 + dgl * k) * pre_l[i];
                    post_r[i] = gi * (gr0 + dgr * k) * pre_r[i];
                }
            } else {
                let (gl, gr) = (g * gl, g * gr);
                for i in 0..n {
                    post_l[i] = gl * pre_l[i];
                    post_r[i] = gr * pre_r[i];
                }
            }
        } else {
            let (taps, rest) = all.split_at_mut(3 * n);
            let (pre, rest) = rest.split_at_mut(n);
            let (post, rest) = rest.split_at_mut(n);
            let (l, rest) = rest.split_at_mut(n);
            let (r, key) = rest.split_at_mut(n);
            self.sum.run_ramped(ins, &mut [&mut *pre]);
            let tapf = |t: u32, a: &mut StripAudio<'_>| {
                let o = t as usize * n;
                taps[o..o + n].copy_from_slice(a.channel(0));
            };
            let linked = match self.partner.as_mut() {
                Some(p) if p.pair && p.dyn_link => {
                    let b = &mut p.buf[..n];
                    match &mut p.src {
                        PartnerSrc::Input(i) if (*i as usize) < ins.len() => {
                            b.copy_from_slice(ins.get(*i as usize));
                            Some(b)
                        }
                        PartnerSrc::Sum(sum) => {
                            sum.run_ramped(ins, &mut [&mut *b]);
                            Some(b)
                        }
                        PartnerSrc::Input(_) => None,
                    }
                }
                _ => None,
            };
            match linked {
                Some(b) => self
                    .chain
                    .process_tapped(ctx, &mut StripAudio::stereo(pre, b), tapf),
                None => self
                    .chain
                    .process_tapped(ctx, &mut StripAudio::mono(pre), tapf),
            }
            if !key.is_empty() {
                match self.chain.block(Slot::Gate).key_signal() {
                    Some(k) if k.len() >= n => key.copy_from_slice(&k[..n]),
                    _ => key.fill(0.0),
                }
            }
            if ramp {
                for i in 0..n {
                    let k = (i + 1) as f32;
                    let p = (g0 + dg * k) * pre[i];
                    post[i] = p;
                    l[i] = (gl0 + dgl * k) * p;
                    r[i] = (gr0 + dgr * k) * p;
                }
            } else {
                for i in 0..n {
                    let p = g * pre[i];
                    post[i] = p;
                    l[i] = gl * p;
                    r[i] = gr * p;
                }
            }
            if let Some(am) = self.automix.as_mut() {
                am.process(ctx, pre, self.fader.mute, &mut [post, l, r]);
            }
        }
    }

    fn set_param(&mut self, msg: &ParamMsg) {
        match *msg {
            ParamMsg::Set {
                block: block::MIX,
                param: p,
                value,
            } => match p {
                param::FADER if value.is_finite() => self.fader.gain = value,
                param::MUTE => self.fader.mute = value >= 0.5,
                param::PAN if value.is_finite() => {
                    let law = if self.stereo {
                        crate::mix::law::MAIN_BALANCE_LAW
                    } else {
                        crate::mix::law::PAN_LAW
                    };
                    self.fader.set_pan(law, value.clamp(-1.0, 1.0));
                }
                param::PAN_L if value.is_finite() => self.fader.pan_l = value,
                param::PAN_R if value.is_finite() => self.fader.pan_r = value,
                param::LINK_PAIR | param::LINK_DYN => {
                    if let Some(pt) = self.partner.as_mut() {
                        let on = value >= 0.5;
                        if p == param::LINK_PAIR {
                            pt.pair = on;
                        } else {
                            pt.dyn_link = on;
                        }
                    }
                }
                p if p >= param::PAIR_SEND => {
                    if let Some(Partner {
                        src: PartnerSrc::Sum(sum),
                        ..
                    }) = self.partner.as_mut()
                    {
                        sum.set_gain((p - param::PAIR_SEND) as usize, value);
                    }
                }
                p if crate::mix::automix::Automix::handles(p) => {
                    if let Some(am) = self.automix.as_mut() {
                        am.set_param(p, value);
                    }
                }
                p if p >= param::SEND => {
                    self.sum.set_gain((p - param::SEND) as usize, value);
                }
                _ => {}
            },
            ParamMsg::Set {
                block,
                param,
                value,
            } => {
                if let Some(s) = block::to_slot(block) {
                    self.chain.block_mut(s).set_param(param, value);
                }
            }
            ParamMsg::Model { block, model } => {
                if let Some(s) = block::to_slot(block) {
                    self.chain.block_mut(s).set_model(model);
                }
            }
            ParamMsg::Commit => {
                for s in Slot::ALL {
                    self.chain.block_mut(s).commit();
                }
                self.chain.sync_order();
            }
        }
    }

    fn telemetry(&mut self, out: &mut TelemetryWriter<'_>) {
        for s in Slot::ALL {
            self.chain.block_mut(s).telemetry(block::slot(s), out);
        }
        if let Some(am) = &self.automix {
            out.push(
                am.channel() as u8,
                crate::params::telemetry_kind::AUTOMIX_GR_DB,
                am.gain_reduction_db(),
            );
        }
    }
}

/// Graph processor for an FX slot: selects a stereo source among its inputs
/// ([`param::ROUTE`] `+ 0` = left, `+ 1` = right in block [`block::MIX`]) and runs the slot's
/// effect block (X040; block [`block::FX_EFFECT`]) in place. Outputs: L, R.
pub struct FxNode {
    /// Input index per side (`None`: silence).
    pub source: [Option<u16>; 2],
    /// The effect.
    pub effect: Box<dyn StripBlock>,
    /// Peak of the effect's input (send) per side since the last telemetry poll (X039 meters).
    send_peak: [f32; 2],
}

impl FxNode {
    /// An FX node reading inputs `source` (per side) into `effect`.
    pub fn new(source: [Option<u16>; 2], effect: Box<dyn StripBlock>) -> Self {
        Self {
            source,
            effect,
            send_peak: [0.0; 2],
        }
    }
}

impl Processor for FxNode {
    #[inline]
    fn process(&mut self, ctx: &ProcessCtx, io: &mut NodeIo<'_>) {
        let n = io.block_size();
        let ins = io.inputs();
        let (l, r) = io.outputs().split_at_mut(n);
        for ((o, src), pk) in [&mut *l, &mut *r]
            .into_iter()
            .zip(self.source)
            .zip(self.send_peak.iter_mut())
        {
            match src {
                Some(i) if (i as usize) < ins.len() => {
                    o.copy_from_slice(ins.get(i as usize));
                    *pk = pk.max(crate::meters::abs_max(o));
                }
                _ => o.fill(0.0),
            }
        }
        self.effect.process(ctx, &mut StripAudio::stereo(l, r));
    }

    fn set_param(&mut self, msg: &ParamMsg) {
        match *msg {
            ParamMsg::Set {
                block: block::MIX,
                param,
                value,
            } => {
                if let Some(s) = self
                    .source
                    .get_mut(param.wrapping_sub(param::ROUTE) as usize)
                {
                    *s = route_value(value);
                }
            }
            ParamMsg::Set {
                block: block::FX_EFFECT,
                param,
                value,
            } => self.effect.set_param(param, value),
            ParamMsg::Model {
                block: block::FX_EFFECT,
                model,
            } => self.effect.set_model(model),
            ParamMsg::Commit => self.effect.commit(),
            _ => {}
        }
    }

    fn telemetry(&mut self, out: &mut TelemetryWriter<'_>) {
        // send levels (block 0 / 1 = L / R; folded into the slot's send cells by the meters)
        for (side, pk) in self.send_peak.iter_mut().enumerate() {
            if *pk > 0.0 {
                out.push(side as u8, crate::params::telemetry_kind::TAP_PEAK, *pk);
                *pk = 0.0;
            }
        }
        self.effect.telemetry(block::FX_EFFECT, out);
        if let Some(w) = out.own_fx_meter_words() {
            self.effect.fx_meters(&w);
        }
    }
}

/// `value < 0` (or not finite) = silence, else the input index.
fn route_value(v: f32) -> Option<u16> {
    (v.is_finite() && v >= 0.0 && v <= u16::MAX as f32).then_some(v as u16)
}

/// Graph processor for the output patch: output `j` copies input `routes[j]` (or silence).
/// Placeholder for X023's routing tables; [`param::ROUTE`] `+ j` re-patches output `j`.
pub struct OutputPatch {
    routes: Box<[Option<u16>]>,
}

impl OutputPatch {
    /// A patch with these routes (one per output).
    pub fn new(routes: impl Into<Box<[Option<u16>]>>) -> Self {
        Self {
            routes: routes.into(),
        }
    }

    /// Route of output `j`.
    pub fn route(&self, j: usize) -> Option<u16> {
        self.routes.get(j).copied().flatten()
    }
}

impl Processor for OutputPatch {
    #[inline]
    fn process(&mut self, _ctx: &ProcessCtx, io: &mut NodeIo<'_>) {
        let ins = io.inputs();
        for j in 0..io.num_outputs() {
            let o = io.output(j);
            match self.routes.get(j).copied().flatten() {
                Some(i) if (i as usize) < ins.len() => o.copy_from_slice(ins.get(i as usize)),
                _ => o.fill(0.0),
            }
        }
    }

    fn set_param(&mut self, msg: &ParamMsg) {
        if let ParamMsg::Set {
            block: block::MIX,
            param,
            value,
        } = *msg
        {
            if let Some(r) = self
                .routes
                .get_mut(param.wrapping_sub(param::ROUTE) as usize)
            {
                *r = route_value(value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GraphBuilder, Port};

    /// Multiplies by a gain set through parameter 0.
    struct Gain(f32);
    impl StripBlock for Gain {
        fn process(&mut self, _: &ProcessCtx, a: &mut StripAudio<'_>) {
            for c in 0..a.channels() {
                a.channel(c).iter_mut().for_each(|x| *x *= self.0);
            }
        }
        fn set_param(&mut self, i: u16, v: f32) {
            if i == 0 {
                self.0 = v;
            }
        }
    }

    /// Adds a constant set at build time (to observe slot order).
    struct Add(f32);
    impl StripBlock for Add {
        fn process(&mut self, _: &ProcessCtx, a: &mut StripAudio<'_>) {
            a.channel(0).iter_mut().for_each(|x| *x += self.0);
        }
    }

    fn mix(p: u16, value: f32) -> ParamMsg {
        ParamMsg::Set {
            block: block::MIX,
            param: p,
            value,
        }
    }

    #[test]
    fn block_numbers_round_trip() {
        for s in Slot::ALL {
            assert_eq!(block::to_slot(block::slot(s)), Some(s));
        }
        assert_eq!(block::to_slot(block::MIX), None);
        assert_eq!(block::to_slot(6), None);
    }

    fn run(node: StripNode, ext: &[f32], n_in: usize) -> (crate::Engine, crate::NodeId) {
        let mut g = GraphBuilder::new(4, 48_000.0, n_in as u32);
        let ins: Vec<Port> = (0..n_in).map(|i| Port::External(i as u32)).collect();
        let id = g
            .add_node("s", StripNode::outputs(node.is_stereo()), &ins, node)
            .unwrap();
        let mut e = crate::Engine::new(
            g.build().unwrap(),
            crate::EngineConfig {
                workers: 0,
                ..Default::default()
            },
        );
        for (i, &v) in ext.iter().enumerate() {
            e.external_mut(i).fill(v);
        }
        e.process_cycle();
        (e, id)
    }

    #[test]
    fn mono_strip_taps_and_params() {
        let chain = StripChain::new(|s| match s {
            Slot::Gate => Box::new(Gain(2.0)),
            Slot::Eq => Box::new(Add(1.0)),
            _ => Box::new(Bypass),
        });
        let node = StripNode::new(SendSum::new([(0, 1.0), (0, 0.5)]), chain, false);
        let (mut e, id) = run(node, &[1.0, 4.0], 2);
        // (1 + 0.5*4) * 2 (gate) + 1 (eq) = 7
        assert_eq!(e.port(Port::node(id, tap::IN)), &[3.0; 4]);
        assert_eq!(e.port(Port::node(id, tap::PRE_EQ)), &[6.0; 4]);
        assert_eq!(e.port(Port::node(id, tap::POST_EQ)), &[7.0; 4]);
        assert_eq!(e.port(Port::node(id, tap::PRE)), &[7.0; 4]);
        assert_eq!(e.port(Port::node(id, tap::POST)), &[7.0; 4]);
        assert_eq!(e.port(Port::node(id, tap::L)), &[7.0; 4]);

        let p = e.processor_mut(id);
        p.set_param(&mix(param::FADER, 0.5));
        p.set_param(&mix(param::PAN, 1.0));
        p.set_param(&mix(param::SEND + 1, 0.0));
        p.set_param(&mix(param::SEND + 2, 9.0)); // out of range: ignored
        p.set_param(&ParamMsg::Set {
            block: block::slot(Slot::Gate),
            param: 0,
            value: 3.0,
        });
        p.set_param(&ParamMsg::Set {
            block: 99,
            param: 0,
            value: 3.0,
        });
        p.set_param(&ParamMsg::Commit);
        e.process_cycle(); // gains ramp across this block
        e.process_cycle();
        // 1 * 3 + 1 = 4 pre; post 2; pan hard right: L 0, R 2
        assert_eq!(e.port(Port::node(id, tap::PRE)), &[4.0; 4]);
        assert_eq!(e.port(Port::node(id, tap::POST)), &[2.0; 4]);
        assert_eq!(e.port(Port::node(id, tap::L)), &[0.0; 4]);
        assert_eq!(e.port(Port::node(id, tap::R)), &[2.0; 4]);
        e.processor_mut(id).set_param(&mix(param::MUTE, 1.0));
        e.process_cycle();
        assert_eq!(e.port(Port::node(id, tap::POST)), &[1.5, 1.0, 0.5, 0.0]); // ramp
        e.process_cycle();
        assert_eq!(e.port(Port::node(id, tap::POST)), &[0.0; 4]);
        assert_eq!(e.port(Port::node(id, tap::PRE)), &[4.0; 4]);
    }

    #[test]
    fn stereo_strip_sums_by_destination() {
        let node = StripNode::new(
            SendSum::new([(0, 1.0), (1, 1.0), (0, 0.5), (1, 0.0)]),
            StripChain::bypass(),
            true,
        );
        let (e, id) = run(node, &[1.0, 2.0, 2.0, 9.0], 4);
        assert_eq!(e.port(Port::node(id, tap::stereo(tap::PRE, 0))), &[2.0; 4]);
        assert_eq!(e.port(Port::node(id, tap::stereo(tap::PRE, 1))), &[2.0; 4]);
        assert_eq!(e.port(Port::node(id, tap::stereo(tap::POST, 1))), &[2.0; 4]);
        // no active input -> silence
        let node = StripNode::new(SendSum::new([(0, 0.0)]), StripChain::bypass(), false);
        let (e, id) = run(node, &[5.0], 1);
        assert_eq!(e.port(Port::node(id, tap::PRE)), &[0.0; 4]);
    }

    #[test]
    fn chain_order_is_a_permutation() {
        let mut c = StripChain::new(|s| match s {
            Slot::Gate => Box::new(Gain(2.0)),
            Slot::Eq => Box::new(Add(1.0)),
            _ => Box::new(Bypass),
        });
        let ctx = ProcessCtx {
            cycle: 1,
            block_size: 2,
            sample_rate: 48_000.0,
        };
        let mut x = [1.0f32; 2];
        c.process(&ctx, &mut StripAudio::mono(&mut x));
        assert_eq!(x, [3.0; 2]); // gate then eq
        assert!(!c.set_order([Slot::Eq; SLOTS]));
        assert!(c.set_order([Slot::Eq, Slot::Input, Slot::Gate, Slot::Dyn, Slot::Insert]));
        let mut x = [1.0f32; 2];
        c.process(&ctx, &mut StripAudio::mono(&mut x));
        assert_eq!(x, [4.0; 2]); // eq then gate
        let old = c.replace(Slot::Eq, Box::new(Bypass));
        drop(old);
        assert_eq!(c.latency(), 0);
    }

    #[test]
    fn fx_and_output_patch_route() {
        let mut g = GraphBuilder::new(4, 48_000.0, 3);
        let ins = [Port::External(0), Port::External(1), Port::External(2)];
        let fx = g
            .add_node(
                "fx",
                2,
                &ins,
                FxNode::new([Some(0), None], Box::new(Gain(2.0))),
            )
            .unwrap();
        let out = g
            .add_node(
                "out",
                3,
                &[Port::node(fx, 0), Port::node(fx, 1), Port::External(2)],
                OutputPatch::new(vec![Some(2), Some(0), None]),
            )
            .unwrap();
        let mut e = crate::Engine::new(
            g.build().unwrap(),
            crate::EngineConfig {
                workers: 1,
                ..Default::default()
            },
        );
        for (i, v) in [1.0, 2.0, 3.0].into_iter().enumerate() {
            e.external_mut(i).fill(v);
        }
        e.process_cycle();
        assert_eq!(e.port(Port::node(fx, 0)), &[2.0; 4]);
        assert_eq!(e.port(Port::node(fx, 1)), &[0.0; 4]);
        assert_eq!(e.port(Port::node(out, 0)), &[3.0; 4]);
        assert_eq!(e.port(Port::node(out, 1)), &[2.0; 4]);
        assert_eq!(e.port(Port::node(out, 2)), &[0.0; 4]);
        e.processor_mut(fx).set_param(&mix(param::ROUTE + 1, 2.0));
        e.processor_mut(fx).set_param(&mix(param::ROUTE + 2, 0.0)); // ignored
        e.processor_mut(out).set_param(&mix(param::ROUTE + 2, 1.0));
        e.processor_mut(out).set_param(&mix(param::ROUTE, -1.0));
        e.processor_mut(out).set_param(&mix(param::ROUTE + 3, 0.0)); // ignored
        e.process_cycle();
        assert_eq!(e.port(Port::node(fx, 1)), &[6.0; 4]);
        assert_eq!(e.port(Port::node(out, 0)), &[0.0; 4]);
        assert_eq!(e.port(Port::node(out, 2)), &[6.0; 4]);
    }
}
