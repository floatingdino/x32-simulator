//! RT-side smoothing helpers and the model-slot host for parameter-driven blocks.
//!
//! Forked from wing-simulator wing-engine `params/strip.rs` @ 957b406: [`FaderGain`] unchanged;
//! [`ModelSlot`] / [`RtModel`] keep the preallocated-instances + crossfaded-swap + on/mix/gain
//! wrapper mechanism, without the WING-specific parts (side-chain key filter, dynamics crossover,
//! EQ mix law, latency alignment lines: X040 adds X32 FX latency handling). `ParamStrip` (the Wing
//! test host built from wing-blocks) is not forked; X035 assembles the X32 strip. [`BlockGain`] is
//! new: the per-block linear gain ramp used by the strip skeleton's fader/pan/sends.
//!
//! [`ModelSlot`] implements [`StripBlock`], so an FX node can host it directly: `Model { model }`
//! selects the instance for FX type number `model`, `Set { param: TARGET_BASE + pos }` goes to the
//! selected instance, `Set { param: 0 | 1 | 2 }` are the wrapper's on / mix % / gain dB.

use x32_dsp::gain::db_to_lin;
use x32_dsp::smooth::{LinearRamp, OnePoleSmoother};
use x32_model::FADER_MIN_DB;

use super::{telemetry::kind, TelemetryWriter, TARGET_BASE};
use crate::graph::ProcessCtx;
use crate::strip::{StripAudio, StripBlock};

// ---- fader ---------------------------------------------------------------------------------

/// Default fader/mute smoothing time constant.
pub const FADER_TAU_S: f64 = 0.005;

/// Fader + mute as one smoothed linear gain (one-pole on the linear gain, so a fade to -oo reaches
/// silence smoothly). The fader value is in dB (`-144` = -oo).
pub struct FaderGain {
    fdr_db: f32,
    mute: bool,
    g: OnePoleSmoother,
    fs: f64,
}

impl FaderGain {
    pub fn new(fs: f64) -> Self {
        Self {
            fdr_db: FADER_MIN_DB,
            mute: false,
            g: OnePoleSmoother::new(0.0, FADER_TAU_S, fs),
            fs,
        }
    }

    /// Smoothing time constant (0 = none; only for tests that need the unsmoothed baseline).
    pub fn set_smoothing(&mut self, tau_s: f64) {
        self.g.set_time(tau_s, self.fs);
    }

    pub fn set_fader_db(&mut self, db: f32) {
        self.fdr_db = db;
        self.update();
    }

    pub fn set_mute(&mut self, mute: bool) {
        self.mute = mute;
        self.update();
    }

    fn update(&mut self) {
        let t = if self.mute || self.fdr_db <= FADER_MIN_DB {
            0.0
        } else {
            db_to_lin(self.fdr_db)
        };
        self.g.set_target(t);
    }

    /// Target linear gain.
    pub fn target(&self) -> f32 {
        self.g.target()
    }

    /// Current (smoothed) linear gain.
    pub fn value(&self) -> f32 {
        self.g.value()
    }

    /// Jump to the target.
    pub fn reset(&mut self) {
        self.g.reset(self.g.target());
    }

    pub fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        if self.g.is_settled(1e-6) {
            let g = self.g.target();
            self.g.reset(g);
            if g == 1.0 {
                return;
            }
            for (a, b) in l.iter_mut().zip(r.iter_mut()) {
                *a *= g;
                *b *= g;
            }
            return;
        }
        for (a, b) in l.iter_mut().zip(r.iter_mut()) {
            let g = self.g.tick();
            *a *= g;
            *b *= g;
        }
    }

    /// Mono variant of [`FaderGain::process`].
    pub fn process_mono(&mut self, x: &mut [f32]) {
        if self.g.is_settled(1e-6) {
            let g = self.g.target();
            self.g.reset(g);
            if g != 1.0 {
                x.iter_mut().for_each(|a| *a *= g);
            }
            return;
        }
        for a in x {
            *a *= self.g.tick();
        }
    }
}

// ---- block gain ramp -------------------------------------------------------------------------

/// A gain set at block rate and ramped linearly across the next block (de-zippering for gains
/// that change only between cycles: fader, pan, send levels). After a change the first processed
/// block goes from the previous gain to the new one (sample `i` of `n` gets
/// `prev + (new - prev) * (i + 1) / n`), so the output has no step; unchanged gains cost one
/// compare.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlockGain {
    target: f32,
    applied: f32,
}

impl BlockGain {
    pub const fn new(g: f32) -> Self {
        Self {
            target: g,
            applied: g,
        }
    }

    /// The gain the next block ramps to.
    #[inline]
    pub fn set(&mut self, g: f32) {
        self.target = g;
    }

    #[inline]
    pub fn target(&self) -> f32 {
        self.target
    }

    /// Gain at the end of the last processed block.
    #[inline]
    pub fn applied(&self) -> f32 {
        self.applied
    }

    /// Whether the next block ramps.
    #[inline]
    pub fn is_ramping(&self) -> bool {
        self.target != self.applied
    }

    /// `(start, step)` for a block of `n` samples (`gain(i) = start + step * (i + 1)`), then marks
    /// the target as applied.
    #[inline]
    pub fn take_ramp(&mut self, n: usize) -> (f32, f32) {
        let a = self.applied;
        self.applied = self.target;
        (a, (self.target - a) / n.max(1) as f32)
    }

    /// Jump to the target.
    pub fn reset(&mut self) {
        self.applied = self.target;
    }

    /// Multiply `x` by the (ramped) gain.
    #[inline]
    pub fn process(&mut self, x: &mut [f32]) {
        if !self.is_ramping() {
            let g = self.target;
            if g != 1.0 {
                x.iter_mut().for_each(|a| *a *= g);
            }
            return;
        }
        let (a, d) = self.take_ramp(x.len());
        for (i, v) in x.iter_mut().enumerate() {
            *v *= a + d * (i + 1) as f32;
        }
    }
}

// ---- model slot ----------------------------------------------------------------------------

/// Model swap crossfade length.
pub const MODEL_XFADE_S: f64 = 0.005;
/// Slot on/off, mix and gain ramp length.
pub const SLOT_RAMP_S: f64 = 0.005;

/// Wrapper parameters of a [`ModelSlot`] (block-local params below [`TARGET_BASE`]).
pub mod wrapper {
    /// On (`!= 0`).
    pub const ON: u16 = 0;
    /// Dry/wet mix in % (0..100).
    pub const MIX: u16 = 1;
    /// Makeup gain in dB (-6..12).
    pub const GAIN: u16 = 2;
}

/// The interface a model implementation exposes to a [`ModelSlot`]; X040 / X041* FX models
/// implement it. Every method except construction runs on RT threads and must not allocate, lock
/// or block.
///
/// Parameter positions are 0-based (`/fx/N/par/01` = position 0), values are engineering units
/// as produced by the pipeline (floats in dB/Hz/ms/%, ints as numbers, numeric enums as their
/// number, other enums as their index).
pub trait RtModel: Send {
    /// Load the model's default parameters (called when the slot switches *to* this model; the
    /// pipeline follows with the store's values for every position).
    fn load_defaults(&mut self);
    /// Set parameter `pos` (accumulate; apply in [`RtModel::commit`]).
    fn set_param(&mut self, pos: u16, value: f32);
    /// Current value of parameter `pos` as last set (introspection/tests); `None` if unused.
    fn param(&self, _pos: u16) -> Option<f32> {
        None
    }
    /// Apply accumulated parameter changes (block rate, at most once per cycle).
    fn commit(&mut self);
    /// Clear signal state (filters, delay lines) before the model is faded in.
    fn reset(&mut self);
    /// Process a stereo block in place (`l.len() == r.len() <= max_block` given at construction).
    fn process(&mut self, l: &mut [f32], r: &mut [f32]);
    /// Gain reduction in dB (>= 0) for telemetry; 0 if not applicable.
    fn gain_reduction_db(&self) -> f32 {
        0.0
    }
    /// Processing latency in samples.
    fn latency(&self) -> usize {
        0
    }
}

/// Instance index meaning "no implementation: pass-through".
const BYPASS: u8 = u8::MAX;
/// Largest model index + 1 a slot can map (61 X32 FX types).
const MAX_MODELS: usize = 128;
/// Most preallocated instances per slot (the `dirty` bit set is a `u64`).
const MAX_INSTANCES: usize = 64;

/// A model-dependent slot (an FX slot, any block with switchable types): one preallocated
/// [`RtModel`] instance per model the slot can host, crossfaded swaps and smoothed wrapper
/// parameters (`out = dry * (1 - w) + w * gain * model(dry)`, `w = on * mix`). With `w = gain = 1`
/// settled and no swap running, the model output passes untouched.
///
/// Swap protocol (all RT-safe, no allocation): [`ModelSlot::select`] loads the incoming model's
/// defaults; if nothing is fading, the incoming instance is `reset` and crossfaded in linearly over
/// [`MODEL_XFADE_S`] (both paths process the same input, so outputs are correlated and an
/// equal-gain fade keeps the level). Selecting the fading-out model during a fade reverses it;
/// any other selection is applied when the running fade completes. Models without an instance
/// pass audio through.
pub struct ModelSlot {
    instances: Box<[Box<dyn RtModel>]>,
    /// Model index -> instance index (or BYPASS).
    index: [u8; MAX_MODELS],
    dirty: u64,
    wrapper_dirty: bool,
    logical: u8,
    logical_index: u16,
    cur: u8,
    prev: u8,
    fading: bool,
    xf_pos: u32,
    xf_len: u32,
    on: bool,
    mix_pct: f32,
    gain_db: f32,
    wet: LinearRamp,
    makeup: LinearRamp,
    idle: bool,
    max_block: usize,
    dry_l: Vec<f32>,
    dry_r: Vec<f32>,
    prev_l: Vec<f32>,
    prev_r: Vec<f32>,
    /// Right channel scratch for mono hosts.
    scratch: Vec<f32>,
}

impl ModelSlot {
    /// A slot for models `0..n_models`: `factory(model)` is called once per model and returns its
    /// preallocated instance, or `None` for pass-through. The wrapper starts on, 100 % wet, 0 dB.
    /// Allocates (control thread).
    pub fn new(
        n_models: usize,
        fs: f64,
        max_block: usize,
        mut factory: impl FnMut(u16) -> Option<Box<dyn RtModel>>,
    ) -> Self {
        let mut index = [BYPASS; MAX_MODELS];
        let mut instances: Vec<Box<dyn RtModel>> = Vec::new();
        for (m, ix) in index.iter_mut().enumerate().take(n_models) {
            if instances.len() >= MAX_INSTANCES {
                break;
            }
            if let Some(inst) = factory(m as u16) {
                *ix = instances.len() as u8;
                instances.push(inst);
            }
        }
        let n = max_block.max(1);
        let ramp = (SLOT_RAMP_S * fs).round() as u32;
        Self {
            instances: instances.into(),
            index,
            dirty: 0,
            wrapper_dirty: false,
            logical: BYPASS,
            logical_index: u16::MAX,
            cur: BYPASS,
            prev: BYPASS,
            fading: false,
            xf_pos: 0,
            xf_len: (MODEL_XFADE_S * fs).round() as u32,
            on: true,
            mix_pct: 100.0,
            gain_db: 0.0,
            wet: LinearRamp::new(1.0, ramp),
            makeup: LinearRamp::new(1.0, ramp),
            idle: false,
            max_block: n,
            dry_l: vec![0.0; n],
            dry_r: vec![0.0; n],
            prev_l: vec![0.0; n],
            prev_r: vec![0.0; n],
            scratch: vec![0.0; n],
        }
    }

    /// A slot for the X32 FX types (`Schema::fx_types`, 61 models).
    pub fn fx(
        fs: f64,
        max_block: usize,
        factory: impl FnMut(u16) -> Option<Box<dyn RtModel>>,
    ) -> Self {
        Self::new(
            x32_model::Schema::get().fx_types().len(),
            fs,
            max_block,
            factory,
        )
    }

    /// Commit pending changes and jump every ramp/fade to its target, clearing signal state
    /// (tests, offline rendering, scene start).
    pub fn settle(&mut self) {
        self.commit();
        self.wet.reset(self.wet_target());
        self.makeup.reset(db_to_lin(self.gain_db));
        self.fading = false;
        if self.logical != self.cur {
            self.prev = self.cur;
            self.cur = self.logical;
        }
        if let Some(m) = self.instances.get_mut(self.cur as usize) {
            m.reset();
        }
        self.idle = self.wet.value() == 0.0;
    }

    /// Whether a model is currently being run (on, or fading).
    pub fn is_running(&self) -> bool {
        !self.idle
    }

    /// Crossfade length in samples (0 = hard switch; tests use it for the click baseline).
    pub fn set_xfade_samples(&mut self, n: u32) {
        self.xf_len = n;
    }

    /// Number of preallocated model instances.
    pub fn num_instances(&self) -> usize {
        self.instances.len()
    }

    /// Model receiving parameters, if any was selected.
    pub fn model_index(&self) -> Option<u16> {
        (self.logical_index != u16::MAX).then_some(self.logical_index)
    }

    /// Instance receiving parameters.
    pub fn model(&self) -> Option<&dyn RtModel> {
        self.instances.get(self.logical as usize).map(|b| &**b)
    }

    /// Instance index of the audible model (the fade-in side while crossfading).
    pub fn audible_instance(&self) -> Option<usize> {
        (self.cur != BYPASS).then_some(self.cur as usize)
    }

    pub fn is_crossfading(&self) -> bool {
        self.fading
    }

    /// `(on, mix %, gain dB)`.
    pub fn wrapper(&self) -> (bool, f32, f32) {
        (self.on, self.mix_pct, self.gain_db)
    }

    /// Select model `index` (RT-safe).
    pub fn select(&mut self, index: u16) {
        let k = self.index.get(index as usize).copied().unwrap_or(BYPASS);
        self.logical_index = index;
        self.logical = k;
        if k != BYPASS {
            self.instances[k as usize].load_defaults();
            self.dirty |= 1 << k;
        }
        if self.fading {
            if k == self.prev {
                // reverse the running fade back to the previous model (no reset: it is audible)
                std::mem::swap(&mut self.cur, &mut self.prev);
                self.xf_pos = self.xf_len - self.xf_pos.min(self.xf_len);
            }
            // otherwise: picked up when the running fade completes
        } else if k != self.cur {
            self.start_fade(k);
        }
    }

    fn start_fade(&mut self, k: u8) {
        if let Some(m) = self.instances.get_mut(k as usize) {
            m.reset();
        }
        self.prev = self.cur;
        self.cur = k;
        if self.xf_len == 0 || self.idle {
            self.fading = false;
        } else {
            self.fading = true;
            self.xf_pos = 0;
        }
    }

    /// Set model target `pos` (0-based) of the model receiving parameters (RT-safe).
    pub fn set_target(&mut self, pos: u16, v: f32) {
        let k = self.logical;
        if k != BYPASS {
            self.instances[k as usize].set_param(pos, v);
            self.dirty |= 1 << k;
        }
    }

    /// Wrapper parameters ([`wrapper`]).
    pub fn set_wrapper(&mut self, param: u16, v: f32) {
        match param {
            wrapper::ON => self.on = v != 0.0,
            wrapper::MIX => self.mix_pct = v.clamp(0.0, 100.0),
            wrapper::GAIN => self.gain_db = v.clamp(-6.0, 12.0),
            _ => return,
        }
        self.wrapper_dirty = true;
    }

    fn wet_target(&self) -> f32 {
        if self.on {
            self.mix_pct * 0.01
        } else {
            0.0
        }
    }

    /// Apply accumulated parameter changes (block rate).
    pub fn commit(&mut self) {
        if self.wrapper_dirty {
            self.wrapper_dirty = false;
            let w = self.wet_target();
            if self.idle && w > 0.0 {
                // waking up: start from a clean state and fade in from dry
                if let Some(m) = self.instances.get_mut(self.cur as usize) {
                    m.reset();
                }
            }
            self.wet.set_target(w);
            self.makeup.set_target(db_to_lin(self.gain_db));
        }
        let mut d = self.dirty;
        while d != 0 {
            let k = d.trailing_zeros() as usize;
            d &= d - 1;
            self.instances[k].commit();
        }
        self.dirty = 0;
    }

    /// Gain reduction (dB, >= 0) of the audible model (0 while idle).
    pub fn gain_reduction_db(&self) -> f32 {
        if self.idle {
            return 0.0;
        }
        self.instances
            .get(self.cur as usize)
            .map_or(0.0, |m| m.gain_reduction_db())
    }

    /// Process a stereo block in place (RT-safe).
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let mut start = 0;
        while start < l.len() {
            let end = (start + self.max_block).min(l.len());
            self.process_chunk(&mut l[start..end], &mut r[start..end]);
            start = end;
        }
    }

    fn process_chunk(&mut self, l: &mut [f32], r: &mut [f32]) {
        let n = l.len();
        if !self.wet.is_ramping() && self.wet.value() == 0.0 {
            self.idle = true;
            self.fading = false; // inaudible: finish instantly
            if self.logical != self.cur {
                self.start_fade(self.logical);
            }
            return;
        }
        self.idle = false;
        let full = !self.fading
            && !self.wet.is_ramping()
            && self.wet.value() == 1.0
            && !self.makeup.is_ramping()
            && self.makeup.value() == 1.0;
        if !full {
            self.dry_l[..n].copy_from_slice(l);
            self.dry_r[..n].copy_from_slice(r);
        }
        if self.fading {
            self.prev_l[..n].copy_from_slice(l);
            self.prev_r[..n].copy_from_slice(r);
            if let Some(m) = self.instances.get_mut(self.prev as usize) {
                m.process(&mut self.prev_l[..n], &mut self.prev_r[..n]);
            }
        }
        if let Some(m) = self.instances.get_mut(self.cur as usize) {
            m.process(l, r);
        }
        if self.fading {
            let len = self.xf_len as f32;
            for i in 0..n {
                let g = ((self.xf_pos + i as u32) as f32 / len).min(1.0);
                l[i] = self.prev_l[i] + g * (l[i] - self.prev_l[i]);
                r[i] = self.prev_r[i] + g * (r[i] - self.prev_r[i]);
            }
            self.xf_pos += n as u32;
            if self.xf_pos >= self.xf_len {
                self.fading = false;
                if self.logical != self.cur {
                    self.start_fade(self.logical);
                }
            }
        }
        if !full {
            for i in 0..n {
                let w = self.wet.tick();
                let m = self.makeup.tick();
                l[i] = self.dry_l[i] + w * (m * l[i] - self.dry_l[i]);
                r[i] = self.dry_r[i] + w * (m * r[i] - self.dry_r[i]);
            }
        }
    }
}

impl StripBlock for ModelSlot {
    fn process(&mut self, _ctx: &ProcessCtx, audio: &mut StripAudio<'_>) {
        match audio.split() {
            (l, Some(r)) => ModelSlot::process(self, l, r),
            (l, None) => {
                // mono host: run the model on L only (R is scratch)
                let n = l.len().min(self.max_block);
                let mut start = 0;
                while start < l.len() {
                    let end = (start + n).min(l.len());
                    let m = end - start;
                    // R = copy of L in a preallocated scratch (take/restore: no allocation)
                    let mut scratch = std::mem::take(&mut self.scratch);
                    scratch[..m].copy_from_slice(&l[start..end]);
                    self.process_chunk(&mut l[start..end], &mut scratch[..m]);
                    self.scratch = scratch;
                    start = end;
                }
            }
        }
    }

    fn set_param(&mut self, param: u16, value: f32) {
        if param >= TARGET_BASE {
            self.set_target(param - TARGET_BASE, value);
        } else {
            self.set_wrapper(param, value);
        }
    }

    fn set_model(&mut self, model: u16) {
        self.select(model);
    }

    fn commit(&mut self) {
        ModelSlot::commit(self);
    }

    fn telemetry(&mut self, block: u8, out: &mut TelemetryWriter<'_>) {
        if !self.idle && self.cur != BYPASS {
            out.push(block, kind::GAIN_REDUCTION_DB, self.gain_reduction_db());
        }
    }

    fn latency(&self) -> usize {
        self.instances
            .get(self.cur as usize)
            .map_or(0, |m| m.latency())
    }

    fn reset(&mut self) {
        self.settle();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Constant-gain model with parameter 0 = gain.
    struct G {
        g: f32,
        pending: f32,
        def: f32,
    }
    impl RtModel for G {
        fn load_defaults(&mut self) {
            self.pending = self.def;
        }
        fn set_param(&mut self, pos: u16, v: f32) {
            if pos == 0 {
                self.pending = v;
            }
        }
        fn param(&self, pos: u16) -> Option<f32> {
            (pos == 0).then_some(self.pending)
        }
        fn commit(&mut self) {
            self.g = self.pending;
        }
        fn reset(&mut self) {}
        fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
            l.iter_mut().chain(r.iter_mut()).for_each(|x| *x *= self.g);
        }
    }

    fn slot() -> ModelSlot {
        ModelSlot::new(4, 48_000.0, 64, |m| {
            (m < 3).then(|| {
                Box::new(G {
                    g: 1.0,
                    pending: 1.0,
                    def: (m + 2) as f32,
                }) as Box<dyn RtModel>
            })
        })
    }

    fn run(s: &mut ModelSlot, blocks: usize) -> Vec<f32> {
        let mut out = Vec::new();
        for _ in 0..blocks {
            let (mut l, mut r) = ([1.0f32; 64], [1.0f32; 64]);
            s.process(&mut l, &mut r);
            out.extend_from_slice(&l);
        }
        out
    }

    #[test]
    fn swap_crossfades_without_steps() {
        let mut s = slot();
        assert_eq!(s.num_instances(), 3);
        s.select(0);
        s.commit();
        s.settle();
        assert_eq!(run(&mut s, 1), [2.0; 64]); // default of model 0
        s.select(1);
        s.set_param(TARGET_BASE, 6.0);
        StripBlock::commit(&mut s);
        let out = run(&mut s, 8);
        assert_eq!(*out.last().unwrap(), 6.0);
        let max_step = out
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        assert!(max_step < 4.0 / 200.0, "max step {max_step}"); // 240-sample linear fade
                                                                // model 3 has no instance: pass-through
        s.select(3);
        s.commit();
        assert_eq!(*run(&mut s, 8).last().unwrap(), 1.0);
        assert_eq!(s.model_index(), Some(3));
        // wrapper: off ramps to dry
        s.select(2);
        s.set_wrapper(wrapper::MIX, 50.0);
        s.commit();
        assert_eq!(*run(&mut s, 10).last().unwrap(), 0.5 + 0.5 * 4.0);
        s.set_param(wrapper::ON, 0.0);
        s.commit();
        assert_eq!(*run(&mut s, 10).last().unwrap(), 1.0);
        assert!(!s.is_running());
    }

    #[test]
    fn reverse_during_fade() {
        let mut s = slot();
        s.select(0);
        s.settle();
        s.select(1);
        s.commit();
        run(&mut s, 1);
        assert!(s.is_crossfading());
        s.select(0); // back while fading: reverses
        s.commit();
        let out = run(&mut s, 8);
        assert_eq!(*out.last().unwrap(), 2.0);
        let max_step = out
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max);
        assert!(max_step < 0.05);
    }

    #[test]
    fn fader_gain_and_block_gain_are_smooth() {
        let mut f = FaderGain::new(48_000.0);
        f.set_fader_db(0.0);
        f.reset();
        let (mut l, mut r) = ([1.0f32; 64], [1.0f32; 64]);
        f.process(&mut l, &mut r);
        assert_eq!(l, [1.0; 64]);
        f.set_mute(true);
        let mut y = Vec::new();
        for _ in 0..40 {
            let (mut l, mut r) = ([1.0f32; 64], [1.0f32; 64]);
            f.process(&mut l, &mut r);
            y.extend_from_slice(&l);
        }
        assert!(y.windows(2).all(|w| w[1] <= w[0] && w[0] - w[1] < 0.005));
        assert!(*y.last().unwrap() < 1e-3);
        let mut x = [1.0f32; 64];
        f.process_mono(&mut x);
        assert!(x[63] < 1e-3);

        let mut b = BlockGain::new(1.0);
        let mut x = [1.0f32; 4];
        b.process(&mut x);
        assert_eq!(x, [1.0; 4]);
        b.set(0.0);
        assert!(b.is_ramping());
        let mut x = [1.0f32; 4];
        b.process(&mut x);
        assert_eq!(x, [0.75, 0.5, 0.25, 0.0]);
        assert!(!b.is_ramping());
        let mut x = [1.0f32; 4];
        b.process(&mut x);
        assert_eq!(x, [0.0; 4]);
    }
}
