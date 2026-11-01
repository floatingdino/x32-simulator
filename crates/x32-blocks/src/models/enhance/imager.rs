//! `IMG` (Stereo Imager): M/S matrix with independent mid / side level and panning and a
//! resonant low shelf on the side signal (Gerzon-style bass width). New on primitives
//! (docs/research/wing-reuse.md 5: no WING model; the M/S convention and the "everything in S"
//! mono-compatibility idea come from WING `V-IMG`, `models/fx_enhance.rs` @ 957b406).
//!
//! Positions: 0 `Balance` -100..+100 % (mono vs stereo content), 1 `MonoPan` -100..+100 %,
//! 2 `StereoPan` -100..+100 %, 3 `ShvGain` 0..12 dB, 4 `ShvFreq` 100..1000 Hz, 5 `ShvQ` 1..10,
//! 6 `OutGain` -12..+12 dB.
//!
//! DSP: `M = (L+R)/2`, `S = (L-R)/2`; `S' = lowshelf(S)` (RBJ low shelf, ShvGain / ShvFreq / ShvQ,
//! f64); BALANCE `b` -1..1 sets `gM = 1 - max(b, 0)`, `gS = 1 - max(-b, 0)` (-100 % = mono
//! content only, +100 % = side content only) \[I]; MONO PAN places the mid component and STEREO PAN
//! the side component with the linear balance law (`pL = 1 - max(p, 0)`, `pR = 1 - max(-p, 0)`)
//! \[I]: `L = g (pLm gM M + pLs gS S')`, `R = g (pRm gM M - pRs gS S')`. With both pans centred
//! `L + R = 2 g gM M` whatever the side processing does (mono compatible).
//!
//! Gains glide over [`super::GLIDE_S`]; the shelf is redesigned per block while its gain /
//! frequency / Q glide. At the defaults (all neutral, settled) the type is bit-exact dry (the M/S
//! matrix itself would round, so it is skipped).

use x32_dsp::biquad::{BiquadF64, Coeffs};
use x32_dsp::gain::db_to_lin;

use super::{balance, Lag, GLIDE_S};
use crate::fx::{FxModel, ParamBank, TypeSpec};

/// Positions.
pub mod pos {
    pub const BALANCE: u16 = 0;
    pub const MONO_PAN: u16 = 1;
    pub const ST_PAN: u16 = 2;
    pub const SHV_GAIN: u16 = 3;
    pub const SHV_FREQ: u16 = 4;
    pub const SHV_Q: u16 = 5;
    pub const OUT: u16 = 6;
}

/// The side shelf for gain (dB), frequency (Hz) and Q at `fs`.
pub fn shelf(fs: f64, gain_db: f64, f: f64, q: f64) -> Coeffs {
    Coeffs::low_shelf(fs, f.clamp(20.0, fs * 0.45), q.max(0.1), gain_db)
}

/// `IMG`; see the module doc.
pub struct Imager {
    params: ParamBank,
    fs: f64,
    /// gM, gS, pLm, pRm, pLs, pRs, out
    g: [Lag; 7],
    /// shelf gain (dB), log2 frequency, Q (block-rate glides)
    shv: [Lag; 3],
    sh: BiquadF64,
    fresh: bool,
}

impl Imager {
    /// `IMG` at `fs`. Allocation-free.
    pub fn new(fs: f64) -> Self {
        let spec = TypeSpec::by_token("IMG").expect("IMG type");
        let mut m = Self {
            params: ParamBank::new(spec),
            fs,
            g: [Lag::new(1.0); 7],
            shv: [Lag::new(0.0); 3],
            sh: BiquadF64::default(),
            fresh: true,
        };
        for l in m.g.iter_mut().chain(m.shv.iter_mut()) {
            l.set_tau(GLIDE_S, fs);
        }
        m.reset();
        m
    }

    fn apply(&mut self) {
        self.params.take_dirty();
        let p = &self.params;
        let b = p.get(pos::BALANCE) * 0.01;
        let (gm, gs) = (1.0 - b.clamp(0.0, 1.0), 1.0 - (-b).clamp(0.0, 1.0));
        let (lm, rm) = balance(p.get(pos::MONO_PAN) * 0.01);
        let (ls, rs) = balance(p.get(pos::ST_PAN) * 0.01);
        let out = db_to_lin(p.get(pos::OUT).clamp(-12.0, 12.0));
        for (l, t) in self.g.iter_mut().zip([gm, gs, lm, rm, ls, rs, out]) {
            l.t = t;
        }
        self.shv[0].t = p.get(pos::SHV_GAIN).clamp(0.0, 12.0);
        self.shv[1].t = p.get(pos::SHV_FREQ).clamp(100.0, 1000.0).log2();
        self.shv[2].t = p.get(pos::SHV_Q).clamp(1.0, 10.0);
        if self.fresh {
            self.g
                .iter_mut()
                .chain(self.shv.iter_mut())
                .for_each(Lag::snap);
            self.design();
        }
    }

    fn design(&mut self) {
        let [g, f, q] = self.shv.map(|l| l.v as f64);
        self.sh.set_coeffs(shelf(self.fs, g, f.exp2(), q));
    }

    /// Neutral and settled: bit-exact pass.
    fn identity(&self) -> bool {
        self.g.iter().all(|l| l.settled() && l.v == 1.0)
            && self.shv[0].settled()
            && self.shv[0].v == 0.0
    }

    fn run(&mut self, l: &mut [f32], r: &mut [f32]) {
        if !l.is_empty() {
            self.fresh = false;
        }
        if self.identity() {
            self.sh.reset();
            return;
        }
        let n = l.len().min(r.len());
        let shelf_on = !(self.shv[0].settled() && self.shv[0].v == 0.0);
        if !self.shv.iter().all(Lag::settled) {
            for s in &mut self.shv {
                s.advance(n);
            }
            self.design();
        }
        for i in 0..n {
            let t: [f32; 7] = core::array::from_fn(|k| self.g[k].tick());
            let [gm, gs, lm, rm, ls, rs, out] = t;
            let m = 0.5 * (l[i] + r[i]);
            let mut s = 0.5 * (l[i] - r[i]);
            if shelf_on {
                s = self.sh.tick(s as f64) as f32;
            }
            let (m, s) = (gm * m, gs * s);
            l[i] = out * (lm * m + ls * s);
            r[i] = out * (rm * m - rs * s);
        }
        self.sh.flush_denormals();
        if !shelf_on {
            self.sh.reset();
        }
        self.g.iter_mut().for_each(Lag::settle);
    }
}

impl FxModel for Imager {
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
        self.fresh = true;
        self.apply();
        self.sh.reset();
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        self.run(l, r);
    }
    fn process_mono(&mut self, x: &mut [f32]) {
        // a stereo type on one strip: the other input is silent, its output dropped
        let mut z = [0.0f32; 64];
        for c in x.chunks_mut(64) {
            let z = &mut z[..c.len()];
            z.fill(0.0);
            self.run(c, z);
        }
    }
}
