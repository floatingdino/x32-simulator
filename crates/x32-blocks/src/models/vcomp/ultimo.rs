//! Ultimo Compressor (`ULC`, `ULC2` halves): UREI 1176LN FET compressor. Forked from
//! wing-simulator wing-blocks `models/comp_fet.rs` @ 957b406 (`76LA`; the NSTR model and the
//! external side chain removed, generalised to one or two channels).
//!
//! Audio runs at 2x oversampling (linear-phase half-band); the control path (detector, static curve,
//! ballistics) at 8x (384 kHz at 48 kHz, [`CTRL_SUB`]) on a half-band-interpolated key, its GR low-pass decimated
//! back to 2x and time-aligned with an equal audio delay. Latency [`LATENCY`] = 39 + 14 = 53 samples.
//! ```text
//! x -> InGain drive -> 2x up ------------------------------------------> delay -> x GR gain cell
//!                         \-> 4x up -> |peak| key (max L/R) -> dB -> static curve (fixed threshold,
//!      ratio knee / offset, ALL dip) -> dB ballistics (programme-dependent release, ALL overshoot)
//!      @8x -> GR FIR + decimate ------------------------------------------------------^
//! gain cell -> FET 2nd harmonic -> OutGain -> class-A output stage -> 2x down -> DC blocker -> y
//! ```
//!
//! Positions (half / `ULC`): 0 On, 1 InGain -48..0 dB, 2 OutGain -48..0 dB, 3 Attack 1..7,
//! 4 Release 1..7, 5 Ratio index (4, 8, 12, 20, ALL).
//!
//! X32 laws (Drew Brashler, "Behringer X32 Effects Tutorial - Ultimo Compressor", 2016):
//! * InGain sets the drive into a fixed threshold; unity at -33 dB, where a -15 dBFS signal starts
//!   to compress -> drive `In + 33` dB, threshold [`THR_DBFS`] -10 dBFS at 4:1 (knee 10 dB, so the
//!   onset is -15 dBFS).
//! * OutGain is post make-up, dB for dB, unity at -21 dB -> make-up `Out + 21` dB.
//! * Attack / Release 1..7, higher = faster (1176 knobs): published 1176LN 800..20 µs and
//!   1100..50 ms, mapped geometrically (Wing 76LA) [published endpoints, H law].
//! * Ratio 4/8 compress, 12/20/ALL limit; ALL ≈ 12..20:1 and adds about +1 dB through the effect
//!   -> Wing 76LA ALL (20:1 with a rolled-over dip, transient overshoot, FET bias x3) plus
//!   [`ALL_GAIN_DB`].
//! * Threshold offsets / knee widths per ratio, programme-dependent release, colouration: Wing
//!   76LA [H, listed there].

#[cfg(target_arch = "aarch64")]
use x32_dsp::gain::lin_to_db_fast4;
use x32_dsp::gain::{db_to_lin, db_to_lin_fast, lin_to_db_fast};
use x32_dsp::oversample::{Oversampler2x, Oversampler4x};
use x32_dsp::smooth::{one_pole_coeff, OnePoleSmoother};

use super::{Core, Shell};
use crate::fx::{ParamBank, TypeSpec};

/// Oversampling factor of the gain cell and colouration.
pub const OS: usize = 2;
/// Control sub-steps per oversampled sample (control rate = fs * OS * CTRL_SUB = 384 kHz at
/// 48 kHz). Wing's 76LA runs 8 (768 kHz); its measurements put the worst-case 10 kHz aliasing at
/// -86 dBc with a half-band key at 384 kHz vs -100 dBc at 768 kHz, so X32 halves the control-path
/// cost (ULC2 runs two independent paths) for an inaudible difference (tested < -80 dBc).
pub const CTRL_SUB: usize = 4;
/// GR decimation FIR (Kaiser sinc at the control rate): length (same transition width as Wing's 83
/// taps at twice the rate), cut-off, beta.
pub const GR_FIR_LEN: usize = 43;
pub const GR_FIR_CUTOFF_HZ: f64 = 30_000.0;
pub const GR_FIR_BETA: f64 = 9.0;
/// Group delay (control samples) of the 2x -> 8x key interpolator (`Oversampler4x` on the 2x
/// signal: half-band stages of 79 / 27 taps, 39 / 13 samples at their output rates 4x / 8x).
pub const KEY_UP_DELAY_CTL: usize = 2 * 39 + 13;
const AUDIO_DELAY_OS: usize = (KEY_UP_DELAY_CTL + (GR_FIR_LEN - 1) / 2) / CTRL_SUB;
const _: () = assert!(AUDIO_DELAY_OS * CTRL_SUB == KEY_UP_DELAY_CTL + (GR_FIR_LEN - 1) / 2);
const _: () = assert!(AUDIO_DELAY_OS.is_multiple_of(OS));
/// Model latency (base-rate samples): the 2x oversampler round trip (39) + the control-path
/// alignment delay (14).
pub const LATENCY: usize = 39 + AUDIO_DELAY_OS / OS;

/// 1176LN attack at knob 1 (slowest) / 7 (fastest), release likewise (s).
pub const ATTACK_SLOW_S: f64 = 800e-6;
pub const ATTACK_FAST_S: f64 = 20e-6;
pub const RELEASE_SLOW_S: f64 = 1.1;
pub const RELEASE_FAST_S: f64 = 0.050;
/// InGain / OutGain values of 0 dB drive / make-up (X32 measured).
pub const IN_UNITY_DB: f32 = -33.0;
pub const OUT_UNITY_DB: f32 = -21.0;
/// Fixed threshold (dBFS at the cell, 4:1 knee centre).
pub const THR_DBFS: f32 = -10.0;
/// Ratio buttons.
pub const RATIOS: [f32; 4] = [4.0, 8.0, 12.0, 20.0];
/// Threshold offset (dB) and knee width (dB) per button (index 4 = ALL) [H, Wing 76LA].
pub const THR_OFFSET_DB: [f32; 5] = [0.0, 2.0, 3.0, 4.0, 4.0];
pub const KNEE_DB: [f32; 5] = [10.0, 6.0, 4.0, 2.0, 2.0];
/// ALL buttons: ratio, dip, overshoot (Wing 76LA) [H].
pub const ALL_RATIO: f32 = 20.0;
pub const ALL_DIP_SLOPE: f32 = 0.3;
pub const ALL_DIP_SCALE_DB: f32 = 8.0;
pub const ALL_OVERSHOOT: f32 = 0.5;
pub const ALL_OVERSHOOT_TAU_S: f64 = 0.010;
/// ALL buttons: extra level through the effect (X32 measured, about +1 dB).
pub const ALL_GAIN_DB: f32 = 1.0;
/// Programme-dependent release (Wing 76LA) [H].
pub const PD_HIST_TAU_S: f64 = 0.3;
pub const PD_MIN: f32 = 0.5;
/// FET 2nd harmonic, its GR dependence and the ALL bias factor [H].
pub const FET_K2: f32 = 0.01;
pub const FET_GR_HALF_DB: f32 = 6.0;
pub const ALL_BIAS: f32 = 3.0;
/// Class-A output stage: 2nd-harmonic coefficient and soft-saturation headroom [H].
pub const OUT_K2: f32 = 0.004;
pub const OUT_HEADROOM: f32 = 4.0;
/// DC blocker corner (Hz), gain de-zipper (s), GR ceiling (dB).
pub const DC_BLOCK_HZ: f64 = 2.0;
pub const GAIN_SMOOTH_S: f64 = 0.010;
pub const GR_MAX_DB: f32 = 80.0;
const KEY_FLOOR: f32 = 1e-12;

/// Attack time constant (s) for knob 1..7 (7 = fastest).
pub fn attack_s(knob: f32) -> f64 {
    let t = ((knob.clamp(1.0, 7.0) - 1.0) / 6.0) as f64;
    ATTACK_SLOW_S * (ATTACK_FAST_S / ATTACK_SLOW_S).powf(t)
}

/// Release time constant (s) for knob 1..7 (7 = fastest).
pub fn release_s(knob: f32) -> f64 {
    let t = ((knob.clamp(1.0, 7.0) - 1.0) / 6.0) as f64;
    RELEASE_SLOW_S * (RELEASE_FAST_S / RELEASE_SLOW_S).powf(t)
}

/// Static gain computer: quadratic soft knee around `thr`, slope `1 - 1/ratio`, optional ALL dip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Curve {
    pub thr_db: f32,
    pub slope: f32,
    pub knee_db: f32,
    pub dip_slope: f32,
    pub dip_scale_db: f32,
}

impl Curve {
    /// Gain reduction (dB, >= 0) for a detected level (dBFS at the cell).
    #[inline]
    pub fn gr(&self, level_db: f32) -> f32 {
        let d = level_db - self.thr_db;
        let w = self.knee_db;
        let base = if w <= 0.0 {
            self.slope * d.max(0.0)
        } else if d <= -0.5 * w {
            0.0
        } else if d < 0.5 * w {
            let e = d + 0.5 * w;
            self.slope * e * e / (2.0 * w)
        } else {
            self.slope * d
        };
        let dip = if self.dip_slope > 0.0 && d > 0.0 {
            let u = d / self.dip_scale_db;
            self.dip_slope
                * self.dip_scale_db
                * (1.0 - db_to_lin_fast(-u * (20.0 / core::f32::consts::LN_10)))
        } else {
            0.0
        };
        (base + dip).min(GR_MAX_DB)
    }
}

/// Output-stage soft saturation `zc - zc^3 / (3 H^2) + a2 zc^2`, `zc = clamp(z, -H, H)`.
#[inline(always)]
fn saturate(z: f32, h: f32, inv3h2: f32, a2: f32) -> f32 {
    let zc = z.clamp(-h, h);
    zc - zc * zc * zc * inv3h2 + a2 * zc * zc
}

/// The Ultimo core (stereo-linked, or one channel; 2x oversampled).
pub struct Ultimo {
    fs: f64,
    colour: bool,
    /// Clamped parameters `in out att rel ratio-index`.
    v: [f32; 5],
    curve: Curve,
    drive_db: f32,
    out_db: f32,
    att_s: f64,
    rel_s: f64,
    att_c: f64,
    rel_rate: f64,
    hist_c: f64,
    overshoot: f32,
    ov_c: f64,
    fet_k: f32,
    out_inv3h2: f32,
    inv_thr: f32,
    dc_r: f32,
    // state
    gr: f64,
    hist: f64,
    ov_slow: f64,
    rel_c_dyn: f64,
    gr_now: f32,
    dc_x: [f32; 2],
    dc_y: [f32; 2],
    drive: OnePoleSmoother,
    out_g: OnePoleSmoother,
    // oversampling (allocated in `new`)
    max_block: usize,
    os: [Oversampler2x; 2],
    pre: [Vec<f32>; 2],
    hi: [Vec<f32>; 2],
    kos: [Oversampler4x; 2],
    khi: [Vec<f32>; 2],
    gr_taps: Vec<f32>,
    ctl: Vec<f32>,
    /// Control-rate GR, newest first: `[chunk reversed | GR_FIR_LEN - 1 history]`.
    gr_win: Vec<f32>,
    adly: [[f32; AUDIO_DELAY_OS]; 2],
    adly_pos: usize,
}

/// A stereo `ULC`. Allocates.
pub fn stereo(fs: f64, max_block: usize) -> Shell<Ultimo> {
    let spec = TypeSpec::by_token("ULC").expect("ULC");
    Shell::new(
        ParamBank::new(spec),
        Ultimo::new(fs, max_block),
        true,
        fs,
        max_block,
    )
}

/// One `ULC2` half. Allocates.
pub fn half(fs: f64, max_block: usize) -> Shell<Ultimo> {
    let spec = TypeSpec::by_token("ULC2").expect("ULC2");
    Shell::new(
        ParamBank::half(spec),
        Ultimo::new(fs, max_block),
        false,
        fs,
        max_block,
    )
}

impl Ultimo {
    /// A core at `fs` for chunks up to `max_block`. Allocates.
    pub fn new(fs: f64, max_block: usize) -> Self {
        let mb = max_block.max(1);
        let fs_ctl = fs * (OS * CTRL_SUB) as f64;
        let mut m = Self {
            fs,
            colour: true,
            v: [-24.0, -23.0, 3.7, 1.9, 0.0],
            curve: Curve {
                thr_db: THR_DBFS,
                slope: 0.75,
                knee_db: KNEE_DB[0],
                dip_slope: 0.0,
                dip_scale_db: 1.0,
            },
            drive_db: 0.0,
            out_db: 0.0,
            att_s: 0.0,
            rel_s: 0.0,
            att_c: 0.0,
            rel_rate: 0.0,
            hist_c: 0.0,
            overshoot: 0.0,
            ov_c: 0.0,
            fet_k: 0.0,
            out_inv3h2: 1.0 / (3.0 * OUT_HEADROOM * OUT_HEADROOM),
            inv_thr: 1.0,
            dc_r: one_pole_coeff(1.0 / (2.0 * core::f64::consts::PI * DC_BLOCK_HZ), fs) as f32,
            gr: 0.0,
            hist: 0.0,
            ov_slow: 0.0,
            rel_c_dyn: 0.0,
            gr_now: 0.0,
            dc_x: [0.0; 2],
            dc_y: [0.0; 2],
            drive: OnePoleSmoother::new(1.0, GAIN_SMOOTH_S, fs),
            out_g: OnePoleSmoother::new(1.0, GAIN_SMOOTH_S, fs * OS as f64),
            max_block: mb,
            os: [Oversampler2x::new(mb), Oversampler2x::new(mb)],
            pre: [vec![0.0; mb], vec![0.0; mb]],
            hi: [vec![0.0; OS * mb], vec![0.0; OS * mb]],
            kos: [Oversampler4x::new(OS * mb), Oversampler4x::new(OS * mb)],
            khi: [vec![0.0; OS * CTRL_SUB * mb], vec![0.0; OS * CTRL_SUB * mb]],
            gr_taps: gr_fir_taps(fs_ctl),
            ctl: vec![0.0; OS * CTRL_SUB * mb],
            gr_win: vec![0.0; OS * CTRL_SUB * mb + GR_FIR_LEN - 1],
            adly: [[0.0; AUDIO_DELAY_OS]; 2],
            adly_pos: 0,
        };
        m.derive();
        m.reset();
        m
    }

    /// Enable / disable the colouration (FET term, output stage, DC blocker); off leaves the pure
    /// dynamics law (analysis hook; on by default).
    pub fn set_colour(&mut self, on: bool) {
        self.colour = on;
    }

    /// Current static curve (cell levels, dBFS).
    pub fn curve(&self) -> Curve {
        self.curve
    }

    /// Input drive / output make-up (dB) of the current knobs.
    pub fn gains_db(&self) -> (f32, f32) {
        (self.drive_db, self.out_db)
    }

    /// Attack / release time constants (s) of the current knobs.
    pub fn times_s(&self) -> (f64, f64) {
        (self.att_s, self.rel_s)
    }

    /// Static output level (dBFS) for a steady input peak level, colouration ignored.
    pub fn static_out_db(&self, in_db: f32) -> f32 {
        let cell = in_db + self.drive_db;
        cell - self.curve.gr(cell) + self.out_db
    }

    fn derive(&mut self) {
        let fs_ctl = self.fs * (OS * CTRL_SUB) as f64;
        let c = |tau: f64| one_pole_coeff(tau, fs_ctl);
        let v = self.v;
        let ri = (v[4] as usize).min(4);
        let all = ri >= RATIOS.len();
        self.drive_db = v[0] - IN_UNITY_DB;
        self.out_db = v[1] - OUT_UNITY_DB + if all { ALL_GAIN_DB } else { 0.0 };
        self.att_s = attack_s(v[2]);
        self.rel_s = release_s(v[3]);
        let ratio = if all { ALL_RATIO } else { RATIOS[ri] };
        let thr = THR_DBFS + THR_OFFSET_DB[ri];
        self.curve = Curve {
            thr_db: thr,
            slope: 1.0 - 1.0 / ratio,
            knee_db: KNEE_DB[ri],
            dip_slope: if all { ALL_DIP_SLOPE } else { 0.0 },
            dip_scale_db: ALL_DIP_SCALE_DB,
        };
        self.overshoot = if all { ALL_OVERSHOOT } else { 0.0 };
        self.fet_k = FET_K2 * if all { ALL_BIAS } else { 1.0 };
        self.inv_thr = 1.0 / db_to_lin(thr);
        self.att_c = c(self.att_s);
        self.rel_rate = 1.0 / (self.rel_s * fs_ctl);
        self.hist_c = c(PD_HIST_TAU_S);
        self.ov_c = c(ALL_OVERSHOOT_TAU_S);
        self.rel_c_dyn = release_coeff(self.rel_rate, self.gr, self.hist);
        self.drive.set_target(db_to_lin(self.drive_db));
        self.out_g.set_target(db_to_lin(self.out_db));
    }

    /// One control-rate detector step for a cell-level key magnitude; returns the GR (dB). Same
    /// arithmetic as `process` (timing tests).
    pub fn detector_step(&mut self, key: f32) -> f32 {
        let target = self.curve.gr(lin_to_db_fast(key.abs().max(KEY_FLOOR))) as f64;
        self.rel_c_dyn = release_coeff(self.rel_rate, self.gr, self.hist);
        let g = self.gr;
        let k = if target > g {
            self.att_c
        } else {
            self.rel_c_dyn
        };
        let g = target + k * (g - target);
        self.gr = g;
        self.hist = g + self.hist_c * (self.hist - g);
        g as f32
    }

    /// Control rate (Hz).
    pub fn control_rate(&self) -> f64 {
        self.fs * (OS * CTRL_SUB) as f64
    }

    /// `ctl[c]` = static-curve GR of `max(|khi_L[c]|, |khi_R[c]|)` (NEON 4 lanes on aarch64,
    /// bit-identical to the scalar path).
    fn targets(&mut self, n_ctl: usize, stereo: bool) {
        let kl = &self.khi[0][..n_ctl];
        let kr = if stereo { &self.khi[1][..n_ctl] } else { kl };
        let cv = self.curve;
        let ctl = &mut self.ctl[..n_ctl];
        #[cfg_attr(not(target_arch = "aarch64"), allow(unused_mut))]
        let mut done = 0;
        #[cfg(target_arch = "aarch64")]
        if cv.dip_slope <= 0.0 {
            // SAFETY: NEON is mandatory on aarch64; all accesses are within `n_ctl` (4 per step).
            unsafe {
                use core::arch::aarch64::*;
                let w = cv.knee_db;
                let (half, neg_half, two_w) = (0.5 * w, -0.5 * w, 2.0 * w);
                let slope = vdupq_n_f32(cv.slope);
                let zero = vdupq_n_f32(0.0);
                while done + 4 <= n_ctl {
                    let i = done;
                    let key = vmaxnmq_f32(
                        vabsq_f32(vld1q_f32(kl.as_ptr().add(i))),
                        vabsq_f32(vld1q_f32(kr.as_ptr().add(i))),
                    );
                    let key = vmaxnmq_f32(key, vdupq_n_f32(KEY_FLOOR));
                    let mut k4 = [0.0f32; 4];
                    vst1q_f32(k4.as_mut_ptr(), key);
                    let lvl = lin_to_db_fast4(k4);
                    let d = vsubq_f32(vld1q_f32(lvl.as_ptr()), vdupq_n_f32(cv.thr_db));
                    let base = if w <= 0.0 {
                        vmulq_f32(slope, vmaxnmq_f32(d, zero))
                    } else {
                        let e = vaddq_f32(d, vdupq_n_f32(half));
                        let knee = vdivq_f32(vmulq_f32(vmulq_f32(slope, e), e), vdupq_n_f32(two_w));
                        let lin = vmulq_f32(slope, d);
                        let upper = vbslq_f32(vcltq_f32(d, vdupq_n_f32(half)), knee, lin);
                        vbslq_f32(vcleq_f32(d, vdupq_n_f32(neg_half)), zero, upper)
                    };
                    let gr = vminnmq_f32(vaddq_f32(base, zero), vdupq_n_f32(GR_MAX_DB));
                    vst1q_f32(ctl.as_mut_ptr().add(i), gr);
                    done += 4;
                }
            }
        }
        for c in done..n_ctl {
            ctl[c] = cv.gr(lin_to_db_fast(kl[c].abs().max(kr[c].abs()).max(KEY_FLOOR)));
        }
    }

    /// Ballistics over the chunk's targets, writing the control-rate GR newest first into `gr_win`.
    fn ballistics(&mut self, n2: usize) {
        let cap = self.ctl.len();
        let (att_c, hist_c, ov_c) = (self.att_c, self.hist_c, self.ov_c);
        let overshoot = self.overshoot as f64;
        let rel_rate = self.rel_rate;
        let (mut g, mut hist, mut ov_slow, mut rel_c_dyn) =
            (self.gr, self.hist, self.ov_slow, self.rel_c_dyn);
        let ctl = &self.ctl;
        let win = &mut self.gr_win;
        for j in 0..n2 {
            rel_c_dyn = release_coeff(rel_rate, g, hist);
            for s in 0..CTRL_SUB {
                let c = CTRL_SUB * j + s;
                let target = ctl[c] as f64;
                let k = if target > g { att_c } else { rel_c_dyn };
                g = target + k * (g - target);
                hist = g + hist_c * (hist - g);
                let out = if overshoot > 0.0 {
                    ov_slow = g + ov_c * (ov_slow - g);
                    g + overshoot * (g - ov_slow).max(0.0)
                } else {
                    g
                };
                win[cap - 1 - c] = out as f32;
            }
        }
        if g < 1e-30 {
            g = 0.0;
        }
        if hist < 1e-30 {
            hist = 0.0;
        }
        if ov_slow < 1e-30 {
            ov_slow = 0.0;
        }
        (self.gr, self.hist, self.ov_slow, self.rel_c_dyn) = (g, hist, ov_slow, rel_c_dyn);
    }

    fn chunk(&mut self, l: &mut [f32], r: Option<&mut [f32]>) {
        let n = l.len();
        let stereo = r.is_some();
        let nch = 1 + stereo as usize;
        let n2 = OS * n;
        let n_ctl = CTRL_SUB * n2;
        match r.as_deref() {
            Some(r) => {
                for i in 0..n {
                    let d = self.drive.tick();
                    self.pre[0][i] = l[i] * d;
                    self.pre[1][i] = r[i] * d;
                }
            }
            None => {
                for i in 0..n {
                    self.pre[0][i] = l[i] * self.drive.tick();
                }
            }
        }
        for ch in 0..nch {
            self.os[ch].upsample(&self.pre[ch][..n], &mut self.hi[ch][..n2]);
            self.kos[ch].upsample(&self.hi[ch][..n2], &mut self.khi[ch][..n_ctl]);
        }
        self.targets(n_ctl, stereo);
        let cap = self.ctl.len();
        self.ballistics(n2);
        let colour = self.colour;
        let (fet_k, inv_thr, inv3h2) = (self.fet_k, self.inv_thr, self.out_inv3h2);
        for j in 0..n2 {
            let c = CTRL_SUB * j + CTRL_SUB - 1;
            let gr = dot(&self.gr_taps, &self.gr_win[cap - 1 - c..]).max(0.0);
            let p = self.adly_pos;
            let g = db_to_lin_fast(-gr);
            let og = self.out_g.tick();
            let depth = gr / (gr + FET_GR_HALF_DB);
            for ch in 0..nch {
                let x = self.adly[ch][p];
                self.adly[ch][p] = self.hi[ch][j];
                let y = x * g;
                self.hi[ch][j] = if colour {
                    let y = y + fet_k * depth * inv_thr * y * y;
                    saturate(y * og, OUT_HEADROOM, inv3h2, OUT_K2)
                } else {
                    y * og
                };
            }
            self.adly_pos = if p + 1 == AUDIO_DELAY_OS { 0 } else { p + 1 };
            self.gr_now = gr;
        }
        self.gr_win
            .copy_within(cap - n_ctl..cap - n_ctl + GR_FIR_LEN - 1, cap);
        self.os[0].downsample(&self.hi[0][..n2], l);
        let mut r = r;
        if let Some(r) = r.as_deref_mut() {
            self.os[1].downsample(&self.hi[1][..n2], r);
        }
        if colour {
            let rr = self.dc_r;
            let mut dc = |ch: usize, buf: &mut [f32]| {
                let (mut x1, mut y1) = (self.dc_x[ch], self.dc_y[ch]);
                for s in buf.iter_mut() {
                    let x = *s;
                    y1 = x - x1 + rr * y1;
                    x1 = x;
                    *s = y1;
                }
                if y1.abs() < 1e-20 {
                    y1 = 0.0;
                }
                self.dc_x[ch] = x1;
                self.dc_y[ch] = y1;
            };
            dc(0, l);
            if let Some(r) = r {
                dc(1, r);
            }
        }
    }
}

impl Core for Ultimo {
    fn apply(&mut self, p: &ParamBank) {
        self.v = [
            p.get(1).clamp(-48.0, 0.0),
            p.get(2).clamp(-48.0, 0.0),
            p.get(3).clamp(1.0, 7.0),
            p.get(4).clamp(1.0, 7.0),
            p.get(5).clamp(0.0, 4.0).round(),
        ];
        self.derive();
    }

    fn reset(&mut self) {
        for o in &mut self.os {
            o.reset();
        }
        for o in &mut self.kos {
            o.reset();
        }
        self.gr = 0.0;
        self.hist = 0.0;
        self.ov_slow = 0.0;
        self.rel_c_dyn = release_coeff(self.rel_rate, 0.0, 0.0);
        self.gr_now = 0.0;
        self.gr_win.fill(0.0);
        self.adly = [[0.0; AUDIO_DELAY_OS]; 2];
        self.adly_pos = 0;
        self.dc_x = [0.0; 2];
        self.dc_y = [0.0; 2];
        self.drive.reset(self.drive.target());
        self.out_g.reset(self.out_g.target());
    }

    fn process(&mut self, l: &mut [f32], r: Option<&mut [f32]>) {
        let mb = self.max_block;
        match r {
            Some(r) => {
                let n = l.len().min(r.len());
                let mut i = 0;
                while i < n {
                    let e = (i + mb).min(n);
                    self.chunk(&mut l[i..e], Some(&mut r[i..e]));
                    i = e;
                }
            }
            None => {
                for c in l.chunks_mut(mb) {
                    self.chunk(c, None);
                }
            }
        }
    }

    fn latency(&self) -> usize {
        LATENCY
    }

    fn gr_db(&self) -> f32 {
        self.gr_now
    }
}

/// Kaiser-windowed sinc low-pass for the GR decimation (unity DC gain), designed at control rate.
fn gr_fir_taps(fc: f64) -> Vec<f32> {
    fn i0(x: f64) -> f64 {
        let (mut sum, mut term, q) = (1.0, 1.0, x * x / 4.0);
        for k in 1..64 {
            term *= q / (k * k) as f64;
            sum += term;
        }
        sum
    }
    let n = GR_FIR_LEN;
    let c = (n - 1) as f64 / 2.0;
    let wc = 2.0 * core::f64::consts::PI * GR_FIR_CUTOFF_HZ / fc;
    let h: Vec<f64> = (0..n)
        .map(|i| {
            let m = i as f64 - c;
            let sinc = if m == 0.0 {
                wc / core::f64::consts::PI
            } else {
                (wc * m).sin() / (core::f64::consts::PI * m)
            };
            let r = m / c;
            sinc * i0(GR_FIR_BETA * (1.0 - r * r).max(0.0).sqrt()) / i0(GR_FIR_BETA)
        })
        .collect();
    let sum: f64 = h.iter().sum();
    h.iter().map(|v| (v / sum) as f32).collect()
}

#[inline(always)]
fn dot(a: &[f32], b: &[f32]) -> f32 {
    x32_dsp::simd::dot_acc4(a, b)
}

/// Programme-dependent release coefficient: published time after sustained GR, up to `1 / PD_MIN`
/// faster after a short transient (history `hist` vs current GR `g`).
#[inline(always)]
fn release_coeff(rel_rate: f64, g: f64, hist: f64) -> f64 {
    let h = if g > 1e-3 { (hist / g).min(1.0) } else { 1.0 };
    rate_coeff(rel_rate / (PD_MIN as f64 + (1.0 - PD_MIN as f64) * h))
}

/// `exp(-rate)` for small per-sample rates by series (rates <= 1/(25 ms * 384 kHz) ~ 1e-4).
#[inline(always)]
fn rate_coeff(rate: f64) -> f64 {
    1.0 - rate * (1.0 - rate * (0.5 - rate * (1.0 / 6.0)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fx::FxModel;

    const FS: f64 = 48_000.0;

    fn model(params: &[(u16, f32)]) -> Shell<Ultimo> {
        let mut m = half(FS, 64);
        for &(p, v) in params {
            m.set_param(p, v);
        }
        m.commit();
        m.reset();
        m
    }

    fn tone(f: f64, amp: f64, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| (amp * (2.0 * core::f64::consts::PI * f * i as f64 / FS).sin()) as f32)
            .collect()
    }

    fn peak(x: &[f32]) -> f64 {
        x.iter().fold(0.0f32, |a, &v| a.max(v.abs())) as f64
    }

    #[test]
    fn knob_maps_hit_published_endpoints() {
        assert!((attack_s(1.0) - 800e-6).abs() < 1e-12);
        assert!((attack_s(7.0) - 20e-6).abs() < 1e-12);
        assert!((release_s(1.0) - 1.1).abs() < 1e-12);
        assert!((release_s(7.0) - 0.05).abs() < 1e-12);
        for k in 1..7 {
            let k = k as f32;
            assert!(attack_s(k + 1.0) < attack_s(k) && release_s(k + 1.0) < release_s(k));
        }
    }

    #[test]
    fn x32_unity_points_and_onset() {
        // In -33 / Out -21: unity below threshold; a -15 dBFS input is the compression onset
        let m = model(&[(1, -33.0), (2, -21.0)]);
        let c = m.core();
        assert!((c.static_out_db(-40.0) + 40.0).abs() < 1e-5);
        assert!((c.static_out_db(-15.0) + 15.0).abs() < 1e-3);
        assert!(c.static_out_db(-10.0) < -10.5);
        // Out dB for dB
        let m2 = model(&[(1, -33.0), (2, -19.0)]);
        assert!((m2.core().static_out_db(-40.0) - c.static_out_db(-40.0) - 2.0).abs() < 1e-5);
        // ALL adds about +1 dB below threshold
        let m3 = model(&[(1, -33.0), (2, -21.0), (5, 4.0)]);
        assert!((m3.core().static_out_db(-40.0) + 39.0).abs() < 1e-5);
    }

    #[test]
    fn static_curves_per_ratio_incl_all() {
        let mut slopes = Vec::new();
        for ri in 0..4 {
            let m = model(&[(1, -33.0), (2, -21.0), (5, ri as f32)]);
            let c = m.core();
            // far above the knee: slope 1/ratio
            let s = (c.static_out_db(20.0) - c.static_out_db(10.0)) / 10.0;
            assert!((s - 1.0 / RATIOS[ri]).abs() < 1e-3, "{ri}: {s}");
            slopes.push(s);
        }
        // ALL: rolled-over dip (output falls just above threshold), then ~20:1
        let m = model(&[(1, -33.0), (2, -21.0), (5, 4.0)]);
        let c = m.core();
        let thr = THR_DBFS + THR_OFFSET_DB[4];
        assert!(c.static_out_db(thr + 6.0) < c.static_out_db(thr + 1.0));
        let far = (c.static_out_db(60.0) - c.static_out_db(50.0)) / 10.0;
        assert!((far - 1.0 / 20.0).abs() < 0.02, "{far}");
    }

    #[test]
    fn dsp_follows_the_static_curve_on_a_tone() {
        for ri in [0.0, 3.0] {
            let mut m = model(&[(1, -20.0), (2, -21.0), (5, ri)]);
            m.core_mut().set_colour(false);
            let mut x = tone(1000.0, 0.5, 48_000);
            for c in x.chunks_mut(64) {
                m.process_mono(c);
            }
            let out = 20.0 * peak(&x[40_000..]).log10();
            let want = m.core().static_out_db(20.0 * 0.5f64.log10() as f32) as f64;
            assert!((out - want).abs() < 0.5, "{ri}: {out} vs {want}");
        }
    }

    #[test]
    fn attack_and_release_time_constants_at_control_rate() {
        for knob in [1.0f32, 4.0, 7.0] {
            let mut m = model(&[(1, -33.0), (3, knob), (4, knob)]);
            let (att, rel) = m.core().times_s();
            let fc = m.core().control_rate();
            let c = m.core_mut();
            // step into 20 dB above threshold: GR reaches 63 % after one attack constant
            let key = 10f32.powf(10.0 / 20.0);
            let target = c.curve().gr(lin_to_db_fast(key)) as f64;
            let mut n = 0usize;
            while (c.detector_step(key) as f64) < 0.632 * target {
                n += 1;
            }
            let t = n as f64 / fc;
            assert!(
                (t - att).abs() < 0.05 * att + 2.0 / fc,
                "{knob}: attack {t} vs {att}"
            );
            // sustained GR, then release at the published constant (programme-dependent: sustained)
            for _ in 0..(fc * 2.0) as usize {
                c.detector_step(key);
            }
            let g0 = c.detector_step(1e-6) as f64;
            let mut n = 1usize;
            while (c.detector_step(1e-6) as f64) > 0.368 * g0 {
                n += 1;
            }
            let t = n as f64 / fc;
            assert!((t - rel).abs() < 0.15 * rel, "{knob}: release {t} vs {rel}");
        }
    }

    #[test]
    fn latency_is_reported_and_aligned() {
        let mut m = model(&[(1, -48.0), (2, -21.0)]);
        assert_eq!(m.latency(), LATENCY);
        let mut x = vec![0.0f32; 256];
        x[10] = 0.01;
        for c in x.chunks_mut(64) {
            m.process_mono(c);
        }
        let at = x
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .unwrap()
            .0;
        assert_eq!(at, 10 + LATENCY);
        m.set_param(0, 0.0);
        m.commit();
        m.reset();
        assert_eq!(m.latency(), 0);
        assert_eq!(m.max_latency(), LATENCY);
    }

    /// Single-bin amplitude with a 4-term Blackman-Harris window (Wing comp_fet tests).
    fn amp_at(x: &[f32], freq: f64) -> f64 {
        use core::f64::consts::PI;
        let n = x.len() as f64;
        let w = 2.0 * PI * freq / FS;
        let (mut re, mut im, mut wsum) = (0.0f64, 0.0f64, 0.0f64);
        for (i, &v) in x.iter().enumerate() {
            let t = 2.0 * PI * i as f64 / n;
            let win =
                0.35875 - 0.48829 * t.cos() + 0.14128 * (2.0 * t).cos() - 0.01168 * (3.0 * t).cos();
            let p = w * i as f64;
            re += win * v as f64 * p.cos();
            im -= win * v as f64 * p.sin();
            wsum += win;
        }
        2.0 * (re * re + im * im).sqrt() / wsum
    }

    fn tail(m: &mut Shell<Ultimo>, f: f64, amp: f64, settle: usize, n: usize) -> Vec<f32> {
        m.reset();
        let mut x = tone(f, amp, settle + n);
        for c in x.chunks_mut(64) {
            m.process_mono(c);
        }
        x[settle..].to_vec()
    }

    #[test]
    fn fast_settings_stay_alias_free_at_10khz() {
        // the steady output of a 10 kHz tone is periodic in 24 samples (2 kHz grid): 10k / 20k are
        // in-band harmonics, every other line is aliasing of the gain modulation / colouration
        for ratio in [1.0f32, 4.0] {
            let mut m = model(&[(1, -20.0), (3, 7.0), (4, 7.0), (5, ratio)]);
            let y = tail(&mut m, 10_000.0, 0.5, 24_000, 4800);
            assert!(m.gain_reduction_db() > 5.0);
            let fund = amp_at(&y, 10_000.0);
            let worst = (1..12)
                .filter(|k| *k != 5 && *k != 10)
                .map(|k| 20.0 * (amp_at(&y, 2000.0 * k as f64) / fund).log10())
                .fold(f64::NEG_INFINITY, f64::max);
            assert!(worst < -80.0, "ratio {ratio}: aliasing {worst:.1} dBc");
        }
    }

    #[test]
    fn thd_with_gain_reduction_within_the_1176_spec() {
        // 1176LN spec: < 0.5 % THD; slow timing, 8:1, ~9 dB GR at 1 kHz
        let mut m = model(&[(1, -24.0), (3, 1.0), (4, 1.0), (5, 1.0)]);
        let y = tail(&mut m, 1000.0, 0.5, 24_000, 9600);
        let gr = m.gain_reduction_db();
        assert!(gr > 5.0, "{gr}");
        let h1 = amp_at(&y, 1000.0);
        let hs: f64 = (2..=5).map(|k| amp_at(&y, 1000.0 * k as f64).powi(2)).sum();
        let thd = 100.0 * hs.sqrt() / h1;
        assert!((0.05..0.6).contains(&thd), "THD {thd:.3} %");
    }
}
