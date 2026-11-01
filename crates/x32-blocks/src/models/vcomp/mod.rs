//! FX family F10 (X041j): the vintage compressors `FAC` / `FAC1M` / `FAC2` (Fair Compressor,
//! Fairchild 670), `LEC` / `LEC2` (Leisure Compressor, Teletronix LA-2A) and `ULC` / `ULC2` (Ultimo
//! Compressor, UREI 1176LN).
//!
//! Forked from wing-simulator wing-blocks @ 957b406: `models/comp_opto.rs` (`F670`, `LA`: feedback
//! vari-mu / opto levelers, cascade ballistics, ADAA tube stage) and `models/comp_fet.rs` (`76LA`:
//! 2x oversampled FET compressor with a 16x control path). The X32 knob scales are re-derived per
//! type (each module documents its laws and what is \[H] hypothesis vs measured X32 behaviour).
//!
//! | type | positions (schema) | built as |
//! |---|---|---|
//! | `FAC` | On, InGain -20..0 dB, Thresh 0..10, Time 1..6, DCBias 0..100 %, OutGain -18..+6 dB, Balance -100..100 % | stereo-linked [`fair::Fair`] |
//! | `FAC1M` | On, then the six M parameters, then the six S parameters | [`Fac1m`]: generic [`MidSide`] of two one-channel `Fair` halves (Lat/Vert) |
//! | `FAC2` | the 7 for A, then for B | dual, `HalfMap::Split(7)` |
//! | `LEC` | On, Gain 0..100, PeakRed 0..100, Mode COMP/LIM, OutGain -18..+6 dB | stereo-linked [`leisure::Leisure`] |
//! | `LEC2` | the 5 for A, then for B | dual, `HalfMap::Split(5)` |
//! | `ULC` | On, InGain -48..0 dB, OutGain -48..0 dB, Attack 1..7, Release 1..7, Ratio 4/8/12/20/ALL | stereo-linked [`ultimo::Ultimo`], 2x oversampled |
//! | `ULC2` | the 6 for A, then for B | dual, `HalfMap::Split(6)` |
//!
//! Common shell ([`Shell`]): position 0 (`On`) is handled here. `On = OFF` fades the processed
//! signal out over [`ON_FADE_S`] and then passes audio bit-exact with zero latency (the model is not
//! run); switching on resets the model's signal state and fades it in. Every other position is
//! staged in a [`ParamBank`] and applied by the model on `commit` (gains smoothed inside the model,
//! thresholds / times act through the ballistics as on the hardware).
//!
//! Telemetry: [`FxModel::gain_reduction_db`] is the applied gain reduction (linked: one value for
//! both sides); [`FxModel::meter_words`] writes the GR as gains (1.0 = none) into `/meters/10`
//! words 0/1 (a half writes both words, so a dual / M-S type shows A in words 0-1 and B in 2-3
//! through `dual_meter_words`) [L: the X32 per-type meter layout is unknown, protocol.md 12.6].
//!
//! Latency: `FAC` / `LEC` 0; `ULC` [`ultimo::LATENCY`] samples while on (2x oversampler + control
//! path alignment), 0 when off; `max_latency` reports the on value (registry bound).

pub mod fair;
pub mod leisure;
pub mod ultimo;

use x32_dsp::gain::db_to_lin;

use crate::fx::{Build, FxModel, HalfMap, MidSide, ModelEntry, ParamBank, Route, TypeSpec};

/// On / off fade time (s).
pub const ON_FADE_S: f64 = 0.010;

/// A compressor core behind the [`Shell`]: everything except `On`.
pub trait Core: Send {
    /// Apply the staged parameters (positions as in the bank; position 0 is `On`).
    fn apply(&mut self, p: &ParamBank);
    /// Clear signal state, settle smoothers.
    fn reset(&mut self);
    /// Process in place; `r = None`: one channel. `l.len() <= max_block`.
    fn process(&mut self, l: &mut [f32], r: Option<&mut [f32]>);
    /// Processing latency (samples).
    fn latency(&self) -> usize {
        0
    }
    /// Applied gain reduction (dB, >= 0).
    fn gr_db(&self) -> f32;
}

/// `On` switch, fades and bypass around a [`Core`] (module docs).
pub struct Shell<C: Core> {
    params: ParamBank,
    core: C,
    stereo: bool,
    max_block: usize,
    on: bool,
    wet: f32,
    step: f32,
    stale: bool,
    dry: [Vec<f32>; 2],
}

impl<C: Core> Shell<C> {
    /// `core` with parameter bank `params` (position 0 = `On`); `stereo` false for a dual half or
    /// an M/S half (one channel: `process` uses only the left buffer). Allocates.
    pub fn new(params: ParamBank, core: C, stereo: bool, fs: f64, max_block: usize) -> Self {
        let mb = max_block.max(1);
        let mut s = Self {
            params,
            core,
            stereo,
            max_block: mb,
            on: true,
            wet: 1.0,
            step: (1.0 / (ON_FADE_S * fs)).min(1.0) as f32,
            stale: false,
            dry: [vec![0.0; mb], vec![0.0; mb]],
        };
        s.commit();
        s.reset();
        s
    }

    /// The core (analysis hooks in tests).
    pub fn core(&self) -> &C {
        &self.core
    }

    /// The core, mutable.
    pub fn core_mut(&mut self) -> &mut C {
        &mut self.core
    }

    /// Whether the model currently runs (on, or fading out).
    pub fn active(&self) -> bool {
        self.on || self.wet > 0.0
    }

    fn chunk(&mut self, l: &mut [f32], r: Option<&mut [f32]>) {
        if !self.on && self.wet == 0.0 {
            self.stale = true;
            return;
        }
        if self.stale {
            self.core.reset();
            self.stale = false;
        }
        let target = if self.on { 1.0 } else { 0.0 };
        let ramp = self.wet != target;
        let n = l.len();
        if !ramp {
            self.core.process(l, r);
            return;
        }
        self.dry[0][..n].copy_from_slice(l);
        if let Some(r) = r.as_deref() {
            self.dry[1][..n].copy_from_slice(r);
        }
        let has_r = r.is_some();
        let mut r = r;
        self.core.process(l, r.as_deref_mut());
        let (w0, step) = (self.wet, self.step);
        let tick = |w: f32| {
            if w < target {
                (w + step).min(target)
            } else {
                (w - step).max(target)
            }
        };
        let mut w = w0;
        for (y, &d) in l.iter_mut().zip(&self.dry[0][..n]) {
            w = tick(w);
            *y = d + w * (*y - d);
        }
        if has_r {
            let mut w = w0;
            if let Some(r) = r {
                for (y, &d) in r.iter_mut().zip(&self.dry[1][..n]) {
                    w = tick(w);
                    *y = d + w * (*y - d);
                }
            }
        }
        self.wet = w;
    }
}

impl<C: Core> FxModel for Shell<C> {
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
            self.on = self.params.on(0);
            self.core.apply(&self.params);
        }
    }
    fn reset(&mut self) {
        self.core.reset();
        self.wet = if self.on { 1.0 } else { 0.0 };
        self.stale = false;
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        if !self.stereo {
            self.process_mono(l);
            return;
        }
        let mb = self.max_block;
        let n = l.len().min(r.len());
        let mut i = 0;
        while i < n {
            let e = (i + mb).min(n);
            self.chunk(&mut l[i..e], Some(&mut r[i..e]));
            i = e;
        }
    }
    fn process_mono(&mut self, x: &mut [f32]) {
        let mb = self.max_block;
        for c in x.chunks_mut(mb) {
            self.chunk(c, None);
        }
    }
    fn latency(&self) -> usize {
        if self.active() {
            self.core.latency()
        } else {
            0
        }
    }
    fn max_latency(&self) -> usize {
        self.core.latency()
    }
    fn gain_reduction_db(&self) -> f32 {
        if self.active() {
            self.core.gr_db().max(0.0)
        } else {
            0.0
        }
    }
    fn meter_words(&self, out: &mut [f32]) -> usize {
        if out.len() < 2 {
            return 0;
        }
        let g = db_to_lin(-self.gain_reduction_db());
        out[0] = g;
        out[1] = g;
        2
    }
}

/// `FAC1M` (M/S Fair Compressor, the 670's lateral / vertical mode): the generic [`MidSide`]
/// wrapper (`M = (L+R)/2` -> half A, `S = (L-R)/2` -> half B, `L = M+S`, `R = M-S`) around two
/// one-channel [`fair::Fair`] halves sharing `On`. Once `On = OFF` has faded the halves out, the
/// whole M/S matrix is bypassed so the type is bit-exact dry (the matrix itself rounds).
pub struct Fac1m {
    ms: MidSide,
    on: bool,
    /// Samples the halves still need to finish fading out after `On = OFF`.
    off_left: usize,
    fade_len: usize,
}

/// `FAC1M` position routing: `On` to both halves, `...M` to A, `...S` to B (half positions are
/// `FAC`'s).
pub const FAC1M_MAP: [Route; 13] = [
    Route::Both(0),
    Route::A(1),
    Route::A(2),
    Route::A(3),
    Route::A(4),
    Route::A(5),
    Route::A(6),
    Route::B(1),
    Route::B(2),
    Route::B(3),
    Route::B(4),
    Route::B(5),
    Route::B(6),
];

impl Fac1m {
    /// Built at `fs` for blocks up to `max_block`. Allocates.
    pub fn new(fs: f64, max_block: usize) -> Self {
        let spec = TypeSpec::by_token("FAC1M").expect("FAC1M");
        let half = || -> Box<dyn FxModel> { Box::new(fair::half("FAC", fs, max_block)) };
        let fade_len = (ON_FADE_S * fs).ceil() as usize + 1;
        let mut m = Self {
            ms: MidSide::new(spec, half(), half(), HalfMap::Table(&FAC1M_MAP)),
            on: true,
            off_left: fade_len,
            fade_len,
        };
        m.commit();
        m
    }

    fn bypassed(&self) -> bool {
        !self.on && self.off_left == 0
    }
}

impl FxModel for Fac1m {
    fn load_defaults(&mut self) {
        self.ms.load_defaults();
    }
    fn set_param(&mut self, pos: u16, value: f32) {
        self.ms.set_param(pos, value);
    }
    fn param(&self, pos: u16) -> Option<f32> {
        self.ms.param(pos)
    }
    fn commit(&mut self) {
        self.ms.commit();
        let on = self.ms.param(0).is_some_and(|v| v != 0.0);
        if on {
            self.off_left = self.fade_len;
        }
        self.on = on;
    }
    fn reset(&mut self) {
        self.ms.reset();
        self.off_left = if self.on { self.fade_len } else { 0 };
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        if self.bypassed() {
            return;
        }
        self.ms.process(l, r);
        if !self.on {
            self.off_left = self.off_left.saturating_sub(l.len());
        }
    }
    fn process_mono(&mut self, x: &mut [f32]) {
        // a stereo-coupled type on one strip: the other input is silent
        if self.bypassed() {
            return;
        }
        let mut r = [0.0f32; 64];
        for c in x.chunks_mut(64) {
            let r = &mut r[..c.len()];
            r.fill(0.0);
            self.process(c, r);
        }
    }
    fn gain_reduction_db(&self) -> f32 {
        if self.bypassed() {
            0.0
        } else {
            self.ms.gain_reduction_db()
        }
    }
    fn meter_words(&self, out: &mut [f32]) -> usize {
        self.ms.meter_words(out)
    }
}

/// Registry entry of `FAC`.
pub const FAC: ModelEntry = ModelEntry {
    token: "FAC",
    build: Build::Stereo(|fs, mb| Box::new(fair::stereo(fs, mb))),
};

/// Registry entry of `FAC1M`.
pub const FAC1M: ModelEntry = ModelEntry {
    token: "FAC1M",
    build: Build::Stereo(|fs, mb| Box::new(Fac1m::new(fs, mb))),
};

/// Registry entry of `FAC2`.
pub const FAC2: ModelEntry = ModelEntry {
    token: "FAC2",
    build: Build::Dual {
        half: |fs, mb| Box::new(fair::half("FAC2", fs, mb)),
        map: HalfMap::Split(7),
    },
};

/// Registry entry of `LEC`.
pub const LEC: ModelEntry = ModelEntry {
    token: "LEC",
    build: Build::Stereo(|fs, mb| Box::new(leisure::stereo(fs, mb))),
};

/// Registry entry of `LEC2`.
pub const LEC2: ModelEntry = ModelEntry {
    token: "LEC2",
    build: Build::Dual {
        half: |fs, mb| Box::new(leisure::half(fs, mb)),
        map: HalfMap::Split(5),
    },
};

/// Registry entry of `ULC`.
pub const ULC: ModelEntry = ModelEntry {
    token: "ULC",
    build: Build::Stereo(|fs, mb| Box::new(ultimo::stereo(fs, mb))),
};

/// Registry entry of `ULC2`.
pub const ULC2: ModelEntry = ModelEntry {
    token: "ULC2",
    build: Build::Dual {
        half: |fs, mb| Box::new(ultimo::half(fs, mb)),
        map: HalfMap::Split(6),
    },
};

// ---- shared helpers (forked from wing-blocks comp_opto.rs @ 957b406) ---------------------------

/// Quadratic soft knee centred on 0 with width `w`: 0 below `-w/2`, identity above `w/2`.
#[inline]
pub(crate) fn knee(over: f64, w: f64) -> f64 {
    if w <= 0.0 {
        over.max(0.0)
    } else if over <= -0.5 * w {
        0.0
    } else if over >= 0.5 * w {
        over
    } else {
        let t = over + 0.5 * w;
        t * t / (2.0 * w)
    }
}

/// Solve `gr = law(gr)` on `[0, hi]` for a decreasing `law(gr) - gr` (feedback steady state).
pub(crate) fn solve_feedback(hi: f64, law: impl Fn(f64) -> f64) -> f64 {
    let (mut lo, mut hi) = (0.0f64, hi);
    if law(0.0) <= 0.0 {
        return 0.0;
    }
    for _ in 0..80 {
        let mid = 0.5 * (lo + hi);
        if law(mid) - mid > 0.0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

/// High-pass corner of the tube residual (DC blocker of the bias-dependent offset).
pub const TUBE_RESIDUAL_HP_HZ: f64 = 5.0;

/// Cubic soft clipper `u - u^3/3` (|u| <= 1), `±2/3` beyond.
#[inline]
fn clip(u: f64) -> f64 {
    if u.abs() <= 1.0 {
        u - u * u * u / 3.0
    } else {
        u.signum() * (2.0 / 3.0)
    }
}

/// Antiderivative of [`clip`].
#[inline]
fn clip_ad(u: f64) -> f64 {
    let a = u.abs();
    if a <= 1.0 {
        let u2 = u * u;
        0.5 * u2 - u2 * u2 / 12.0
    } else {
        (2.0 / 3.0) * a - 0.25
    }
}

/// Tube make-up stage: normalised biased cubic `g(x) = (s(d x + b) - s(b)) / (d (1 - b^2))` (unity
/// small-signal gain), applied as `y = x + HP(ADAA1(g(x) - x))`: linear path untouched, residual
/// anti-aliased (first-order antiderivative, no oversampling, no latency) and DC-blocked, so DC passes
/// unchanged (static curves measured with DC are the compressor law alone).
#[derive(Clone, Copy, Debug)]
pub(crate) struct TubeParams {
    d: f64,
    b: f64,
    k: f64,
    sb: f64,
    hp_c: f64,
}

impl TubeParams {
    pub(crate) fn new(drive: f64, bias: f64, fs: f64) -> Self {
        let b = bias.clamp(-0.5, 0.5);
        Self {
            d: drive,
            b,
            k: 1.0 / (drive * (1.0 - b * b)),
            sb: clip(b),
            hp_c: (-2.0 * core::f64::consts::PI * TUBE_RESIDUAL_HP_HZ / fs).exp(),
        }
    }

    #[inline]
    fn residual(&self, x: f64) -> f64 {
        (clip(self.d * x + self.b) - self.sb) * self.k - x
    }

    #[inline]
    fn residual_ad(&self, x: f64) -> f64 {
        (clip_ad(self.d * x + self.b) / self.d - self.sb * x) * self.k - 0.5 * x * x
    }
}

/// One channel of the tube stage.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct TubeCh {
    x1: f64,
    hp_x1: f64,
    hp_y1: f64,
}

impl TubeCh {
    #[inline]
    pub(crate) fn tick(&mut self, p: &TubeParams, x: f32) -> f32 {
        let x = x as f64;
        let dx = x - self.x1;
        let r = if dx.abs() > 1e-6 {
            (p.residual_ad(x) - p.residual_ad(self.x1)) / dx
        } else {
            p.residual(0.5 * (x + self.x1))
        };
        self.x1 = x;
        let mut y = r - self.hp_x1 + p.hp_c * self.hp_y1;
        if y.abs() < 1e-20 {
            y = 0.0;
        }
        self.hp_x1 = r;
        self.hp_y1 = y;
        (x + y) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knee_and_solver() {
        assert_eq!(knee(-6.0, 10.0), 0.0);
        assert_eq!(knee(6.0, 10.0), 6.0);
        assert!((knee(0.0, 10.0) - 1.25).abs() < 1e-12);
        let gr = solve_feedback(100.0, |gr| 2.0 * (10.0 - gr).max(0.0));
        assert!((gr - 20.0 / 3.0).abs() < 1e-9);
    }

    #[test]
    fn tube_stage_passes_dc_and_is_unity_small_signal() {
        let fs = 48_000.0;
        let p = TubeParams::new(0.25, 0.1, fs);
        let mut ch = TubeCh::default();
        let mut y = 0.0;
        for _ in 0..96_000 {
            y = ch.tick(&p, 0.5);
        }
        assert!((y - 0.5).abs() < 1e-4, "{y}");
        let mut ch = TubeCh::default();
        let y = ch.tick(&p, 1e-4);
        assert!((y - 1e-4).abs() < 1e-7);
    }

    #[test]
    fn fac1m_map_covers_every_position() {
        let s = TypeSpec::by_token("FAC1M").unwrap();
        assert_eq!(FAC1M_MAP.len(), s.len());
        let fac = TypeSpec::by_token("FAC").unwrap();
        for (k, r) in FAC1M_MAP.iter().enumerate() {
            let (Route::A(p) | Route::B(p) | Route::Both(p)) = *r else {
                panic!("{k} unrouted")
            };
            // the half position has the same definition as the FAC position
            let (a, b) = (s.params[k].def, fac.params[p as usize].def);
            assert_eq!(a.range(), b.range(), "{k}");
        }
    }
}
