//! FX family F12 (X041l): amp and tube, `AMP` / `AMP2` (Stereo / Dual Guitar Amp, Tech 21
//! SansAmp PSA-1 style) and `DRV` / `DRV2` (Stereo / Dual Tube Stage).
//!
//! | type | positions (schema, 0-based) | built as | latency |
//! |---|---|---|---|
//! | `AMP` | 0 PreAmp, 1 Buzz, 2 Punch, 3 Crunch, 4 Drive, 5 Level, 6 Low, 7 High (all 0..10), 8 Cabinet OFF/ON | stereo [`GuitarAmp`] | [`AMP_LATENCY`] |
//! | `AMP2` | the 9 for A, then for B | dual, `HalfMap::Split(9)` | same |
//! | `DRV` | 0 Drive 0..100 %, 1 Even 0..50 %, 2 Odd 0..50 %, 3 Gain -12..+12 dB, 4 LoCut 20..200 Hz, 5 HiCut 4k..20k, 6 LoGain -12..+12 dB, 7 LoFreq 50..400 Hz, 8 HiGain -12..+12 dB, 9 HiFreq 1k..10k | stereo [`TubeStage`] | [`DRV_LATENCY`] |
//! | `DRV2` | the 10 for A, then for B | dual, `HalfMap::Split(10)` | same |
//!
//! Note: the schema (authoritative) orders AMP as `... Drive, Level, Low, High, Cabinet`; models.md
//! 8.12 lists Level after High.
//!
//! * [`guitar`]: AMP, forked from wing-simulator wing-blocks `models/fx_amp.rs` @ 957b406 (the
//!   `RACKAMP` voice: WING's RACK AMP has the identical knob set). Base-rate Buzz / Punch / Crunch
//!   pre-EQ, 4x oversampled two-stage asymmetric preamp + power stage (ADAA2 cubic curves), base-rate
//!   Low / High post-EQ, cabinet (6-biquad minimum-phase cascade, cross-faded on/off), Level.
//! * [`tube`]: DRV, new (models.md 8.12: no WING counterpart; built from the WING amp/enhancer
//!   blocks forked into `x32_dsp::shaper`). Base-rate Lo/Hi Cut band limit, 4x oversampled
//!   waveshaper whose even and odd harmonic generators are separate (Even only ever produces even
//!   harmonics, Odd only odd), ADAA1, base-rate Lo/Hi shelves, Gain, DC blocker.
//!
//! Both are mono-capable (`process_mono` runs one channel only), so the dual types' halves are the
//! stereo models built over `ParamBank::half`. Allocation only in the constructors (oversampler
//! buffers). Inferred voicings are marked \[I] in the submodule docs; hardware checks are listed in
//! the X041l task Log.

pub mod guitar;
pub mod tube;

pub use guitar::{GuitarAmp, AMP_LATENCY};
pub use tube::{TubeStage, DRV_LATENCY};

use core::f64::consts::PI;

use crate::fx::{Build, HalfMap, ModelEntry, ParamBank, TypeSpec};

/// Oversampling factor of the nonlinear sections.
pub const OS: usize = 4;
/// Internal processing chunk (base-rate samples); parameters are smoothed / designed per chunk.
pub const CHUNK: usize = 64;
/// Parameter smoothing time constant (s).
pub const SMOOTH_S: f64 = 0.02;
/// Input sanitising limit (|x| in FS); non-finite input samples become 0.
pub const IN_LIMIT: f32 = 16.0;
/// Threshold below which f64 filter states are flushed (denormal guard, per chunk).
const FLUSH: f64 = 1e-30;

#[inline]
fn db(x: f64) -> f64 {
    10f64.powf(x / 20.0)
}

/// First-order section `H(s) = g0 (1 + s/wz) / (1 + s/wp)` (or LP/HP), bilinear with per-corner
/// prewarp, f64 TDF-II. Forked from wing-blocks `fx_amp.rs`.
#[derive(Clone, Copy, Debug)]
pub struct Fo {
    b0: f64,
    b1: f64,
    a1: f64,
    z: f64,
}

impl Default for Fo {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Fo {
    pub const IDENTITY: Self = Self {
        b0: 1.0,
        b1: 0.0,
        a1: 0.0,
        z: 0.0,
    };

    #[inline]
    fn k(fs: f64, f: f64) -> f64 {
        (PI * f.clamp(1e-3, 0.49 * fs) / fs).tan()
    }

    /// First-order high-pass at `fc`.
    pub fn highpass(fs: f64, fc: f64) -> Self {
        let k = Self::k(fs, fc);
        let n = 1.0 / (1.0 + k);
        Self {
            b0: n,
            b1: -n,
            a1: (k - 1.0) * n,
            z: 0.0,
        }
    }

    /// Copy coefficients, keep state.
    #[inline]
    pub fn set(&mut self, o: Fo) {
        self.b0 = o.b0;
        self.b1 = o.b1;
        self.a1 = o.a1;
    }

    #[inline(always)]
    pub fn tick(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z;
        self.z = self.b1 * x - self.a1 * y;
        y
    }

    pub fn reset(&mut self) {
        self.z = 0.0;
    }

    #[inline]
    fn flush(&mut self) {
        if self.z.abs() < FLUSH {
            self.z = 0.0;
        }
    }
}

/// `n`-sample pure delay ring (`n <= N`), f64.
#[derive(Clone, Copy, Debug)]
struct Align<const N: usize> {
    buf: [f64; N],
    pos: usize,
}

impl<const N: usize> Default for Align<N> {
    fn default() -> Self {
        Self {
            buf: [0.0; N],
            pos: 0,
        }
    }
}

impl<const N: usize> Align<N> {
    /// Push `y`, return the sample from `len` (1..=N; 0 = no delay) pushes ago.
    #[inline(always)]
    fn tick(&mut self, y: f64, len: usize) -> f64 {
        if len == 0 {
            return y;
        }
        let o = self.buf[self.pos];
        self.buf[self.pos] = y;
        self.pos += 1;
        if self.pos >= len {
            self.pos = 0;
        }
        o
    }

    fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Post-reset onset ramp length (s): after `reset` the output fades in over this time, starting
/// when the first input sample leaves the oversampler (at the latency). Without it the model's
/// output would start with a step one latency after a type switch's fade-in began.
pub const ONSET_S: f64 = 0.005;

/// Post-reset onset ramp (see [`ONSET_S`]).
#[derive(Clone, Copy, Debug)]
struct Onset {
    pos: usize,
    lat: usize,
    len: usize,
}

impl Onset {
    fn new(fs: f64, lat: usize) -> Self {
        let len = ((ONSET_S * fs) as usize).max(1);
        Self {
            pos: lat + len,
            lat,
            len,
        }
    }

    fn reset(&mut self) {
        self.pos = 0;
    }

    #[inline(always)]
    fn active(&self) -> bool {
        self.pos < self.lat + self.len
    }

    /// Gain of sample `i` of the current chunk.
    #[inline(always)]
    fn gain(&self, i: usize) -> f64 {
        let p = self.pos + i;
        if p < self.lat {
            0.0
        } else {
            ((p - self.lat) as f64 / self.len as f64).min(1.0)
        }
    }

    fn advance(&mut self, n: usize) {
        self.pos = (self.pos + n).min(self.lat + self.len);
    }
}

/// Sanitise one input sample (non-finite -> 0, clamp to +-[`IN_LIMIT`]).
#[inline(always)]
fn sanitize(x: f32) -> f32 {
    if x.is_finite() {
        x.clamp(-IN_LIMIT, IN_LIMIT)
    } else {
        0.0
    }
}

fn spec(token: &str) -> &'static TypeSpec {
    TypeSpec::by_token(token).expect("amp family token")
}

/// Registry entry of `AMP` (Stereo Guitar Amp).
pub const AMP: ModelEntry = ModelEntry {
    token: "AMP",
    build: Build::Stereo(|fs, mb| Box::new(GuitarAmp::new(ParamBank::new(spec("AMP")), fs, mb))),
};

/// Registry entry of `AMP2` (Dual Guitar Amp).
pub const AMP2: ModelEntry = ModelEntry {
    token: "AMP2",
    build: Build::Dual {
        half: |fs, mb| Box::new(GuitarAmp::new(ParamBank::half(spec("AMP2")), fs, mb)),
        map: HalfMap::Split(guitar::NP as u16),
    },
};

/// Registry entry of `DRV` (Stereo Tube Stage).
pub const DRV: ModelEntry = ModelEntry {
    token: "DRV",
    build: Build::Stereo(|fs, mb| Box::new(TubeStage::new(ParamBank::new(spec("DRV")), fs, mb))),
};

/// Registry entry of `DRV2` (Dual Tube Stage).
pub const DRV2: ModelEntry = ModelEntry {
    token: "DRV2",
    build: Build::Dual {
        half: |fs, mb| Box::new(TubeStage::new(ParamBank::half(spec("DRV2")), fs, mb)),
        map: HalfMap::Split(tube::NP as u16),
    },
};
