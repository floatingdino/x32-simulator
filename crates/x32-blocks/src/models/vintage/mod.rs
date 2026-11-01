//! FX family F3 (X041c): the vintage reverbs `VREV` (EMT 250) and `VRM` (Quantec QRS) and the shaped
//! reverbs `GATE` (gated / non-linear) and `RVRS` (reverse). Wet output only, stereo, FX 1-4 (like every X32
//! reverb: no Mix control, the slot runs as a send or a 100 % wet insert).
//!
//! | type | engine | file | positions (schema, 0-based) |
//! |---|---|---|---|
//! | `VREV` | [`VintageReverb`] on an 8-line [`ReverbCore`] | [`vrev`] | PreDelay Decay Mod Vintage Output Level LoCut HiCut LoMult HiMult |
//! | `VRM` | [`VintageReverb`] on a 16-line [`ReverbCore`] | [`vrm`] | RevDelay Decay Size Density ERLevel Level LoMult HiMult LoCut HiCut ERLeft ERRight Freeze |
//! | `GATE` | [`shaped::Shaped`] (tapped delay line) | [`shaped`] | PreDelay Decay Attack Density Spread Level LoCut HiSvFreq HiSvGain Diffusion |
//! | `RVRS` | [`shaped::Shaped`] | [`shaped`] | PreDelay Decay Rise Diffusion Spread Level LoCut HiSvFreq HiSvGain |
//!
//! `VREV` / `VRM` are forked from wing-simulator wing-blocks `models/fx_reverb/vintage.rs` @ 957b406 (WING
//! V-REV / V-ROOM: the WING docs call them "X32 Vintage Reverb / Room", the same parameter sets apart from
//! ranges, docs/research/wing-reuse.md 5): the [`VintageReverb`] wrapper (band-limit of the low-sample-rate
//! unit, transformer, freeze input mute) around the X041b reverb core ([`crate::models::reverb::core`],
//! whose T05V extensions — HF-ratio override, rear output taps — exist for exactly these two). X32 changes
//! are listed in [`vrev`] / [`vrm`].
//!
//! `GATE` / `RVRS` are adapted from WING `GATED` / `REVERSE` (`special.rs` @ 957b406) but **not** forked: the
//! WING models gate an FDN with a level trigger (and capture/reverse windows for REVERSE), which makes the
//! result depend on a threshold and cuts sustained material after one hold time. The hardware references
//! (AMS RMX16 Nonlin / Reverse, Lexicon 224 / 480L non-linear and reverse programs) are *linear* effects: a
//! dense, diffused tap pattern whose gain envelope is fixed (flat-then-cut, or rising-then-cut). [`shaped`]
//! implements that directly: every input event, at any level, produces the envelope; overlapping events
//! superimpose. See its module docs for the mappings (all \[I]: no X32 measurement yet, X062 records IRs).
//!
//! Memory: every buffer is allocated at construction. The large ones (FDN lines / pre-delay rings, the
//! shaped reverbs' tap ring) live in an [`crate::fx::ArenaStorage`] so a rack slot shares one
//! [`SlotArena`] between its reverb types (docs/research/fx-framework.md 6); the largest X041c need is
//! below X041b's (tests).
//!
//! Owner: X041c.

pub mod shaped;
pub mod vrev;
pub mod vrm;

use x32_dsp::svf::{Svf, SvfMode};

use crate::fx::{Build, FxModel, ModelEntry, ParamBank, SlotArena, TypeSpec};
use crate::models::reverb::core::{Character, CoreParams, ReverbCore};

/// Ramp time of the wrapper gains (input mute, transformer, band-limit and noise switches), s.
pub const SWITCH_S: f32 = 0.02;
/// Transformer drive (`tanh(D x) / D`: unity small-signal gain, soft saturation).
pub const XFORMER_DRIVE: f32 = 1.8;
/// Noise floor of a `Vintage` ON `VREV` (dBFS RMS, white, at the output) \[I].
pub const NOISE_DBFS: f32 = -84.0;

/// Linear per-sample ramp to a target that lands exactly on it (so an "off" stage is exactly off).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Ramp {
    cur: f32,
    tgt: f32,
    step: f32,
}

impl Ramp {
    pub(crate) fn new(v: f32, step: f32) -> Self {
        Self {
            cur: v,
            tgt: v,
            step,
        }
    }

    pub(crate) fn set(&mut self, t: f32) {
        self.tgt = t;
    }

    pub(crate) fn snap(&mut self) {
        self.cur = self.tgt;
    }

    /// Non-zero now or soon.
    pub(crate) fn active(&self) -> bool {
        self.cur != 0.0 || self.tgt != 0.0
    }

    #[inline(always)]
    pub(crate) fn tick(&mut self) -> f32 {
        if self.cur != self.tgt {
            let d = self.tgt - self.cur;
            if d.abs() <= self.step {
                self.cur = self.tgt;
            } else {
                self.cur += self.step.copysign(d);
            }
        }
        self.cur
    }
}

/// Wrapper-level parameters a vintage type maps its staged values to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VintageParams {
    pub core: CoreParams,
    /// Input gain into the reverb (0 = frozen).
    pub input: f32,
    /// Input transformer amount 0..1.
    pub xformer: f32,
    /// Band-limit of the emulated unit 0..1 (crossfade unfiltered -> band-limited input).
    pub band_limit: f32,
    /// Output noise floor amount 0..1 (x [`NOISE_DBFS`]).
    pub noise: f32,
}

/// Static description of one vintage type.
pub struct VintageSpec {
    /// Schema token.
    pub token: &'static str,
    pub character: Character,
    /// Audio bandwidth of the emulated low-sample-rate unit (Hz): the input band-limit and the ceiling of
    /// the HI CUT while `band_limit` is on.
    pub bandwidth_hz: f32,
    pub map: fn(&ParamBank) -> VintageParams,
}

/// A vintage reverb on an `N`-line core:
///
/// ```text
///  in -> input transformer (xformer) -> 4th-order Butterworth LP @ bandwidth (band_limit crossfade)
///     -> x input gain (freeze mute) -> ReverbCore (pre-delay, ER, reflections, FDN, LO/HI CUT, Level)
///     -> + noise floor -> wet
/// ```
pub struct VintageReverb<const N: usize> {
    spec: &'static VintageSpec,
    params: ParamBank,
    core: ReverbCore<N>,
    vp: VintageParams,
    /// 4th-order Butterworth band-limit (two SVF sections) per channel.
    bw: [[Svf; 2]; 2],
    in_g: Ramp,
    xf: Ramp,
    bl: Ramp,
    nz: Ramp,
    noise_amp: f32,
    rng: u32,
}

impl<const N: usize> VintageReverb<N> {
    /// The type of `spec` at `fs`, defaults applied. Allocates (control thread).
    pub fn new(spec: &'static VintageSpec, fs: f64) -> Self {
        let ts = TypeSpec::by_token(spec.token).expect("vintage type in the schema");
        let params = ParamBank::new(ts);
        let vp = (spec.map)(&params);
        let f = (spec.bandwidth_hz as f64).min(0.45 * fs);
        // Butterworth 4th order: Q = 1/(2 cos(pi/8)), 1/(2 cos(3 pi/8))
        let sec = |q| Svf::new(SvfMode::Lowpass, fs, f, q, 0.0);
        let step = 1.0 / (SWITCH_S * fs as f32);
        let mut r = Self {
            spec,
            params,
            core: ReverbCore::new(spec.character, fs),
            vp,
            bw: [[sec(0.541_196), sec(1.306_563)]; 2],
            in_g: Ramp::new(1.0, step),
            xf: Ramp::new(0.0, step),
            bl: Ramp::new(0.0, step),
            nz: Ramp::new(0.0, step),
            noise_amp: 10f32.powf(NOISE_DBFS / 20.0) * 3f32.sqrt(),
            rng: 1,
        };
        r.apply();
        r.reset();
        r
    }

    /// Mapped parameters of the staged values.
    pub fn vintage_params(&self) -> VintageParams {
        (self.spec.map)(&self.params)
    }

    pub fn core(&self) -> &ReverbCore<N> {
        &self.core
    }

    pub fn core_mut(&mut self) -> &mut ReverbCore<N> {
        &mut self.core
    }

    fn apply(&mut self) {
        let mut vp = (self.spec.map)(&self.params);
        if vp.band_limit > 0.5 {
            vp.core.hc_hz = vp.core.hc_hz.min(self.spec.bandwidth_hz);
        }
        self.vp = vp;
        self.core.set_params(&vp.core);
        self.in_g.set(vp.input);
        self.xf.set(vp.xformer);
        self.bl.set(vp.band_limit);
        self.nz.set(vp.noise);
    }
}

#[inline(always)]
fn xformer(x: f32) -> f32 {
    (XFORMER_DRIVE * x).tanh() * (1.0 / XFORMER_DRIVE)
}

impl<const N: usize> FxModel for VintageReverb<N> {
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
        if self.params.take_dirty() != 0 {
            self.apply();
        }
    }

    fn reset(&mut self) {
        for side in &mut self.bw {
            for s in side.iter_mut() {
                s.reset();
            }
        }
        self.core.reset();
        for r in [&mut self.in_g, &mut self.xf, &mut self.bl, &mut self.nz] {
            r.snap();
        }
        self.rng = 1;
    }

    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let len = left.len().min(right.len());
        let (left, right) = (&mut left[..len], &mut right[..len]);
        // ---- input stage (in place): transformer, band-limit, input gain
        let xf_on = self.xf.active();
        let bl_on = self.bl.active();
        for n in 0..len {
            let (mut l, mut r) = (left[n], right[n]);
            if xf_on {
                let x = self.xf.tick();
                l += x * (xformer(l) - l);
                r += x * (xformer(r) - r);
            }
            if bl_on {
                let b = self.bl.tick();
                let [[l0, l1], [r0, r1]] = &mut self.bw;
                let (fl, fr) = (l1.process(l0.process(l)), r1.process(r0.process(r)));
                l += b * (fl - l);
                r += b * (fr - r);
            }
            let g = self.in_g.tick();
            left[n] = g * l;
            right[n] = g * r;
        }
        // ---- core: dry -> wet
        self.core.process(left, right);
        // ---- noise floor
        if self.nz.active() {
            for n in 0..len {
                let a = self.nz.tick() * self.noise_amp;
                for x in [&mut left[n], &mut right[n]] {
                    self.rng = self.rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let u = (self.rng >> 8) as f32 * (2.0 / (1u32 << 24) as f32) - 1.0;
                    *x += a * u;
                }
            }
        }
        for side in &mut self.bw {
            for s in side.iter_mut() {
                s.flush_denormals();
            }
        }
    }

    fn arena_len(&self) -> usize {
        self.core.arena_len()
    }

    unsafe fn attach_arena(&mut self, arena: SlotArena) {
        // SAFETY: forwarded contract (one user of the arena at a time).
        unsafe { self.core.attach_arena(arena) }
    }
}

/// Registry entry of `VREV` (8 lines).
pub const VREV: ModelEntry = ModelEntry {
    token: "VREV",
    build: Build::Stereo(|fs, _| Box::new(VintageReverb::<8>::new(&vrev::SPEC, fs))),
};
/// Registry entry of `VRM` (16 lines).
pub const VRM: ModelEntry = ModelEntry {
    token: "VRM",
    build: Build::Stereo(|fs, _| Box::new(VintageReverb::<16>::new(&vrm::SPEC, fs))),
};
/// Registry entry of `GATE`.
pub const GATE: ModelEntry = ModelEntry {
    token: "GATE",
    build: Build::Stereo(|fs, _| Box::new(shaped::Shaped::new(&shaped::GATE_SPEC, fs))),
};
/// Registry entry of `RVRS`.
pub const RVRS: ModelEntry = ModelEntry {
    token: "RVRS",
    build: Build::Stereo(|fs, _| Box::new(shaped::Shaped::new(&shaped::RVRS_SPEC, fs))),
};

/// The four types of this family, by token.
pub const TOKENS: [&str; 4] = ["VREV", "VRM", "GATE", "RVRS"];
