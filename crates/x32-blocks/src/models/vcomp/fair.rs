//! Fair Compressor (`FAC`, `FAC1M` halves, `FAC2` halves): Fairchild 670 feedback vari-mu
//! compressor. Forked from wing-simulator wing-blocks `models/comp_opto.rs` @ 957b406 (`F670`).
//!
//! ```text
//! x -> InGain -> [vari-mu cell g, incl. the 670 amplifier gain FAC_AMP_DB] -(+ balance thud)-> push-pull tube
//!        ^ full-wave peak rectifier of the cell output (linked L/R) vs the DC threshold,     -> OutGain -> y
//!        | GR = gm law * soft knee; six fixed time-constant positions (5, 6 programme dependent)
//! ```
//!
//! Positions (half / `FAC`): 0 On, 1 InGain -20..0 dB, 2 Thresh 0..10, 3 Time 1..6, 4 DCBias
//! 0..100 %, 5 OutGain -18..+6 dB, 6 Balance -100..+100 %.
//!
//! Laws (the Wing F670 constants carry their sources; X32-specific choices):
//! * Time positions 1-6: the 670 manual table (attack / release 0.2 ms / 0.3 s, 0.2 ms / 0.8 s,
//!   0.4 ms / 2 s, 0.4 ms / 5 s, 0.4 ms / 2 s single peaks + 10 s multiple peaks, 0.2 ms / 0.3 s +
//!   10 s + 25 s for a consistently high level) \[published].
//! * Gain law: GR in dB linear in the control voltage (remote-cutoff 6386), soft knee, ratio rising
//!   with GR (Wing F670) \[H].
//! * [`FAC_AMP_DB`]: the cell / amplifier gain inside the feedback loop. 16.5 dB makes the X32
//!   defaults (InGain -8, OutGain -8.5) unity below threshold, and the `Rivers.scn` FAC2 setting
//!   (In -10.5, Out -6.0) too [H, from the X32 defaults].
//! * Thresh 0..10 -> threshold `6 - 3.6 Thresh` dBFS at the cell output (Wing F670) \[H].
//! * DCBias (UAD 670 manual, quoted in Drew Brashler's X32 Fair tutorial): clockwise lowers the
//!   ratio, widens the knee and lowers the threshold. 50 % = the Wing F670 law; 0..100 % scales the
//!   gm slope 1.25..0.75, the knee 0.5..1.5 x and shifts the threshold +3..-3 dB [H amounts].
//! * Balance (same source): the push-pull bias-current balance; centre = calibrated, minimum attack
//!   "thud"; either side adds a thud of opposite polarity. Modelled as the control-voltage change
//!   leaking into the audio (GR in dB high-passed at [`FAC_THUD_HP_HZ`], [`FAC_THUD_PER_DB`] at
//!   +-100 %) plus push-pull asymmetry (even harmonics) in the tube stage [H amounts]. Note the
//!   schema default is 55 (not calibrated).
//! * Tube stage: Wing F670 push-pull (drive 0.25, mild odd harmonics), DC transparent.

use x32_dsp::gain::{db_to_lin, db_to_lin_fast};
use x32_dsp::smooth::{one_pole_coeff, OnePoleSmoother};

use super::{knee, solve_feedback, Core, Shell, TubeCh, TubeParams};
use crate::fx::{ParamBank, TypeSpec};

/// Attack per Time position (s), Fairchild 670 manual table.
pub const ATTACK_S: [f64; 6] = [0.2e-3, 0.2e-3, 0.4e-3, 0.4e-3, 0.4e-3, 0.2e-3];
/// Release per Time position (s) (single peaks for 5 and 6).
pub const RELEASE_S: [f64; 6] = [0.3, 0.8, 2.0, 5.0, 2.0, 0.3];
/// Positions 5 / 6: release after multiple peaks (s).
pub const MULTI_RELEASE_S: f64 = 10.0;
/// Position 6: release after a consistently high average level (s).
pub const SUSTAINED_RELEASE_S: f64 = 25.0;
/// Charge times of the programme-dependent stages \[H].
pub const MULTI_CHARGE_S: f64 = 0.1;
pub const SUSTAINED_CHARGE_S: f64 = 2.0;
/// gm law slope (dB GR per unit threshold excess) at DCBias 50 % \[H].
pub const GM_DB: f64 = 10.0;
/// Knee width (threshold units) at DCBias 50 % \[H].
pub const KNEE: f64 = 0.5;
/// GR ceiling (dB).
pub const GR_MAX_DB: f64 = 40.0;
/// Threshold law (dBFS at the cell output) \[H].
pub const THR_AT_0: f64 = 6.0;
pub const THR_PER_STEP: f64 = 3.6;
/// Threshold shift over the DCBias range (dB, lower at 100 %) \[H].
pub const BIAS_THR_DB: f64 = 6.0;
/// Cell / amplifier gain inside the loop (dB) [H, module docs].
pub const FAC_AMP_DB: f32 = 16.5;
/// Push-pull tube stage drive and asymmetry at Balance +-100 % \[H].
pub const TUBE_DRIVE: f64 = 0.25;
pub const BALANCE_ASYM: f64 = 0.25;
/// Balance thud: linear amplitude per dB of control-voltage change at +-100 % \[H], and its
/// high-pass corner (output transformer / coupling) \[H].
pub const FAC_THUD_PER_DB: f32 = 0.004;
pub const FAC_THUD_HP_HZ: f64 = 10.0;
/// In / out gain de-zipper time constant (s).
pub const GAIN_SMOOTH_S: f64 = 0.010;

/// Up to three parallel RC stages on the control voltage (Wing F670 `Cascade`): each charges
/// only while the rectifier drives it (stage 0 with the attack constant, 1-2 with their charge
/// constants) and discharges with its own release; GR = the largest, so single peaks release fast
/// and multiple peaks / a sustained level slowly (670 positions 5 and 6).
#[derive(Clone, Copy, Debug, Default)]
struct Cascade {
    n: usize,
    att: f64,
    charge: [f64; 3],
    rel: [f64; 3],
    s: [f64; 3],
}

impl Cascade {
    #[inline]
    fn tick(&mut self, target: f64) -> f64 {
        let mut out = 0.0f64;
        for i in 0..self.n {
            let s = self.s[i];
            let c = if target > s {
                if i == 0 {
                    self.att
                } else {
                    self.charge[i]
                }
            } else {
                self.rel[i]
            };
            let mut s = target + c * (s - target);
            if s < 1e-30 {
                s = 0.0;
            }
            self.s[i] = s;
            out = out.max(s);
        }
        out
    }
}

/// The Fair core (stereo-linked, or one channel).
pub struct Fair {
    fs: f64,
    colour: bool,
    /// Clamped parameters `in thr time bias out balance`.
    v: [f64; 6],
    pre: OnePoleSmoother,
    post: OnePoleSmoother,
    inv_vthr: f32,
    gm_db: f64,
    knee_w: f64,
    cascade: Cascade,
    thud_k: f32,
    thud_c: f64,
    tube: Option<TubeParams>,
    // state
    g_prev: f32,
    gr_now: f32,
    cv_prev: f64,
    thud_y: f64,
    tube_ch: [TubeCh; 2],
}

/// A stereo `FAC` (Shell with defaults committed). Allocates.
pub fn stereo(fs: f64, max_block: usize) -> Shell<Fair> {
    let spec = TypeSpec::by_token("FAC").expect("FAC");
    Shell::new(ParamBank::new(spec), Fair::new(fs), true, fs, max_block)
}

/// One channel with the positions of `FAC` (a `FAC1M` half) or of half A of `FAC2`. Allocates.
pub fn half(token: &str, fs: f64, max_block: usize) -> Shell<Fair> {
    let spec = TypeSpec::by_token(token).expect("FAC type");
    let bank = if token == "FAC2" {
        ParamBank::half(spec)
    } else {
        ParamBank::new(spec)
    };
    Shell::new(bank, Fair::new(fs), false, fs, max_block)
}

impl Fair {
    /// A core at `fs` (parameters applied by the shell).
    pub fn new(fs: f64) -> Self {
        Self {
            fs,
            colour: true,
            v: [-8.0, 5.0, 2.0, 50.0, -8.5, 0.0],
            pre: OnePoleSmoother::new(1.0, GAIN_SMOOTH_S, fs),
            post: OnePoleSmoother::new(1.0, GAIN_SMOOTH_S, fs),
            inv_vthr: 1.0,
            gm_db: GM_DB,
            knee_w: KNEE,
            cascade: Cascade::default(),
            thud_k: 0.0,
            thud_c: 0.0,
            tube: None,
            g_prev: 1.0,
            gr_now: 0.0,
            cv_prev: 0.0,
            thud_y: 0.0,
            tube_ch: [TubeCh::default(); 2],
        }
    }

    /// Enable / disable the tube stage and the balance thud (analysis hook; on by default).
    pub fn set_colour(&mut self, on: bool) {
        self.colour = on;
        self.derive();
    }

    /// Threshold (dBFS at the cell output).
    pub fn threshold_dbfs(&self) -> f64 {
        -20.0 * (self.inv_vthr as f64).log10()
    }

    /// Steady-state output level (dBFS) for a DC input level (dBFS): the law the DSP settles to
    /// (feedback fixed point; the tube stage and the thud pass DC unchanged).
    pub fn static_out_db(&self, in_db: f64) -> f64 {
        let x = in_db + self.v[0] + FAC_AMP_DB as f64;
        let (gm, iv, kw) = (self.gm_db, self.inv_vthr as f64, self.knee_w);
        let gr = solve_feedback(GR_MAX_DB, |gr| {
            let e = 10f64.powf((x - gr) / 20.0) * iv;
            (gm * knee(e - 1.0, kw)).min(GR_MAX_DB)
        });
        x - gr + self.v[4]
    }

    fn derive(&mut self) {
        let [inp, thr, time, bias, out, bal] = self.v;
        let fs = self.fs;
        let c = |tau: f64| one_pole_coeff(tau, fs);
        self.pre.set_target(db_to_lin(inp as f32 + FAC_AMP_DB));
        self.post.set_target(db_to_lin(out as f32));
        let b = bias / 100.0;
        let thr_db = THR_AT_0 - THR_PER_STEP * thr - BIAS_THR_DB * (b - 0.5);
        self.inv_vthr = 10f64.powf(-thr_db / 20.0) as f32;
        self.gm_db = GM_DB * (1.25 - 0.5 * b);
        self.knee_w = KNEE * (0.5 + b);
        let pos = (time.round() as usize).clamp(1, 6) - 1;
        let cas = &mut self.cascade;
        cas.att = c(ATTACK_S[pos]);
        cas.rel[0] = c(RELEASE_S[pos]);
        cas.n = match pos {
            4 => 2,
            5 => 3,
            _ => 1,
        };
        cas.charge[1] = c(MULTI_CHARGE_S);
        cas.rel[1] = c(MULTI_RELEASE_S);
        cas.charge[2] = c(SUSTAINED_CHARGE_S);
        cas.rel[2] = c(SUSTAINED_RELEASE_S);
        for i in cas.n..3 {
            cas.s[i] = 0.0;
        }
        let bal = bal / 100.0;
        self.thud_k = if self.colour {
            FAC_THUD_PER_DB * bal as f32
        } else {
            0.0
        };
        self.thud_c = c(1.0 / (2.0 * core::f64::consts::PI * FAC_THUD_HP_HZ));
        self.tube = self
            .colour
            .then(|| TubeParams::new(TUBE_DRIVE, BALANCE_ASYM * bal, fs));
    }

    fn run<const ST: bool>(&mut self, l: &mut [f32], r: &mut [f32]) {
        let (iv, gm, kw) = (self.inv_vthr, self.gm_db, self.knee_w);
        let (thud_k, thud_c) = (self.thud_k, self.thud_c);
        let tube = self.tube;
        for i in 0..l.len() {
            let pre = self.pre.tick();
            let post = self.post.tick();
            let xl = l[i] * pre;
            let xr = if ST { r[i] * pre } else { 0.0 };
            let g = self.g_prev;
            let e = if ST {
                (xl * g).abs().max((xr * g).abs())
            } else {
                (xl * g).abs()
            } * iv;
            let target = (gm * knee(e as f64 - 1.0, kw)).min(GR_MAX_DB);
            let gr = self.cascade.tick(target);
            let g = db_to_lin_fast(-gr as f32);
            self.g_prev = g;
            self.gr_now = gr as f32;
            // balance thud: high-passed control voltage
            let mut ty = thud_c * (self.thud_y + gr - self.cv_prev);
            if ty.abs() < 1e-20 {
                ty = 0.0;
            }
            self.thud_y = ty;
            self.cv_prev = gr;
            let th = thud_k * ty as f32;
            let mut yl = xl * g + th;
            let mut yr = xr * g + th;
            if let Some(p) = tube {
                yl = self.tube_ch[0].tick(&p, yl);
                if ST {
                    yr = self.tube_ch[1].tick(&p, yr);
                }
            }
            l[i] = yl * post;
            if ST {
                r[i] = yr * post;
            }
        }
    }
}

impl Core for Fair {
    fn apply(&mut self, p: &ParamBank) {
        self.v = [
            (p.get(1) as f64).clamp(-20.0, 0.0),
            (p.get(2) as f64).clamp(0.0, 10.0),
            (p.get(3) as f64).clamp(1.0, 6.0),
            (p.get(4) as f64).clamp(0.0, 100.0),
            (p.get(5) as f64).clamp(-18.0, 6.0),
            (p.get(6) as f64).clamp(-100.0, 100.0),
        ];
        self.derive();
    }

    fn reset(&mut self) {
        self.pre.reset(self.pre.target());
        self.post.reset(self.post.target());
        self.cascade.s = [0.0; 3];
        self.g_prev = 1.0;
        self.gr_now = 0.0;
        self.cv_prev = 0.0;
        self.thud_y = 0.0;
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

    /// A one-channel Fair with `(position, value)` overrides, committed and reset.
    fn model(params: &[(u16, f32)], colour: bool) -> Shell<Fair> {
        let mut m = half("FAC", FS, 64);
        for &(p, v) in params {
            m.set_param(p, v);
        }
        m.commit();
        m.core_mut().set_colour(colour);
        m.reset();
        m
    }

    fn dc(db: f64) -> f32 {
        10f64.powf(db / 20.0) as f32
    }

    /// Run a piecewise-constant DC sequence `(dBFS, s)`; returns the gain trajectory (dB, incl.
    /// in / out gains).
    fn run_levels(m: &mut Shell<Fair>, seq: &[(f64, f64)]) -> Vec<f64> {
        let mut x = Vec::new();
        for &(l, s) in seq {
            x.extend(std::iter::repeat_n(dc(l), (s * FS) as usize));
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

    /// Seconds after `from` until the GR (relative to `g0` dB = none) shrinks to `1 - frac`.
    fn recovery_s(g: &[f64], from: usize, g0: f64, frac: f64) -> Option<f64> {
        let gr0 = g0 - g[from - 1];
        g[from..]
            .iter()
            .position(|&v| g0 - v <= (1.0 - frac) * gr0)
            .map(|i| i as f64 / FS)
    }

    #[test]
    fn defaults_unity_below_threshold_and_dsp_settles_to_the_law() {
        let mut m = model(&[], false);
        // In -8 + amp 16.5 + Out -8.5 = 0 dB
        assert!((m.core().static_out_db(-50.0) + 50.0).abs() < 1e-3);
        assert!((m.core().threshold_dbfs() + 12.0).abs() < 1e-4);
        for l in [-30.0, -15.0, -5.0, 0.0] {
            let g = run_levels(&mut m, &[(l, 1.0)]);
            let meas = l + g.last().unwrap();
            let law = m.core().static_out_db(l);
            assert!((meas - law).abs() < 0.1, "{l}: {meas} vs {law}");
        }
    }

    #[test]
    fn vari_mu_knee_ratio_rises_with_gr() {
        let m = model(&[], false);
        let c = m.core();
        let ratio = |l: f64| 0.1 / (c.static_out_db(l + 0.1) - c.static_out_db(l));
        let gr = |l: f64| l - c.static_out_db(l);
        let mut last = 0.0;
        for l in [-24.0, -21.0, -18.0, -14.0, -8.0, 0.0, 10.0] {
            let r = ratio(l);
            assert!(r > last, "ratio not increasing at {l}: {r}");
            last = r;
        }
        assert!(ratio(-26.0) < 1.3, "about 1:1 below the knee");
        let l20 = (0..800)
            .map(|i| -25.0 + i as f64 * 0.1)
            .find(|&l| gr(l) >= 20.0)
            .unwrap();
        assert!(ratio(l20) > 4.0, "{}", ratio(l20));
    }

    #[test]
    fn controls_move_the_curve_as_documented() {
        let gr_at = |params: &[(u16, f32)], l: f64| {
            let m = model(params, false);
            let c = m.core();
            l + c.static_out_db(-100.0) + 100.0 - c.static_out_db(l)
        };
        let base = gr_at(&[], -10.0);
        assert!(base > 3.0, "{base}");
        // more input gain: more GR; more threshold: more GR
        assert!(gr_at(&[(1, 0.0)], -10.0) > base + 3.0);
        assert!(gr_at(&[(2, 8.0)], -10.0) > base + 3.0);
        assert!(gr_at(&[(2, 0.0)], -10.0) < 0.01);
        // DCBias clockwise: lower threshold (GR starts earlier) but lower ratio (less GR when hot)
        let onset = |b: f32| {
            (0..600)
                .map(|i| -40.0 + i as f64 * 0.1)
                .find(|&l| gr_at(&[(4, b)], l) > 0.5)
                .unwrap()
        };
        assert!(
            onset(100.0) < onset(0.0) - 2.0,
            "{} {}",
            onset(100.0),
            onset(0.0)
        );
        // ... and a lower ratio at the same amount of GR (10 dB)
        let ratio_at_10db_gr = |b: f32| {
            let m = model(&[(4, b)], false);
            let c = m.core();
            let g0 = c.static_out_db(-100.0) + 100.0;
            let l = (0..1200)
                .map(|i| -40.0 + i as f64 * 0.05)
                .find(|&l| l + g0 - c.static_out_db(l) >= 10.0)
                .unwrap();
            0.1 / (c.static_out_db(l + 0.1) - c.static_out_db(l))
        };
        assert!(ratio_at_10db_gr(100.0) < ratio_at_10db_gr(0.0) - 0.2);
        // Out gain is post: shifts the output only
        let m = model(&[(5, 6.0)], false);
        let n = model(&[], false);
        assert!((m.core().static_out_db(-3.0) - n.core().static_out_db(-3.0) - 14.5).abs() < 1e-6);
    }

    #[test]
    fn time_positions_1_to_4_release_with_published_constants() {
        for pos in 1..=4usize {
            let mut m = model(&[(3, pos as f32), (1, 0.0), (2, 6.0)], false);
            let rel = RELEASE_S[pos - 1];
            let g0 = 8.0; // In 0 + amp 16.5 + Out -8.5 below threshold
            let g = run_levels(&mut m, &[(-60.0, 0.05), (0.0, 0.5), (-90.0, 4.0 * rel)]);
            let at = (0.05 * FS) as usize;
            // attack: most of the GR within a few attack constants
            let fin = g[(0.55 * FS) as usize - 1];
            let hit = g[at..]
                .iter()
                .position(|&v| (g0 - v) >= 0.632 * (g0 - fin))
                .unwrap() as f64
                / FS;
            assert!(hit < 5.0 * ATTACK_S[pos - 1], "pos {pos}: attack {hit}");
            let t = recovery_s(&g, (0.55 * FS) as usize, g0, 0.632).unwrap();
            assert!(
                (t - rel).abs() < 0.05 * rel,
                "pos {pos}: release {t} vs {rel}"
            );
        }
    }

    #[test]
    fn positions_5_and_6_are_programme_dependent() {
        let g0 = 8.0;
        let mut m = model(&[(3, 6.0), (1, 0.0), (2, 6.0)], false);
        let single = {
            let g = run_levels(&mut m, &[(0.0, 0.02), (-90.0, 3.0)]);
            recovery_s(&g, (0.02 * FS) as usize, g0, 0.632).unwrap()
        };
        assert!((single - 0.3).abs() < 0.08, "single peak {single}");
        let multi = {
            let mut seq = Vec::new();
            for _ in 0..8 {
                seq.push((0.0, 0.02));
                seq.push((-90.0, 0.13));
            }
            seq.pop();
            seq.push((-90.0, 40.0));
            let g = run_levels(&mut m, &seq);
            recovery_s(&g, ((8.0 * 0.15 - 0.13) * FS) as usize, g0, 0.632).unwrap()
        };
        assert!(multi > 5.0 * single, "multiple peaks {multi}");
        let sustained = {
            let g = run_levels(&mut m, &[(0.0, 15.0), (-90.0, 45.0)]);
            recovery_s(&g, (15.0 * FS) as usize, g0, 0.632).unwrap()
        };
        assert!(
            sustained > 1.3 * multi && sustained > 10.0,
            "{sustained} {multi}"
        );
        let mut m = model(&[(3, 5.0), (1, 0.0), (2, 6.0)], false);
        let g = run_levels(&mut m, &[(0.0, 0.02), (-90.0, 8.0)]);
        let t = recovery_s(&g, (0.02 * FS) as usize, g0, 0.632).unwrap();
        assert!((t - 2.0).abs() < 0.3, "pos 5 single {t}");
        let g = run_levels(&mut m, &[(0.0, 5.0), (-90.0, 30.0)]);
        let tl = recovery_s(&g, (5.0 * FS) as usize, g0, 0.632).unwrap();
        assert!(tl > 6.0, "pos 5 sustained {tl}");
    }

    #[test]
    fn balance_centre_has_no_thud_and_sides_have_opposite_polarity() {
        // a burst into silence-level DC: the thud is the output deviation on the attack
        let thud = |bal: f32| {
            let mut m = model(&[(6, bal), (1, 0.0), (2, 8.0)], true);
            let x: Vec<f32> = (0..4800)
                .map(|i| if i < 2400 { 1e-4 } else { 0.5 })
                .collect();
            let mut y = x.clone();
            m.reset();
            for c in y.chunks_mut(64) {
                m.process_mono(c);
            }
            // the cell gain settles quickly; compare with the colour-free output
            let mut n = model(&[(6, 0.0), (1, 0.0), (2, 8.0)], true);
            let mut z = x.clone();
            n.reset();
            for c in z.chunks_mut(64) {
                n.process_mono(c);
            }
            y[2400..2900]
                .iter()
                .zip(&z[2400..2900])
                .map(|(a, b)| (a - b) as f64)
                .sum::<f64>()
        };
        let (neg, pos) = (thud(-100.0), thud(100.0));
        assert!(neg.signum() != pos.signum(), "{neg} {pos}");
        assert!(neg.abs() > 0.1 && pos.abs() > 0.1, "{neg} {pos}");
    }

    #[test]
    fn on_off_bypasses_bit_exact() {
        let mut m = model(&[(0, 0.0)], true);
        let mut x: Vec<f32> = (0..64).map(|i| (i as f32 * 0.3).sin()).collect();
        let want = x.clone();
        m.process_mono(&mut x);
        assert_eq!(x, want);
        assert_eq!(m.gain_reduction_db(), 0.0);
    }
}
