//! The passive-network section designs of the Xtec EQ1 (Pultec EQP-1A) and Xtec EQ5 (Pultec
//! MEQ-5): knob settings -> second-order sections `[b0, b1, b2, a1, a2]`.
//!
//! Forked from wing-simulator wing-blocks @ 957b406: `models/eq_alt/pulsar.rs` (the port of WING-Edit
//! 3.3.4 `ae::eq_parchg_pultec_duo`), the `Cbiquad::hqpeq` primitive and helpers from
//! `models/eq_alt/prims.rs`, and the `PUL_*` component tables from `models/eq_alt/tables.rs`
//! (verbatim). WING's PULSAR is EQP-1A + MEQ-5 in one model; the X32 offers them as separate FX
//! types, so the design is split into [`design_eq1`] (3 sections) and [`design_eq5`] (3 sections).
//!
//! How it models the hardware (unchanged from WING): every band's *analog* transfer function is
//! built from the network's component values (capacitor / inductor pairs per frequency selector,
//! pot resistances from the knob through fitted pot tapers). The EQP-1A low network puts the
//! boost and the attenuation pots into **one** passive biquad, so a simultaneous boost and cut at
//! the same frequency produces the classic shelf-with-dip ("Pultec trick") from the network itself
//! rather than from two independent filters. The HF boost bell is loaded by the HF attenuator's
//! shunt resistance (the two HF controls interact as well). The other bands are read back as an
//! equivalent Orfanidis bell (bilinear at 4x the rate) or used directly (HF attenuation 1st-order
//! shelf from a measured (f, g) table).
//!
//! Changes against the WING port (X32 has no EQ `mix`, so WING's gain scale is fixed at 1):
//! * The knob ratios `v/min(v, 10)` of WING's 125 % mix are always 1 and are dropped.
//! * WING-Edit's stale-register quirk in the MEQ-5 mid dip (the dip's gain/Q scaled by
//!   `low boost / mid cut` when the low boost is the larger) is **not** kept: it lets the dip
//!   exceed the MEQ-5's 10 dB by up to 10x and has no counterpart in the hardware [I].
//! * The `eq1` / `eq5` in-switches are handled by the X32 `On` parameter (a true bypass) instead.

// The ports keep WING-Edit's `fmax`/`fmin` sequences (NaN behaviour, operation order) instead of `clamp`.
#![allow(clippy::manual_clamp)]
#![allow(clippy::excessive_precision)]

/// One second-order section `[b0, b1, b2, a1, a2]`, `H(z) = (b0 + b1 z^-1 + b2 z^-2) / (1 + a1 z^-1 + a2 z^-2)`.
pub type Bq = [f32; 5];

/// Unity section.
pub const UNITY: Bq = [1.0, 0.0, 0.0, 0.0, 0.0];

/// Sections per unit (EQ1 and EQ5 alike).
pub const SECTIONS: usize = 3;

/// Design context: `pi_fs = π/fs` as float32 and the rate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ctx {
    pub pi_fs: f32,
    pub fs: f32,
}

impl Ctx {
    pub fn new(fs: f64) -> Self {
        Self {
            pi_fs: (core::f64::consts::PI / fs) as f32,
            fs: fs as f32,
        }
    }
}

const DB_TO_LN: f64 = f64::from_bits(0x3fbd_791c_6109_b02d);

#[inline]
fn db_lin(g: f32) -> f32 {
    ((g as f64) * DB_TO_LN).exp() as f32
}

#[inline]
fn db_lin_guard(g: f32) -> f32 {
    if g > -98.0 {
        db_lin(g)
    } else {
        0.0
    }
}

#[inline]
fn tanf(x: f32) -> f32 {
    (x as f64).tan() as f32
}

#[inline]
fn logf(x: f32) -> f32 {
    (x as f64).ln() as f32
}

#[inline]
fn fma(a: f32, b: f32, c: f32) -> f32 {
    a.mul_add(b, c)
}

/// EQP-1A knob settings: boosts / attenuations 0..10, selectors as indices into the schema lists.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Eq1Knobs {
    /// Low boost 0..10.
    pub lo_boost: f32,
    /// Low attenuation 0..10.
    pub lo_atten: f32,
    /// Low frequency index (20, 30, 60, 100 Hz).
    pub lo_freq: usize,
    /// High boost bandwidth 0..10 (0 = sharp).
    pub hi_width: f32,
    /// High boost 0..10.
    pub hi_boost: f32,
    /// High boost frequency index (3k, 4k, 5k, 8k, 10k, 12k, 16k).
    pub hi_freq: usize,
    /// High attenuation 0..10.
    pub hi_atten: f32,
    /// High attenuation frequency index (5k, 10k, 20k).
    pub hi_atten_freq: usize,
}

/// MEQ-5 knob settings: amounts 0..10, selectors as indices into the schema lists.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Eq5Knobs {
    /// Low peak frequency index (200, 300, 500, 700, 1000 Hz).
    pub lo_freq: usize,
    /// Low peak boost 0..10.
    pub lo_boost: f32,
    /// Mid dip frequency index (200 .. 7k, 11 steps).
    pub mid_freq: usize,
    /// Mid dip 0..10.
    pub mid_cut: f32,
    /// High peak frequency index (1k5, 2k, 3k, 4k, 5k).
    pub hi_freq: usize,
    /// High peak boost 0..10.
    pub hi_boost: f32,
}

// ---- WING primitives (verbatim) ----

const K_NUM: f32 = 12_000_000_000.0; // 0x5032d05e
#[inline]
fn k_den() -> f32 {
    f32::from_bits(0x523d_a54b)
}
#[inline]
fn d(bits: u64) -> f64 {
    f64::from_bits(bits)
}

/// `bilin_z_trans_2_par(k, fs4, num, den)`: bilinear transform (c = 2*fs4) of the analog biquad
/// `k*(n0 + n1 s + n2 s^2)/(d0 + d1 s + d2 s^2)` and its read-back as (f, gain dB, Q) of a peaking EQ.
fn bilin_par(k: f32, fs4: f32, num: [f32; 3], den: [f32; 3]) -> (f32, f32, f32) {
    let (n0, n1, n2) = (num[0] as f64, num[1] as f64, num[2] as f64);
    let (e0, e1, e2) = (den[0] as f64, den[1] as f64, den[2] as f64);
    let c = (fs4 + fs4) as f64;
    let c2 = c * c;
    let inv = 1.0 / e2.mul_add(c2, e1.mul_add(c, e0));
    let k = k as f64;
    let b2 = n2.mul_add(c2, (-n1).mul_add(c, n0)) * k * inv;
    let b0 = n2.mul_add(c2, n1.mul_add(c, n0)) * k * inv;
    let b1 = n0.mul_add(2.0, c2 * (n2 * -2.0)) * k * inv;
    let a2 = inv * (-e2).mul_add(c2, -(-e1).mul_add(c, e0));
    let a1 = inv * (-e0).mul_add(2.0, -(c2 * (e2 * -2.0)));
    let p = a2.mul_add(2.0, 2.0) / ((a1 - a2) + 1.0);
    let r = (((1.0 - a2).mul_add(p, -1.0) - a2) / (a2 + 1.0)).sqrt();
    let fs4d = fs4 as f64;
    let f = (r.atan() * fs4d / d(0x4009_21fb_5452_4550)) as f32;
    let w = (f as f64) * d(0x4009_21fb_5452_4550) / fs4d;
    let sum = b2 + (b0 + b1);
    let nn0 = sum * sum;
    let nn1 = b1.mul_add(b2, b0.mul_add(b1, b2 * (b0 * 4.0))) * -4.0;
    let nn2 = b2 * (b0 * 16.0);
    let one = (1.0 - a1) - a2;
    let dd0 = one * one;
    let dd1 = (-a1).mul_add(a2, a2.mul_add(4.0, a1)) * 4.0;
    let dd2 = a2 * -16.0;
    let s = w.sin();
    let s2 = s * s;
    let numv = (nn2 * s2).mul_add(s2, nn1.mul_add(s2, nn0));
    let denv = (dd2 * s2).mul_add(s2, dd1.mul_add(s2, dd0));
    let mag = ((numv / denv).sqrt() + -1.0) + 1.0;
    let g = if mag > d(0x3ea0_c6f7_a0b5_ed8d) {
        (mag.log10() * 20.0) as f32
    } else {
        -127.0
    };
    let q = (w / p / if b0 > 1.0 { 1.0 } else { mag }) as f32;
    (f, g, q)
}


/// `Cbiquad::hqpeq(f, g, q)`: Orfanidis peaking EQ (prescribed Nyquist gain, G0 = 1) with WING's Q -> bandwidth
/// map, a Q stretch above 13.9 kHz and a band-edge fold near Nyquist (wing-blocks `eq_alt/prims.rs`).
fn hqpeq(ctx: &Ctx, f: f32, g: f32, q: f32) -> Bq {
    const W_HI: f64 = f64::from_bits(0x3ffd_276b_3909_0b17);
    const Q_A: f64 = f64::from_bits(0x3fd5_88c2_d97b_5355);
    const Q_B: f64 = f64::from_bits(0xbfe3_9e77_69c3_e8f8);
    const INV_LOG10_2: f64 = f64::from_bits(0x400a_93fc_9999_18c0);
    const LN2_HALF: f64 = f64::from_bits(0x3fd6_2e42_fead_449c);
    const LN2: f64 = f64::from_bits(0x3fe6_2e42_ff36_b4fb);
    const HALF_PI: f64 = f64::from_bits(0x3ff9_21fb_5452_4550);
    const PI_D: f64 = f64::from_bits(0x4009_21fb_5452_4550);
    const PI07: f64 = f64::from_bits(0x4001_97c9_87d3_3084);
    const PI02: f64 = f64::from_bits(0x3fe4_1b2f_76a8_3774);
    const LOG2E: f64 = f64::from_bits(0x3ff7_1547_652b_720b);
    let pi2: f32 = f32::from_bits(0x411d_e9e6);

    let w0 = (ctx.pi_fs + ctx.pi_fs) * f;
    let a = db_lin_guard(g);
    let w0d = w0 as f64;
    let mut q = q;
    if w0d > W_HI {
        q = ((w0d.mul_add(Q_A, Q_B)).exp() * q as f64) as f32;
    }
    let gm = if g < 0.0 { 1.0 / a } else { a };
    let r = q / gm.sqrt();
    let r = r * r;
    let s = fma(r, 2.0, 1.0) / r;
    let x = (s as f64).mul_add(0.5, ((s * s) as f64).mul_add(0.25, -1.0).sqrt());
    let bw = x.log10() * INV_LOG10_2;

    let gp = if (g.abs() as f64) < 0.001 {
        f32::from_bits(0xba83_126f)
    } else {
        g
    };
    let gl = db_lin_guard(gp);
    let bwf = bw as f32;
    let gb = db_lin_guard(gp * 0.5);
    let w0sq = w0 * w0;
    let g2 = gl * gl;
    let mut bwd = bwf as f64;
    let mut e = (bwd * LN2_HALF).exp();
    let s12 = e as f32;
    let up = w0 * s12;
    let upd = up as f64;
    // Below the fold WING-Edit keeps G (not GB^2 = sqrt(G)^2) in the register it later uses as GB^2 for
    // F, F00, F01 and F11; only B uses the squared value. Mirrored for bit-faithfulness.
    let (gb2, gb2_b) = if upd < HALF_PI {
        (gl, gb * gb)
    } else {
        let t: f32 = if upd < PI07 {
            ((upd + -HALF_PI) / PI02) as f32
        } else {
            1.0
        };
        let s0 = up * (1.0 - t);
        let wu = ((t as f64) * 0.5).mul_add(w0d + PI_D, s0 as f64) as f32;
        let wu2 = wu * wu;
        let nbw = ((logf(wu2 / w0sq) as f64) * LOG2E) as f32;
        let dw = w0 * (s12 + (-1.0 / s12));
        let s1 = ((gl + -1.0) / (g2 - gl)).sqrt() * dw;
        let s2 = gl * s1;
        let s3 = wu2 - w0sq;
        let num = fma(s3, s3, s2 * s2 * wu2);
        let den = fma(s3, s3, s1 * s1 * wu2);
        let v = (num / den).sqrt();
        bwd = nbw as f64;
        e = (bwd * LN2_HALF).exp();
        (v * v, v * v)
    };
    let tn = tanf(ctx.pi_fs * f);
    let mut fden = (g2 - gb2).abs();
    if (fden as f64) < f64::from_bits(0x3ee4_f8b5_88e3_68f1) {
        fden = f32::from_bits(0x3727_c5ac);
    }
    let qq = (e / ((bwd * LN2).exp() + -1.0)) as f32;
    let dw = w0 / qq;
    let dw2 = dw * dw;
    let g00 = (g2 + -1.0).abs();
    let f00 = (gb2 + -1.0).abs();
    let p = w0sq + -pi2;
    let num = fma(p, p, (g2 * f00 * pi2 * dw2) / fden);
    let den = fma(p, p, (f00 * pi2 * dw2) / fden);
    let g1 = (num / den).sqrt();
    let g01 = (g2 - g1).abs();
    let g11 = (-g1).mul_add(g1, g2).abs();
    let f01 = (gb2 - g1).abs();
    let f11 = (-g1).mul_add(g1, gb2).abs();
    let w2 = tn * (tn * (g11 / g00).sqrt());
    let dwt = ((((dw as f64) * 0.5).tan()) * (fma((f00 / f11).sqrt(), w2, 1.0) as f64)) as f32;
    let w22 = w2 + w2;
    let c = fma(f11 * dwt, dwt, (f01 - (f00 * f11).sqrt()) * -w22);
    let d = (g01 - (g00 * g11).sqrt()) * w22;
    let aa = ((d + c) / fden).sqrt();
    let bb = (fma(g2, c, gb2_b * d) / fden).sqrt();
    let opw = w2 + 1.0;
    let norm = 1.0 / (opw + aa);
    let b0 = (g1 + w2 + bb) * norm;
    let b1 = ((g1 - w2) * -2.0) * norm;
    let b2 = (w2 + (g1 - bb)) * norm;
    let a1n = ((1.0 - w2) + (1.0 - w2)) * norm;
    let a2n = norm * -(opw - aa);
    [b0, b1, b2, -a1n, -a2n]
}

// ---- section designs ----

#[inline]
fn knob(v: f32) -> f32 {
    v.max(0.0).min(10.0)
}

/// MEQ-5 sections: low-mid peak boost, mid dip, high-mid peak boost (bells).
pub fn design_eq5(ctx: &Ctx, k: &Eq5Knobs, out: &mut [Bq; SECTIONS]) {
    let lb5 = knob(k.lo_boost);
    let lf5 = k.lo_freq.min(4);
    let md5 = knob(k.mid_cut);
    let mf5 = k.mid_freq.min(10);
    let hb5 = knob(k.hi_boost);
    let hf5 = k.hi_freq.min(4);
    let fs4 = ctx.fs * 4.0;
    let kb = f32::from_bits(0x4187_b439);
    let kd = k_den();

    // Low-mid boost.
    let (ca, rb) = (PUL_LOWBOOSTTAB[2 * lf5], PUL_LOWBOOSTTAB[2 * lf5 + 1]);
    let x = lb5;
    let rp =
        ((x as f64).mul_add(d(0x3fb9_1687_2b02_0c4a), d(0x3f60_624d_d2f1_a9fc)) * 2500.0) as f32;
    let s4 = 2500.0 - rp;
    let carp = ca * rp;
    let carb = ca * rb;
    let num = [K_NUM, carp * K_NUM, carb * K_NUM];
    let s2 = fma(s4, 1510.0, 510_000.0);
    let s3 = (s4 + 1000.0) * 2500.0 * 14800.0;
    let den = [kd, fma(s2, 17300.0, s3) * carp, carb * kd];
    let (f, g, q) = bilin_par(kb, fs4, num, den);
    out[0] = hqpeq(ctx, f, g, q);

    // Mid dip (WING-Edit's low-boost ratio quirk dropped, module docs).
    let (cm, rm) = (PUL_MIDCUTTAB[2 * mf5], PUL_MIDCUTTAB[2 * mf5 + 1]);
    let x = md5;
    let xs = ((x as f64) * d(0x3fee_147a_e147_ae14)) as f32;
    let x2 = (xs * xs) as f64;
    let xd = xs as f64;
    let (poly, c4) = if xs > 5.0 {
        let t = xd.mul_add(d(0x3fe7_870f_433e_eefe), d(0xbfe7_c7e4_2a61_7d73));
        let t = x2.mul_add(d(0xbfbe_4444_5295_4e30), t);
        (
            (x2 * d(0x3f81_6605_4cd8_e730)).mul_add(xd, t),
            d(0xbf2e_098e_b4ba_3799),
        )
    } else {
        let t = xd.mul_add(d(0x3fbe_f2d3_71ac_95a0), x2 * d(0x3fbd_c65b_ef6a_05ad));
        (
            (x2 * d(0xbfa2_ba9d_ed88_a67a)).mul_add(xd, t),
            d(0x3f69_a8eb_8ca4_9555),
        )
    };
    let rp = (((x2 * c4).mul_add(x2, poly)) as f32) * 2500.0;
    let s3 = 2500.0 - rp;
    let s4 = fma(s3, rp, 675_000.0);
    let cmrm = cm * rm;
    let num = [K_NUM, cm * 1000.0 * 4800.0 * s4, cmrm * K_NUM];
    let t = (rp + 270.0) * fma(s3, 3500.0, 4_285_000.0);
    let t = fma(t, 14800.0, s4 * 4_285_000.0);
    let t = fma(rp * 270.0 * 3500.0, 14800.0, t);
    let den = [kd, cm * t, cmrm * kd];
    let (f, g, q) = bilin_par(kb, fs4, num, den);
    out[1] = hqpeq(ctx, f, g, q);

    // High-mid boost.
    let (ch, rh) = (PUL_HIBOOSTTAB[2 * hf5], PUL_HIBOOSTTAB[2 * hf5 + 1]);
    let x = hb5;
    let rp = ((x as f64).mul_add(d(0x3fb9_5810_624d_d2f2), 0.01) * 10000.0) as f32;
    let s3 = 10000.0 - rp;
    let chrp = ch * rp;
    let chrh = ch * rh;
    let num = [K_NUM, chrp * K_NUM, chrh * K_NUM];
    let s1 = (s3 + 2500.0) + 4800.0;
    let t = (s3 + 4800.0) * 8_750_000.0;
    let den = [kd, fma(s1, 4_285_000.0, t) * chrp, chrh * kd];
    let (f, g, q) = bilin_par(kb, fs4, num, den);
    out[2] = hqpeq(ctx, f, g, q);
}

/// EQP-1A sections: the low network (boost + attenuation in one passive biquad), the HF
/// attenuation 1st-order shelf and the HF boost bell (loaded by the attenuator).
pub fn design_eq1(ctx: &Ctx, k: &Eq1Knobs, out: &mut [Bq; SECTIONS]) {
    let lb1 = knob(k.lo_boost);
    let latt1 = knob(k.lo_atten);
    let lf1 = k.lo_freq.min(3);
    let hw1 = knob(k.hi_width);
    let hb1 = knob(k.hi_boost);
    let hf1 = k.hi_freq.min(6);
    let hatt1 = knob(k.hi_atten);
    let hattf1 = k.hi_atten_freq.min(2);
    let fs = ctx.fs;
    let fs4 = fs * 4.0;

    // Low network: boost and attenuation pots in one passive biquad (bilinear at 2 fs).
    let (la, lb) = (PUL_LOSHVTAB[2 * lf1], PUL_LOSHVTAB[2 * lf1 + 1]);
    let xb = lb1;
    let e = d(0x4005_bf0a_8b04_919b);
    let t = e.powf((xb as f64) * d(0xbfef_915b_b7e1_ae30));
    let t = d(0x3ff0_2e38_fdcd_75bf) / t.mul_add(d(0x4089_f89f_b82c_2bd8), 1.0)
        + d(0xbf53_e814_50ef_dc9c);
    let rbst = (t as f32) * 10000.0;
    let xa = latt1;
    let t = e.powf((xa as f64) * d(0xbfec_c9d0_4de0_b38a));
    let t = d(0x3ff0_45ce_5893_1419) / t.mul_add(d(0x4079_c857_b203_1ceb), 1.0)
        + d(0xbf63_fd0d_0678_c005);
    let ratt = (t as f32) * 100_000.0;
    {
        let (ra, rb) = (ratt, rbst);
        let s2a = ra + 12000.0;
        let s4 = fma(rb, s2a, 1.0e7);
        let s5 = la * ra;
        let s1 = fma(s5, fma(rb, 12000.0, 1.0e7), lb * 1000.0 * rb * 10000.0);
        let s6 = la * lb;
        let s7 = s6 * 1000.0 * rb * ra * 10000.0;
        let s16 = rb + 10000.0;
        let s2 = fma(s16, s2a, ra * 1000.0) + 1.0e6 + 1.0e7;
        let s16b = fma(rb + 11000.0, 11000.0, s16 * 1000.0);
        let s3 = fma(s5, s16b, fma(ra + 11000.0, 11000.0, 1.0e7) * (lb * rb));
        let s0 = s6 * rb * ra * 131_000_000.0;
        let c = fs + fs;
        let c2 = c * c;
        let s17 = c2 * (s0 * -2.0);
        let n = 1.0 / fma(s0, c2, fma(s3, c, s2));
        let a2m = n * (-s0).mul_add(c2, -(-s3).mul_add(c, s2));
        let b1 = n * (fma(s4, 2.0, c2 * (s7 * -2.0)) * 13.11);
        let b0 = n * (fma(s7, c2, fma(s1, c, s4)) * 13.11);
        let b2 = n * (fma(s7, c2, (-s1).mul_add(c, s4)) * 13.11);
        let a1m = n * (-s2).mul_add(2.0, -s17);
        out[0] = [b0, b1, b2, -a1m, -a2m];
    }

    // HF attenuation: 1st-order high shelf from a (f, g) table over the knob (16 points).
    let i = (hatt1 as i32).min(14).max(0) as usize;
    let tab: &[f32] = if fs > 46_000.0 {
        &PUL_HISHVTAB48
    } else {
        &PUL_HISHVTAB44
    };
    let xr = hatt1 * 100.0;
    let r_sh = (1.0 / (1.0 / (xr as f64).max(d(0x3f1a_36e2_eb1c_432d)) + d(0x3f8b_4e81_c000_0000))
        + (1000.0 - xr) as f64) as f32;
    let t = hatt1 - i as f32;
    let rec = &tab[hattf1 * 32 + i * 2..];
    let ff = fma(1.0 - t, rec[0], t * rec[2]);
    let gg = fma(1.0 - t, rec[1], t * rec[3]);
    let kt = tanf(ctx.pi_fs * ff);
    let (a, num, den) = if gg > -98.0 {
        let a = db_lin(gg);
        if a >= 1.0 {
            (a, kt + -1.0, kt + 1.0)
        } else {
            (a, fma(a, kt, -1.0), fma(a, kt, 1.0))
        }
    } else {
        (0.0, -1.0, 1.0)
    };
    let c = num / den;
    let am1 = a + -1.0;
    let b0 = (((1.0 - c) * am1) as f64).mul_add(0.5, 1.0) as f32;
    let b1 = (((c + -1.0) * am1) as f64).mul_add(0.5, c as f64) as f32;
    out[1] = [b0, b1, 0.0, c, 0.0];

    // HF boost bell (bandwidth pot), loaded by the attenuator's shunt resistance.
    let s2 = r_sh + 10000.0;
    let s4 = s2 + 101_000.0;
    let s5 = r_sh * 10000.0;
    let kk = 1.0 / (s5 / (s4 * ((r_sh * 101_000.0) / s4 + 10000.0)));
    let rb = hb1 * 1000.0;
    let s4b = 10000.0 - rb;
    let rw = ((((hw1 as f64).max(0.02)) * 0.1) * 2200.0) as f32;
    let (cp, lp) = (PUL_PARATAB[2 * hf1], PUL_PARATAB[2 * hf1 + 1]);
    let s17 = rb + rw;
    let num = [s5, s5 * (s17 * cp), s5 * cp * lp];
    let s19 = r_sh + 111_000.0;
    let d0 = fma(s19, 10000.0, r_sh * 111_000.0);
    let d1 = fma(fma(s4b, rb, rw * 10000.0), s19, s17 * r_sh * 111_000.0) * cp;
    let d2 = fma(s2, 111_000.0, s5) * (cp * lp);
    let (f, g, q) = bilin_par(kk, fs4, num, [d0, d1, d2]);
    out[2] = hqpeq(ctx, f, g, q.min(50.0));
}

// ---- component tables (wing-blocks eq_alt/tables.rs, verbatim) ----

static PUL_LOWBOOSTTAB: [f32; 10] = [
    1.18e-6, 0.507, 7.34e-7, 0.381, 3.8e-7, 0.26, 1.947e-7, 0.26, 1.947e-7, 0.13,
];
static PUL_MIDCUTTAB: [f32; 22] = [
    1.403e-6, 0.413, 9.943e-7, 0.271, 7.812e-7, 0.123, 3.886e-7, 0.123, 2.614e-7, 0.092, 2.022e-7,
    0.052, 2.045e-7, 0.03, 8.68e-8, 0.031, 5.05e-8, 0.032, 2.9e-8, 0.034, 1.4e-8, 0.037,
];
static PUL_HIBOOSTTAB: [f32; 10] = [
    2.01e-8, 0.573, 1.02e-8, 0.614, 6.0e-9, 0.481, 3.1e-9, 0.51, 1.8e-9, 0.565,
];
static PUL_HISHVTAB48: [f32; 96] = [
    5867.0, 0.0, 4633.1, -0.407, 3399.3, -1.185, 2813.1, -2.145, 2554.9, -3.283, 2463.2, -4.595,
    2517.3, -6.027, 2830.3, -8.165, 3422.9, -10.797, 4833.6, -14.724, 8694.1, -21.28, 13798.3,
    -28.074, 16819.6, -32.744, 18768.5, -36.26, 20414.5, -40.57, 21567.5, -44.784, 6981.0, 0.0,
    6967.3, -1.122, 6953.0, -1.122, 5764.9, -2.08, 5257.4, -3.129, 5182.4, -4.518, 5120.6, -5.909,
    5760.5, -8.012, 6759.7, -10.539, 8735.4, -14.083, 12569.8, -19.201, 16051.1, -24.252, 18976.6,
    -29.724, 20617.5, -34.273, 21795.4, -39.102, 22645.9, -44.266, 13664.0, 0.0, 12289.6, -0.254,
    10915.0, -0.955, 9537.5, -1.752, 9099.8, -2.837, 8781.9, -3.991, 9067.3, -5.474, 9467.6,
    -7.221, 10608.5, -9.457, 12245.0, -12.031, 14336.2, -15.22, 16074.8, -18.303, 17550.8, -21.437,
    19052.8, -24.953, 20199.4, -28.483, 21142.3, -32.218,
];
static PUL_HISHVTAB44: [f32; 96] = [
    5769.0, 0.0, 4633.1, -0.407, 3497.0, -1.185, 2813.1, -2.145, 2540.4, -3.269, 2463.2, -4.577,
    2538.6, -6.027, 2827.7, -8.165, 3443.4, -10.801, 4805.5, -14.683, 8532.7, -21.162, 13255.1,
    -27.855, 15266.0, -31.651, 15874.4, -33.115, 16570.1, -35.138, 16899.0, -36.463, 9583.0, 0.0,
    8318.4, -0.386, 7053.7, -1.122, 5754.2, -2.067, 5284.3, -3.114, 5039.3, -4.463, 5120.6, -5.909,
    5608.0, -7.952, 6652.2, -10.494, 8621.2, -14.019, 11941.4, -18.924, 15154.6, -23.781, 17080.9,
    -28.029, 18137.8, -31.199, 18237.5, -32.512, 18287.5, -33.63, 13896.0, 0.0, 12448.2, -0.254,
    11002.9, -0.942, 9552.4, -1.741, 8924.0, -2.78, 8891.9, -3.979, 8861.1, -5.369, 9319.2, -7.166,
    10317.3, -9.343, 11788.3, -11.822, 13559.7, -14.797, 15127.5, -17.805, 16141.2, -20.47,
    17178.9, -23.316, 17950.2, -26.013, 18489.4, -28.479,
];
static PUL_LOSHVTAB: [f32; 8] = [
    1.0e-7, 2.2e-6, 4.7e-8, 1.0e-6, 2.2e-8, 4.7e-7, 1.5e-8, 3.3e-7,
];
static PUL_PARATAB: [f32; 14] = [
    1.8e-8, 0.15, 1.8e-8, 0.082, 1.5e-8, 0.068, 8.2e-9, 0.047, 8.2e-9, 0.033, 5.6e-9, 0.033,
    3.3e-9, 0.027,
];
