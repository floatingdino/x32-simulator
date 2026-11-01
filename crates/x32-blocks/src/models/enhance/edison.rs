//! `EDI` (Edison EX1): Behringer Edison EX1 stereo-field processor \[H]. New on primitives
//! (docs/research/wing-reuse.md 5; M/S convention as WING `V-IMG`, `models/fx_enhance.rs` @
//! 957b406).
//!
//! Positions: 0 `On` OFF/ON, 1 `InMode` ST / M/S, 2 `OutMode` ST / M/S, 3 `StSpread` -50..+50,
//! 4 `LMFSpread` -50..+50, 5 `Balance` -50..+50, 6 `CntrDist` -50..+50, 7 `Gain` -12..+12 dB.
//!
//! DSP: input ST: `M = (L+R)/2`, `S = (L-R)/2`; input M/S: `M = L`, `S = R` (an M/S-encoded
//! source). Side: `S' = ws (S + (wl - 1) BP(S))` with `ws = 1 + StSpread/50` (0 = mono .. 2 =
//! double width) and `wl = 1 + LMFSpread/50` acting on a low-mid band-pass ([`LMF_HZ`], Q
//! [`LMF_Q`]) \[I]. Centre distance: `M' = 10^(-CntrDist * CD_DB / 50 / 20) M` (+50 = the centre
//! [`CD_DB`] dB further back, -50 = forward) \[I]. Output ST: `L = M' + S'`, `R = M' - S'`;
//! output M/S: `L = M'`, `R = S'` (M/S in + ST out decodes, ST in + M/S out encodes: the two
//! chained are the identity at neutral settings). Then BALANCE (linear balance law, +-50 = one side
//! muted) and GAIN.
//!
//! `On` cross-fades processed <-> dry over [`super::BYPASS_FADE_S`] (OFF settled: bit-exact dry);
//! a mode change dips the output through zero over the same time (no step); levels glide over
//! [`super::GLIDE_S`]. Neutral defaults (ST/ST, all 0) are bit-exact dry as well (the matrix is
//! skipped). The output correlation (`correlation()`, one-pole 200 ms) is what the Edison's meter
//! shows; its X32 meter-word layout is unknown (protocol.md 12.6), so it is not written to
//! `/meters` yet.

use x32_dsp::biquad::{BiquadF64, Coeffs};
use x32_dsp::gain::db_to_lin;
use x32_dsp::CorrelationMeter;

use super::{balance, Fade, Lag, GLIDE_S};
use crate::fx::{FxModel, ParamBank, TypeSpec};

/// LMF spread band centre (Hz) \[I].
pub const LMF_HZ: f64 = 400.0;
/// LMF spread band Q \[I].
pub const LMF_Q: f64 = 0.7;
/// Centre-distance range at +-50 (dB) \[I].
pub const CD_DB: f32 = 6.0;

/// Positions.
pub mod pos {
    pub const ON: u16 = 0;
    pub const IN_MODE: u16 = 1;
    pub const OUT_MODE: u16 = 2;
    pub const ST_SPREAD: u16 = 3;
    pub const LMF_SPREAD: u16 = 4;
    pub const BALANCE: u16 = 5;
    pub const CNTR_DIST: u16 = 6;
    pub const GAIN: u16 = 7;
}

/// `EDI`; see the module doc.
pub struct Edison {
    params: ParamBank,
    /// ws, wl - 1, gM, bal L, bal R, gain
    g: [Lag; 6],
    bp: BiquadF64,
    on: Fade,
    /// mode-change dip (1 = passing, fades to 0 and back while switching)
    dip: Fade,
    modes: (bool, bool),
    pending: (bool, bool),
    corr: CorrelationMeter,
    fresh: bool,
}

impl Edison {
    /// `EDI` at `fs`. Allocation-free.
    pub fn new(fs: f64) -> Self {
        let spec = TypeSpec::by_token("EDI").expect("EDI type");
        let mut m = Self {
            params: ParamBank::new(spec),
            g: [Lag::new(1.0); 6],
            bp: BiquadF64::new(Coeffs::bandpass(fs, LMF_HZ, LMF_Q)),
            on: Fade::new(fs),
            dip: Fade::new(fs * 0.5),
            modes: (false, false),
            pending: (false, false),
            corr: CorrelationMeter::new(0.2, fs),
            fresh: true,
        };
        m.g.iter_mut().for_each(|l| l.set_tau(GLIDE_S, fs));
        m.reset();
        m
    }

    /// Output phase correlation (-1..1, 0 for silence).
    pub fn correlation(&self) -> f32 {
        self.corr.value() as f32
    }

    fn apply(&mut self) {
        self.params.take_dirty();
        let p = &self.params;
        let ws = 1.0 + (p.get(pos::ST_SPREAD) / 50.0).clamp(-1.0, 1.0);
        let wl = (p.get(pos::LMF_SPREAD) / 50.0).clamp(-1.0, 1.0);
        let gm = db_to_lin(-(p.get(pos::CNTR_DIST) / 50.0).clamp(-1.0, 1.0) * CD_DB);
        let (bl, br) = balance(p.get(pos::BALANCE) / 50.0);
        let gain = db_to_lin(p.get(pos::GAIN).clamp(-12.0, 12.0));
        // g[1] holds wl - 1 (0 = neutral)
        for (l, t) in self.g.iter_mut().zip([ws, wl, gm, bl, br, gain]) {
            l.t = t;
        }
        self.on.on = p.on(pos::ON);
        self.pending = (p.on(pos::IN_MODE), p.on(pos::OUT_MODE));
        if self.fresh {
            self.g.iter_mut().for_each(Lag::snap);
            self.on.snap();
            self.modes = self.pending;
            self.dip.on = true;
            self.dip.snap();
        }
    }

    fn neutral(&self) -> bool {
        self.modes == (false, false)
            && self.pending == self.modes
            && self.dip.steady_on()
            && self
                .g
                .iter()
                .enumerate()
                .all(|(k, l)| l.settled() && l.v == if k == 1 { 0.0 } else { 1.0 })
    }

    fn run(&mut self, l: &mut [f32], r: &mut [f32]) {
        let n = l.len().min(r.len());
        if n > 0 {
            self.fresh = false;
        }
        if self.on.bypassed() || (self.on.steady_on() && self.neutral()) {
            self.bp.reset();
            self.corr.push_block(&l[..n], &r[..n]);
            return;
        }
        for i in 0..n {
            if self.pending != self.modes {
                self.dip.on = false;
                if self.dip.bypassed() {
                    self.modes = self.pending;
                    self.bp.reset();
                }
            } else {
                self.dip.on = true;
            }
            let d = self.dip.tick();
            let t: [f32; 6] = core::array::from_fn(|k| self.g[k].tick());
            let [ws, wl, gm, bl, br, gain] = t;
            let (x0, x1) = (l[i], r[i]);
            let (m, s) = if self.modes.0 {
                (x0, x1)
            } else {
                (0.5 * (x0 + x1), 0.5 * (x0 - x1))
            };
            let lmf = self.bp.tick(s as f64) as f32;
            let s = ws * (s + wl * lmf);
            let m = gm * m;
            let (y0, y1) = if self.modes.1 { (m, s) } else { (m + s, m - s) };
            let (y0, y1) = (d * gain * bl * y0, d * gain * br * y1);
            let w = self.on.tick();
            l[i] = x0 + w * (y0 - x0);
            r[i] = x1 + w * (y1 - x1);
            self.corr.push(l[i], r[i]);
        }
        self.bp.flush_denormals();
        self.g.iter_mut().for_each(Lag::settle);
    }
}

impl FxModel for Edison {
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
        self.bp.reset();
        self.corr.reset();
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        self.run(l, r);
    }
    fn process_mono(&mut self, x: &mut [f32]) {
        let mut z = [0.0f32; 64];
        for c in x.chunks_mut(64) {
            let z = &mut z[..c.len()];
            z.fill(0.0);
            self.run(c, z);
        }
    }
}
