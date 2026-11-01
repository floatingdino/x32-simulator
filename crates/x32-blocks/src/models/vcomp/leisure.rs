//! Leisure Compressor (`LEC`, `LEC2` halves): Teletronix LA-2A feedback opto leveler. Forked from
//! wing-simulator wing-blocks `models/comp_opto.rs` @ 957b406 (`LA`).
//!
//! ```text
//! x -> [cell gain g] -> Gain knob + OutGain -> tube stage -> y
//!        ^ EL-panel detector (short mean square, linked L/R) of x * g, soft knee, slope k = ratio - 1
//!        | two-part T4 cell: fast part + slow part whose release grows with the cell's history
//! ```
//!
//! Positions (half / `LEC`): 0 On, 1 Gain 0..100, 2 PeakRed 0..100, 3 Mode COMP/LIM (index),
//! 4 OutGain -18..+6 dB.
//!
//! X32 measurements (Drew Brashler, "Behringer X32 Effects Tutorial - Leisure Compressor", 2016):
//! * Gain is make-up after the cell ("no influence on the compression"): 0 = silence, 40 ≈ unity
//!   (-0.45 dB), 100 = +28 dB, logarithmic 0..20 then about +1 dB per 2 steps -> [`gain_db`]:
//!   linear in dB above 20 through (40, -0.45) and (100, +28); below 20 a linear amplitude taper to
//!   silence (continuous at 20).
//! * Peak Reduction: 0 = no compression; 36 starts compressing a -18 dBFS input; "up to 24 dB" /
//!   "close to 25 dB" of reduction -> [`threshold_db`]: knee centre `-37.5 - 55.2 log10(p / 100)`
//!   dBFS (onset = centre - knee/2 = -18 at 36; 25 dB GR at 0 dBFS, PeakRed 100, COMP).
//! * COMP ≈ 3:1, LIMIT ≈ inf:1 but not absolute; LIMIT gives 1-3 dB more GR than COMP at typical
//!   settings -> 3:1 / 20:1 with the output-referred soft knee (Wing LA) [H for 20:1].
//! * Attack ~10-30 ms (frequency dependent); release ~60 ms to 50 %, then 1-15 s (up to 20 s after
//!   heavy compression) -> attack 10 ms closed loop; two-part cell, fast part 38 ms (weight 0.6),
//!   slow part spanning 1..15 s complete release with the cell memory (charge 3 s, decay 30 s)
//!   [published spans, H split].
//! * OutGain: a second make-up, -18..+6 dB.
//!
//! Tube stage: Wing LA (12AX7/12BH7 make-up, drive 0.25, bias 0.05), DC transparent.

use x32_dsp::gain::{db_to_lin, db_to_lin_fast, lin_to_db_fast};
use x32_dsp::smooth::{one_pole_coeff, OnePoleSmoother};

use super::{knee, solve_feedback, Core, Shell, TubeCh, TubeParams};
use crate::fx::{ParamBank, TypeSpec};

/// Attack, closed loop (s): the LA-2A "10 ms average".
pub const ATTACK_S: f64 = 0.010;
/// Fast cell part: release constant (s) and weight.
pub const FAST_RELEASE_S: f64 = 0.038;
pub const FAST_WEIGHT: f64 = 0.6;
/// Complete release (GR below 5 %) for a fresh / a fully charged cell (s).
pub const COMPLETE_RELEASE_S: [f64; 2] = [1.0, 15.0];
/// Slow-part time constants: the slow part (weight 0.4) reaches 5 % of the GR after `tau ln 8`.
pub const SLOW_RELEASE_S: [f64; 2] = [
    COMPLETE_RELEASE_S[0] / (3.0 * core::f64::consts::LN_2),
    COMPLETE_RELEASE_S[1] / (3.0 * core::f64::consts::LN_2),
];
/// Cell memory \[H].
pub const MEM_FULL_GR_DB: f64 = 10.0;
pub const MEM_CHARGE_S: f64 = 3.0;
pub const MEM_DECAY_S: f64 = 30.0;
/// COMP / LIMIT ratios.
pub const COMP_RATIO: f64 = 3.0;
pub const LIM_RATIO: f64 = 20.0;
/// T4 soft knee width (dB) \[H].
pub const KNEE_DB: f64 = 10.0;
/// EL panel persistence (mean-square averaging, s) \[H].
pub const EL_TAU_S: f64 = 0.005;
/// Peak Reduction law (module docs).
pub const THR_AT_FULL_DB: f64 = -37.5;
pub const THR_SLOPE_DB: f64 = 55.2;
/// Gain knob law (module docs): dB at 40 and dB per step above 20.
pub const GAIN_AT_40_DB: f32 = -0.45;
pub const GAIN_DB_PER_STEP: f32 = (28.0 + 0.45) / 60.0;
/// Tube stage drive and bias.
pub const TUBE: (f64, f64) = (0.25, 0.05);
/// Output gain de-zipper time constant (s).
pub const GAIN_SMOOTH_S: f64 = 0.010;
const POWER_FLOOR: f32 = 1e-24;

/// Gain knob (0..100) -> linear make-up gain.
pub fn gain_lin(v: f32) -> f32 {
    let v = v.clamp(0.0, 100.0);
    let db20 = GAIN_AT_40_DB - 20.0 * GAIN_DB_PER_STEP;
    if v >= 20.0 {
        db_to_lin(GAIN_AT_40_DB + (v - 40.0) * GAIN_DB_PER_STEP)
    } else {
        db_to_lin(db20) * v / 20.0
    }
}

/// Gain knob -> dB (`-inf` at 0).
pub fn gain_db(v: f32) -> f32 {
    20.0 * gain_lin(v).log10()
}

/// Peak Reduction (0..100) -> knee centre (dBFS at the cell output; `None` = no compression).
pub fn threshold_db(peak: f32) -> Option<f64> {
    (peak > 0.0).then(|| THR_AT_FULL_DB - THR_SLOPE_DB * (peak.min(100.0) as f64 / 100.0).log10())
}

/// The Leisure core (stereo-linked, or one channel).
pub struct Leisure {
    fs: f64,
    colour: bool,
    /// Clamped parameters `gain peak mode out`.
    v: [f32; 4],
    post: OnePoleSmoother,
    thr_db: f64,
    k: f64,
    det_c: f32,
    att_c: f64,
    rel_f_c: f64,
    mem_charge_c: f64,
    mem_decay_c: f64,
    tube: Option<TubeParams>,
    // state
    ms: [f32; 2],
    fast: f64,
    slow: f64,
    mem: f64,
    g_prev: f32,
    gr_now: f32,
    tube_ch: [TubeCh; 2],
}

/// A stereo `LEC`. Allocates.
pub fn stereo(fs: f64, max_block: usize) -> Shell<Leisure> {
    let spec = TypeSpec::by_token("LEC").expect("LEC");
    Shell::new(ParamBank::new(spec), Leisure::new(fs), true, fs, max_block)
}

/// One `LEC2` half. Allocates.
pub fn half(fs: f64, max_block: usize) -> Shell<Leisure> {
    let spec = TypeSpec::by_token("LEC2").expect("LEC2");
    Shell::new(
        ParamBank::half(spec),
        Leisure::new(fs),
        false,
        fs,
        max_block,
    )
}

impl Leisure {
    /// A core at `fs`.
    pub fn new(fs: f64) -> Self {
        Self {
            fs,
            colour: true,
            v: [44.0, 48.0, 0.0, 1.0],
            post: OnePoleSmoother::new(1.0, GAIN_SMOOTH_S, fs),
            thr_db: 1e6,
            k: COMP_RATIO - 1.0,
            det_c: one_pole_coeff(EL_TAU_S, fs) as f32,
            att_c: 0.0,
            rel_f_c: one_pole_coeff(FAST_RELEASE_S, fs),
            mem_charge_c: one_pole_coeff(MEM_CHARGE_S, fs),
            mem_decay_c: one_pole_coeff(MEM_DECAY_S, fs),
            tube: None,
            ms: [POWER_FLOOR; 2],
            fast: 0.0,
            slow: 0.0,
            mem: 0.0,
            g_prev: 1.0,
            gr_now: 0.0,
            tube_ch: [TubeCh::default(); 2],
        }
    }

    /// Enable / disable the tube stage (analysis hook; on by default).
    pub fn set_colour(&mut self, on: bool) {
        self.colour = on;
        self.derive();
    }

    /// Knee centre (dBFS at the cell output; huge = no compression).
    pub fn threshold_dbfs(&self) -> f64 {
        self.thr_db
    }

    /// Steady-state output level (dBFS) for a DC input level (dBFS).
    pub fn static_out_db(&self, in_db: f64) -> f64 {
        let (k, thr) = (self.k, self.thr_db);
        let gr = solve_feedback(400.0, |gr| k * knee(in_db - gr - thr, KNEE_DB));
        in_db - gr + 20.0 * (self.post_target() as f64).log10()
    }

    fn post_target(&self) -> f32 {
        gain_lin(self.v[0]) * db_to_lin(self.v[3])
    }

    fn derive(&mut self) {
        let fs = self.fs;
        let ratio = if self.v[2] as u32 == 0 {
            COMP_RATIO
        } else {
            LIM_RATIO
        };
        self.k = ratio - 1.0;
        self.thr_db = threshold_db(self.v[1]).unwrap_or(1e6);
        self.att_c = one_pole_coeff(ATTACK_S * (1.0 + self.k), fs);
        self.post.set_target(self.post_target());
        self.tube = self.colour.then(|| TubeParams::new(TUBE.0, TUBE.1, fs));
    }

    fn run<const ST: bool>(&mut self, l: &mut [f32], r: &mut [f32]) {
        let n = l.len();
        // programme-dependent slow release from the cell memory (once per block)
        let [lo, hi] = SLOW_RELEASE_S;
        let slow_c = one_pole_coeff(lo * (hi / lo).powf(self.mem), self.fs);
        let (att, rel_f, wf) = (self.att_c, self.rel_f_c, FAST_WEIGHT);
        let (k, thr, det_c) = (self.k, self.thr_db, self.det_c);
        let (mc, md) = (self.mem_charge_c, self.mem_decay_c);
        let tube = self.tube;
        for i in 0..n {
            let g = self.g_prev;
            let pl = (l[i] * g) * (l[i] * g);
            self.ms[0] = (pl + det_c * (self.ms[0] - pl)).max(POWER_FLOOR);
            let p = if ST {
                let pr = (r[i] * g) * (r[i] * g);
                self.ms[1] = (pr + det_c * (self.ms[1] - pr)).max(POWER_FLOOR);
                self.ms[0].max(self.ms[1])
            } else {
                self.ms[0]
            };
            let level = 0.5 * lin_to_db_fast(p) as f64;
            let target = k * knee(level - thr, KNEE_DB);
            let ca = if target > self.fast { att } else { rel_f };
            self.fast = target + ca * (self.fast - target);
            let cs = if target > self.slow { att } else { slow_c };
            self.slow = target + cs * (self.slow - target);
            if self.fast < 1e-30 {
                self.fast = 0.0;
            }
            if self.slow < 1e-30 {
                self.slow = 0.0;
            }
            let gr = wf * self.fast + (1.0 - wf) * self.slow;
            let mt = (target / MEM_FULL_GR_DB).min(1.0);
            let cm = if mt > self.mem { mc } else { md };
            self.mem = mt + cm * (self.mem - mt);
            if self.mem < 1e-30 {
                self.mem = 0.0;
            }
            let g = db_to_lin_fast(-gr as f32);
            self.g_prev = g;
            self.gr_now = gr as f32;
            let post = self.post.tick();
            let mut yl = l[i] * g * post;
            let mut yr = if ST { r[i] * g * post } else { 0.0 };
            if let Some(p) = tube {
                yl = self.tube_ch[0].tick(&p, yl);
                if ST {
                    yr = self.tube_ch[1].tick(&p, yr);
                }
            }
            l[i] = yl;
            if ST {
                r[i] = yr;
            }
        }
    }
}

impl Core for Leisure {
    fn apply(&mut self, p: &ParamBank) {
        self.v = [
            p.get(1).clamp(0.0, 100.0),
            p.get(2).clamp(0.0, 100.0),
            p.get(3).clamp(0.0, 1.0).round(),
            p.get(4).clamp(-18.0, 6.0),
        ];
        self.derive();
    }

    fn reset(&mut self) {
        self.post.reset(self.post.target());
        self.ms = [POWER_FLOOR; 2];
        self.fast = 0.0;
        self.slow = 0.0;
        self.mem = 0.0;
        self.g_prev = 1.0;
        self.gr_now = 0.0;
        self.tube_ch = [TubeCh::default(); 2];
    }

    fn process(&mut self, l: &mut [f32], r: Option<&mut [f32]>) {
        match r {
            Some(r) => {
                let n = l.len().min(r.len());
                self.run::<true>(&mut l[..n], &mut r[..n]);
            }
            None => self.run::<false>(l, &mut []),
        }
    }

    fn gr_db(&self) -> f32 {
        self.gr_now
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fx::FxModel;

    const FS: f64 = 48_000.0;

    fn model(params: &[(u16, f32)], colour: bool) -> Shell<Leisure> {
        let mut m = half(FS, 64);
        for &(p, v) in params {
            m.set_param(p, v);
        }
        m.commit();
        m.core_mut().set_colour(colour);
        m.reset();
        m
    }

    fn run_levels(m: &mut Shell<Leisure>, seq: &[(f64, f64)]) -> Vec<f64> {
        let mut x = Vec::new();
        for &(l, s) in seq {
            x.extend(std::iter::repeat_n(
                10f64.powf(l / 20.0) as f32,
                (s * FS) as usize,
            ));
        }
        m.reset();
        let mut y = x.clone();
        for c in y.chunks_mut(64) {
            m.process_mono(c);
        }
        y.iter()
            .zip(&x)
            .map(|(&o, &i)| 20.0 * ((o / i) as f64).abs().max(1e-30).log10())
            .collect()
    }

    fn recovery_s(g: &[f64], from: usize, g0: f64, frac: f64) -> Option<f64> {
        let gr0 = g0 - g[from - 1];
        g[from..]
            .iter()
            .position(|&v| g0 - v <= (1.0 - frac) * gr0)
            .map(|i| i as f64 / FS)
    }

    #[test]
    fn gain_knob_matches_x32_measurements() {
        assert_eq!(gain_lin(0.0), 0.0);
        assert!((gain_db(40.0) + 0.45).abs() < 1e-4);
        assert!((gain_db(100.0) - 28.0).abs() < 1e-3);
        // ~ +1 dB per 2 steps above 20, continuous at 20
        assert!((gain_db(62.0) - gain_db(60.0) - 0.95).abs() < 0.01);
        assert!((gain_db(20.001) - gain_db(19.999)).abs() < 0.01);
        assert!(gain_db(10.0) < gain_db(20.0) - 5.0);
    }

    #[test]
    fn peak_reduction_onset_and_range() {
        // PeakRed 36 starts compressing a -18 dBFS input; 0 = none
        let m = model(&[(1, 40.0), (2, 36.0)], false);
        let c = m.core();
        let g0 = c.static_out_db(-80.0) + 80.0;
        let gr = |l: f64| l + g0 - c.static_out_db(l);
        assert!(
            gr(-18.5) < 0.05 && gr(-15.0) > 0.1,
            "{} {}",
            gr(-18.5),
            gr(-15.0)
        );
        let m = model(&[(2, 0.0)], false);
        assert!(m.core().static_out_db(0.0) - m.core().static_out_db(-80.0) - 80.0 > -1e-9);
        // PeakRed 100, COMP: ~25 dB GR at 0 dBFS; LIM more
        let m = model(&[(1, 40.0), (2, 100.0)], false);
        let c = m.core();
        let g0 = c.static_out_db(-90.0) + 90.0;
        let comp = -c.static_out_db(0.0) + g0;
        assert!((22.0..=27.0).contains(&comp), "{comp}");
        let m = model(&[(1, 40.0), (2, 100.0), (3, 1.0)], false);
        let lim = -m.core().static_out_db(0.0) + g0;
        assert!(lim > comp + 1.0, "{lim} vs {comp}");
    }

    #[test]
    fn comp_three_to_one_lim_twenty_to_one_and_dsp_settles() {
        let mut m = model(&[(2, 100.0)], false);
        let c = m.core();
        let (a, b) = (c.static_out_db(10.0), c.static_out_db(20.0));
        assert!((10.0 / (b - a) - COMP_RATIO).abs() < 1e-3);
        for l in [-50.0, -25.0, -10.0, 0.0] {
            let g = run_levels(&mut m, &[(l, 2.0)]);
            let meas = l + g.last().unwrap();
            assert!(
                (meas - m.core().static_out_db(l)).abs() < 0.15,
                "{l}: {meas}"
            );
        }
        let m = model(&[(2, 100.0), (3, 1.0)], false);
        let c = m.core();
        let (a, b) = (c.static_out_db(110.0), c.static_out_db(120.0));
        assert!((10.0 / (b - a) - LIM_RATIO).abs() < 0.01);
    }

    #[test]
    fn attack_about_10ms() {
        for mode in [0.0, 1.0] {
            let mut m = model(&[(1, 40.0), (2, 100.0), (3, mode)], false);
            let g = run_levels(&mut m, &[(-60.0, 0.2), (-15.0, 1.5)]);
            let g0 = g[(0.2 * FS) as usize - 1];
            let fin = *g.last().unwrap();
            let t = g[(0.2 * FS) as usize..]
                .iter()
                .position(|&v| (v - g0) / (fin - g0) >= 0.632)
                .unwrap() as f64
                / FS;
            assert!((0.005..=0.03).contains(&t), "mode {mode}: {t}");
        }
    }

    #[test]
    fn two_stage_programme_dependent_release() {
        let mut m = model(&[(1, 40.0), (2, 100.0)], false);
        let g0 = gain_db(40.0) as f64 + 1.0; // Out +1 dB (default)
        let mut complete = Vec::new();
        for hold in [0.1, 20.0] {
            let g = run_levels(&mut m, &[(-15.0, hold), (-90.0, 25.0)]);
            let from = (hold * FS) as usize;
            assert!(g0 - g[from - 1] > 8.0);
            let half = recovery_s(&g, from, g0, 0.5).unwrap();
            assert!(
                (0.04..=0.08).contains(&half),
                "hold {hold}: 50 % after {half}"
            );
            complete.push(recovery_s(&g, from, g0, 0.95).unwrap());
        }
        assert!((0.7..=1.8).contains(&complete[0]), "short {}", complete[0]);
        assert!((9.0..=16.0).contains(&complete[1]), "long {}", complete[1]);
    }
}
