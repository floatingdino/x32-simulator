//! X32 FX rack framework (X040): the [`FxModel`] trait every FX type implements, typed parameter
//! decoding from the schema ([`spec`]), the generic Dual / M-S wrappers ([`wrap`]), the model
//! registry with its latency bound ([`registry`]), the 8-slot rack with send/return and insert
//! routing ([`rack`]) and the generic per-type test harness ([`harness`]). The models themselves
//! live in [`crate::models`] (one module per family, X041a-l). How a family adds a type:
//! `docs/research/fx-framework.md`.
//!
//! Forked from wing-simulator @ 957b406: the model trait and registry ideas from wing-blocks
//! `model.rs` (catalogue-wide stubs, one preallocated instance per model, `max_latency`), the rack
//! from wing-engine `fx.rs` (shared slot cells mutated under the engine's phase discipline,
//! lowest-id claim ownership, inline inserts) and the swap mechanism from wing-engine
//! `params/strip.rs` `ModelSlot` (crossfaded, allocation-free type changes). X32-specific: 61 types
//! from `data/schema/x32.json`, slots 1-4 send/return or insert, 5-8 insert-only with their own
//! type list, per-half (`FXnL` / `FXnR`) insert ownership with dual halves on different strips.
//!
//! # Units and positions
//!
//! Parameter positions are 0-based (`/fx/N/par/01` = position 0). Values are engineering units
//! exactly as the x32-engine pipeline delivers them (`x32_engine::params::values::eng_value`):
//! floats in their unit (dB, Hz, ms, %), ints as numbers, enums whose tokens are all numbers as
//! that number, other enums as their index, ON/OFF as 0/1. [`spec::TypeSpec`] gives every type's
//! list (names, ranges, defaults, every step value).

pub mod harness;
pub mod pool;
pub mod rack;
pub mod registry;
pub mod spec;
pub mod wrap;

pub use pool::{ArenaStorage, SlotArena};
pub use rack::{FxInsert, FxRack, FxSlotBlock, SlotMode};
pub use registry::{Build, ModelEntry, Registry, Topology};
pub use spec::{ParamBank, ParamSpec, TypeSpec};
pub use wrap::{Dual, HalfMap, MidSide, Route};

/// Words an FX model may write per slot: [`x32_engine::meters::FX10_WORDS`] words of
/// `/meters/10` followed by [`x32_engine::meters::FX14_WORDS`] of `/meters/14`.
pub const METER_WORDS: usize = x32_engine::meters::FX10_WORDS + x32_engine::meters::FX14_WORDS;

/// Chunk size of the default [`FxModel::process_mono`].
const MONO_CHUNK: usize = 64;

/// One FX type's DSP. Constructed off the RT thread (by a [`ModelEntry`] builder with the sample
/// rate and the largest block it will see); every method runs on RT threads and must not allocate,
/// lock, make syscalls or log.
///
/// Topology: a *stereo* model processes `(l, r)` together (true stereo, linked, M/S). A *dual*
/// type is built as two independent half instances (A = left, B = right; [`Topology::Dual`]) that
/// the rack may run on two different strips at once, each through [`FxModel::process_mono`].
pub trait FxModel: Send {
    /// Load the type's default parameters (staged like [`FxModel::set_param`]). The rack calls it
    /// when the slot switches *to* this type; the pipeline then sends every position.
    fn load_defaults(&mut self);

    /// Stage parameter `pos` (0-based) in engineering units; unknown positions and non-finite
    /// values are ignored. Applied by [`FxModel::commit`].
    fn set_param(&mut self, pos: u16, value: f32);

    /// The staged value of `pos` (`None`: unused position). Must return exactly what was set
    /// (the harness's round trip).
    fn param(&self, pos: u16) -> Option<f32>;

    /// Apply the staged changes (block rate, at most once per cycle, between cycles). Audible
    /// changes must be smoothed by the model (no zipper noise).
    fn commit(&mut self);

    /// Clear signal state (delay lines, filters, envelopes) and settle smoothers to their
    /// targets. Called before the type is faded in.
    fn reset(&mut self);

    /// Process a stereo block in place (`l.len() == r.len() <=` the builder's `max_block`).
    fn process(&mut self, l: &mut [f32], r: &mut [f32]);

    /// Process one channel in place (a dual half on a mono strip). The default runs
    /// [`FxModel::process`] on `(x, copy of x)` in chunks and discards the right side; models
    /// override it to process one channel only.
    fn process_mono(&mut self, x: &mut [f32]) {
        let mut r = [0.0f32; MONO_CHUNK];
        for c in x.chunks_mut(MONO_CHUNK) {
            let r = &mut r[..c.len()];
            r.copy_from_slice(c);
            self.process(c, r);
        }
    }

    /// Current processing latency in samples (look-ahead, linear-phase sections).
    fn latency(&self) -> usize {
        0
    }

    /// Largest latency this model can report under any parameter set (the registry's bound;
    /// tests derive slot latency from it, never from a constant).
    fn max_latency(&self) -> usize {
        self.latency()
    }

    /// Gain reduction in dB (>= 0) for telemetry; 0 for non-dynamics types.
    fn gain_reduction_db(&self) -> f32 {
        0.0
    }

    /// Type-specific meter words in protocol units (levels / gains linear, 1.0 = 0 dBFS / no
    /// reduction): `out[..FX10_WORDS]` go to `/meters/10`, the rest to `/meters/14`. Returns how
    /// many were written (0: the rack writes the gain reduction into `/meters/10` word 0/1).
    fn meter_words(&self, out: &mut [f32]) -> usize {
        let _ = out;
        0
    }

    /// True for the pass-through placeholder of a type that is not emulated yet.
    fn is_stub(&self) -> bool {
        false
    }

    /// Samples of the slot's shared [`SlotArena`] this model can use instead of its own memory
    /// (0: none; see [`pool`]). Models with large buffers (reverbs, delays) report their
    /// [`ArenaStorage::len`].
    fn arena_len(&self) -> usize {
        0
    }

    /// Use `arena` (at least [`FxModel::arena_len`] samples) from now on. Control thread, once,
    /// right after construction.
    ///
    /// # Safety
    ///
    /// The caller guarantees that no two models sharing `arena` ever run (process, reset) at the
    /// same time: the rack attaches one arena per slot to the slot's stereo instances, of which
    /// only the running type is processed ([`pool`] docs).
    unsafe fn attach_arena(&mut self, arena: SlotArena) {
        let _ = arena;
    }
}

/// Pass-through placeholder for every type a family task has not implemented yet: stores its
/// parameters (so scenes, the round trip and the harness work) and passes audio unchanged.
pub struct StubModel {
    params: ParamBank,
}

impl StubModel {
    /// A stub for FX type number `t` (`Schema::fx_types` index).
    pub fn new(t: u16) -> Self {
        Self {
            params: ParamBank::new(TypeSpec::by_number(t).expect("FX type number")),
        }
    }

    /// A stub for one half of dual type `t` (the half's positions are `0..npar/2`).
    pub fn half(t: u16) -> Self {
        let spec = TypeSpec::by_number(t).expect("FX type number");
        Self {
            params: ParamBank::half(spec),
        }
    }
}

impl FxModel for StubModel {
    fn load_defaults(&mut self) {
        self.params.load_defaults();
    }
    fn set_param(&mut self, pos: u16, value: f32) {
        self.params.set(pos, value);
    }
    fn param(&self, pos: u16) -> Option<f32> {
        self.params.param(pos)
    }
    fn commit(&mut self) {
        self.params.take_dirty();
    }
    fn reset(&mut self) {}
    fn process(&mut self, _l: &mut [f32], _r: &mut [f32]) {}
    fn process_mono(&mut self, _x: &mut [f32]) {}
    fn is_stub(&self) -> bool {
        true
    }
}

/// Linear 0..1 fade (dry <-> wet for inserts, silence <-> wet for send effects) over a fixed
/// number of samples. RT-safe.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Fade {
    v: f32,
    target: f32,
    step: f32,
}

impl Fade {
    pub(crate) fn new(len: usize) -> Self {
        Self {
            v: 0.0,
            target: 0.0,
            step: 1.0 / len.max(1) as f32,
        }
    }

    pub(crate) fn set(&mut self, on: bool) {
        self.target = on as u8 as f32;
    }

    pub(crate) fn jump(&mut self, on: bool) {
        self.set(on);
        self.v = self.target;
    }

    pub(crate) fn value(&self) -> f32 {
        self.v
    }

    /// Fully dry and staying there: the model need not run.
    pub(crate) fn idle(&self) -> bool {
        self.v == 0.0 && self.target == 0.0
    }

    /// Fully wet and staying there.
    pub(crate) fn full(&self) -> bool {
        self.v == 1.0 && self.target == 1.0
    }

    #[inline]
    fn tick(&mut self) -> f32 {
        if self.v < self.target {
            self.v = (self.v + self.step).min(self.target);
        } else if self.v > self.target {
            self.v = (self.v - self.step).max(self.target);
        }
        self.v
    }

    /// `wet[i] = dry[i] + w (wet[i] - dry[i])`, `w` advancing per sample.
    #[inline]
    pub(crate) fn mix(&mut self, dry: &[f32], wet: &mut [f32]) {
        for (y, &d) in wet.iter_mut().zip(dry) {
            let w = self.tick();
            *y = d + w * (*y - d);
        }
    }

    /// `wet[i] *= w` (fade against silence).
    #[inline]
    pub(crate) fn gate(&mut self, wet: &mut [f32]) {
        for y in wet {
            *y *= self.tick();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stub_stores_params_and_passes_audio() {
        let geq = TypeSpec::by_token("GEQ").unwrap();
        let mut s = StubModel::new(geq.number);
        s.load_defaults();
        assert_eq!(s.param(0), Some(0.0));
        s.set_param(3, 4.5);
        s.commit();
        assert_eq!(s.param(3), Some(4.5));
        assert_eq!(s.param(40), None);
        let (mut l, mut r) = ([0.5f32; 8], [-0.25f32; 8]);
        s.process(&mut l, &mut r);
        assert_eq!((l, r), ([0.5; 8], [-0.25; 8]));
        assert!(s.is_stub());
    }

    #[test]
    fn fade_ramps_linearly() {
        let mut f = Fade::new(4);
        assert!(f.idle());
        f.set(true);
        let dry = [0.0f32; 6];
        let mut wet = [1.0f32; 6];
        f.mix(&dry, &mut wet);
        assert_eq!(wet, [0.25, 0.5, 0.75, 1.0, 1.0, 1.0]);
        assert!(f.full());
        f.set(false);
        let mut y = [2.0f32; 2];
        f.gate(&mut y);
        assert_eq!(y, [1.5, 1.0]);
    }
}
