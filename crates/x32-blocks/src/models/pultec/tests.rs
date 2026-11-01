//! Unit tests of the Xtec EQ1 / EQ5 designs: neutral flatness, the transformer's gain staging and
//! distortion, the published hardware ranges per frequency step, the boost + attenuation "Pultec
//! trick" and the selector mapping. The WING reference curves and the audio path through the
//! registry are checked in `tests/fx_pultec.rs`.

use super::*;
use crate::fx::FxModel;

const FS: f64 = 48_000.0;

fn unit(u: Unit, set: &[(u16, f32)]) -> Shell<Xtec> {
    let tok = match u {
        Unit::Eq1 => "P1A",
        Unit::Eq5 => "PQ5",
    };
    let mut m = stereo(u, tok, FS, 64);
    for &(p, v) in set {
        m.set_param(p, v);
    }
    m.commit();
    m.reset();
    m
}

fn db(u: Unit, set: &[(u16, f32)], f: f64) -> f64 {
    unit(u, set).core().magnitude_db(f)
}

/// Log-spaced grid 10 Hz .. 22 kHz (1/12 octave).
fn grid() -> impl Iterator<Item = f64> {
    (0..134).map(|i| 10.0 * 2f64.powf(i as f64 / 12.0))
}

// EQ1 positions
const E1_LB: u16 = 2;
const E1_LF: u16 = 3;
const E1_LA: u16 = 4;
const E1_HW: u16 = 5;
const E1_HB: u16 = 6;
const E1_HF: u16 = 7;
const E1_HA: u16 = 8;
const E1_HAF: u16 = 9;
const E1_XF: u16 = 10;
// EQ5 positions
const E5_LF: u16 = 2;
const E5_LB: u16 = 3;
const E5_MF: u16 = 4;
const E5_MD: u16 = 5;
const E5_HF: u16 = 6;
const E5_HB: u16 = 7;
const E5_XF: u16 = 8;

#[test]
fn neutral_knobs_are_flat_and_gain_is_exact() {
    for (u, xf) in [(Unit::Eq1, E1_XF), (Unit::Eq5, E5_XF)] {
        for f in grid() {
            let g = db(u, &[(xf, 0.0)], f);
            assert!(g.abs() < 0.1, "{u:?} flat at {f:.0} Hz: {g:.3} dB");
        }
        for gain in [-12.0f32, -3.5, 6.0, 12.0] {
            let g = db(u, &[(xf, 0.0), (1, gain)], 1000.0);
            assert!((g - gain as f64).abs() < 0.05, "{u:?} gain {gain}: {g:.3}");
        }
    }
}

#[test]
fn transformer_is_unity_at_1k_and_within_1db_20_to_20k() {
    for u in [Unit::Eq1, Unit::Eq5] {
        let on = unit(u, &[]);
        let off_xf = if u == Unit::Eq1 { E1_XF } else { E5_XF };
        let off = unit(u, &[(off_xf, 0.0)]);
        let d1k = on.core().magnitude_db(1000.0) - off.core().magnitude_db(1000.0);
        assert!(d1k.abs() < 0.01, "{u:?}: transformer at 1 kHz {d1k:.4} dB");
        for f in grid().filter(|&f| (20.0..=20_000.0).contains(&f)) {
            let d = on.core().magnitude_db(f) - off.core().magnitude_db(f);
            assert!(
                d.abs() < 1.0 && d <= 0.01,
                "{u:?}: transformer at {f:.0} Hz {d:.3} dB"
            );
        }
    }
}

/// THD (ratio, harmonics 2..10) of a steady sine at `f` Hz, `amp` peak, through `m`.
fn thd(m: &mut dyn FxModel, f: f64, amp: f64) -> f64 {
    let n = 48_000usize;
    let settle = 12_000usize;
    let mut l: Vec<f32> = (0..n + settle)
        .map(|i| (amp * (2.0 * core::f64::consts::PI * f * i as f64 / FS).sin()) as f32)
        .collect();
    let mut r = l.clone();
    for (a, b) in l.chunks_mut(64).zip(r.chunks_mut(64)) {
        m.process(a, b);
    }
    let y = &l[settle..];
    let bin = |h: f64| {
        let (mut re, mut im) = (0.0, 0.0);
        for (i, &v) in y.iter().enumerate() {
            let w = 2.0 * core::f64::consts::PI * f * h * i as f64 / FS;
            let win = 0.5 - 0.5 * (2.0 * core::f64::consts::PI * i as f64 / y.len() as f64).cos();
            re += v as f64 * win * w.cos();
            im += v as f64 * win * w.sin();
        }
        re.hypot(im)
    };
    let harm: f64 = (2..=10).map(|h| bin(h as f64).powi(2)).sum::<f64>().sqrt();
    harm / bin(1.0)
}

/// models.md 9 (X041i): "Transformer ON adds LF THD < 1 % at -10 dBFS". The colour is real
/// (> 0.1 %) at LF, negligible at 1 kHz, and gone with the transformer off.
#[test]
fn transformer_lf_thd_at_minus_10_dbfs() {
    let a = 10f64.powf(-10.0 / 20.0);
    for (u, xf) in [(Unit::Eq1, E1_XF), (Unit::Eq5, E5_XF)] {
        for f in [30.0, 50.0, 100.0] {
            let t = thd(&mut unit(u, &[]), f, a);
            assert!(
                t > 0.001 && t < 0.01,
                "{u:?} {f} Hz: THD {:.3} %",
                t * 100.0
            );
            let t_off = thd(&mut unit(u, &[(xf, 0.0)]), f, a);
            assert!(
                t_off < 1e-4,
                "{u:?} {f} Hz Transf OFF: {:.4} %",
                t_off * 100.0
            );
        }
        let t1k = thd(&mut unit(u, &[]), 1000.0, a);
        assert!(t1k < 5e-4, "{u:?} 1 kHz: THD {:.4} %", t1k * 100.0);
    }
}

/// Published ranges of the hardware, checked at every frequency step with the control at 10
/// (gain at the selected frequency, transformer off):
///
/// * EQP-1A: low boost 13.5 dB, low attenuation 17.5 dB (20/30/60/100 Hz), high boost 18 dB
///   (3-16 kHz, default bandwidth 0.6), high attenuation 16 dB (5/10/20 kHz). Pulse Techniques
///   EQP-1A product page <https://pulsetechniques.com/?p=523> and the dealer spec sheet
///   <https://wrdtunes.com/products/pultec-eqp-1a-program-equalizer> (low boost / attenuation),
///   <https://wrdtunes.com/products/pultec-eqp-1a3-program-equalizer> (high boost / attenuation).
/// * MEQ-5: low peak 0-10 dB (200-1000 Hz), dip 0-10 dB (200 Hz-7 kHz), high peak 0-8 dB
///   (1.5-5 kHz). Pulse Techniques MEQ-5 page <https://pulsetechniques.com/?p=516>, KMR Audio
///   <https://kmraudio.com/products/pultec-meq-5>.
///
/// The model is WING's (its coefficient code, `tests/fx_pultec.rs` checks it to 0.05 dB), whose
/// maxima differ from the published figures by up to ~2.4 dB (MEQ-5 low peak ~12.4 dB, EQP-1A
/// low attenuation at 20 Hz ~15.3 dB): the tolerance is 2.5 dB. The published figures are only
/// range maxima; no published per-step curve exists to tighten this.
#[test]
fn ranges_match_published_hardware_at_every_step() {
    const TOL: f64 = 2.5;
    let check = |what: &str, got: f64, want: f64| {
        assert!(
            (got - want).abs() <= TOL,
            "{what}: {got:.2} dB, published {want} dB"
        );
    };
    for &lf in &EQ1_LO_FREQS {
        let f = lf as f64;
        let b = db(Unit::Eq1, &[(E1_XF, 0.0), (E1_LF, lf), (E1_LB, 10.0)], f);
        check(&format!("EQ1 low boost {lf} Hz"), b, 13.5);
        let a = db(Unit::Eq1, &[(E1_XF, 0.0), (E1_LF, lf), (E1_LA, 10.0)], f);
        check(&format!("EQ1 low atten {lf} Hz"), -a, 17.5);
    }
    for &hf in &EQ1_HI_FREQS {
        let f = hf as f64;
        let set = [(E1_XF, 0.0), (E1_HF, hf), (E1_HB, 10.0)];
        // the bell's read-back centre sits near (not exactly on) the switch frequency
        let peak = (0..=40)
            .map(|k| db(Unit::Eq1, &set, f * 2f64.powf((k as f64 - 20.0) / 80.0)))
            .fold(f64::MIN, f64::max);
        check(&format!("EQ1 high boost {f} Hz"), peak, 18.0);
    }
    for &hf in &EQ1_HATT_FREQS {
        let f = hf as f64;
        let a = db(Unit::Eq1, &[(E1_XF, 0.0), (E1_HAF, hf), (E1_HA, 10.0)], f);
        check(&format!("EQ1 high atten {f} Hz"), -a, 16.0);
    }
    for &lf in &EQ5_LO_FREQS {
        let b = db(
            Unit::Eq5,
            &[(E5_XF, 0.0), (E5_LF, lf), (E5_LB, 10.0)],
            lf as f64,
        );
        check(&format!("EQ5 low peak {lf} Hz"), b, 10.0);
    }
    for &mf in &EQ5_MID_FREQS {
        let f = mf as f64;
        let d = db(Unit::Eq5, &[(E5_XF, 0.0), (E5_MF, mf), (E5_MD, 10.0)], f);
        check(&format!("EQ5 dip {f} Hz"), -d, 10.0);
    }
    for &hf in &EQ5_HI_FREQS {
        let f = hf as f64;
        let b = db(Unit::Eq5, &[(E5_XF, 0.0), (E5_HF, hf), (E5_HB, 10.0)], f);
        check(&format!("EQ5 high peak {f} Hz"), b, 8.0);
    }
}

/// Controls are monotonic: more knob, more boost / cut at the selected frequency.
#[test]
fn controls_are_monotonic() {
    let mut prev = (0.0, 0.0, 0.0);
    for k in 0..=10 {
        let v = k as f32;
        let b = db(Unit::Eq1, &[(E1_XF, 0.0), (E1_LF, 60.0), (E1_LB, v)], 60.0);
        let a = db(Unit::Eq1, &[(E1_XF, 0.0), (E1_LF, 60.0), (E1_LA, v)], 60.0);
        let d = db(
            Unit::Eq5,
            &[(E5_XF, 0.0), (E5_MF, 1000.0), (E5_MD, v)],
            1000.0,
        );
        if k > 0 {
            assert!(
                b > prev.0 && a < prev.1 && d < prev.2,
                "knob {v}: {b} {a} {d}"
            );
        }
        prev = (b, a, d);
    }
}

/// The EQP-1A "Pultec trick": low boost and low attenuation at 10 on the same frequency give a
/// shelf boost below the selected frequency *and* a 3.5-6 dB dip a few octaves above it, because both pots sit in one
/// passive network with different corners. The result is not the sum of the two separate
/// curves (the network interacts), as it would be with two independent biquads.
#[test]
fn simultaneous_boost_and_atten_make_the_shelf_with_dip() {
    for &lf in &EQ1_LO_FREQS {
        let f = lf as f64;
        let base = [(E1_XF, 0.0), (E1_LF, lf)];
        let both = unit(Unit::Eq1, &[base[0], base[1], (E1_LB, 10.0), (E1_LA, 10.0)]);
        let boost = unit(Unit::Eq1, &[base[0], base[1], (E1_LB, 10.0)]);
        let att = unit(Unit::Eq1, &[base[0], base[1], (E1_LA, 10.0)]);
        let h = |m: &Shell<Xtec>, f: f64| m.core().magnitude_db(f);
        // shelf boost well below the selected frequency
        assert!(
            h(&both, 10.0) > 10.0,
            "{lf}: {:.2} dB at 10 Hz",
            h(&both, 10.0)
        );
        // a dip of 3.5..6 dB above it, 3..12 x above the selected frequency
        let (fmin, gmin) = grid()
            .filter(|&x| x > f && x < 20.0 * f)
            .map(|x| (x, h(&both, x)))
            .fold((0.0, f64::MAX), |a, b| if b.1 < a.1 { b } else { a });
        assert!(
            (-6.0..=-3.5).contains(&gmin),
            "{lf}: dip {gmin:.2} dB at {fmin:.0} Hz"
        );
        assert!(
            fmin > 3.0 * f && fmin < 12.0 * f,
            "{lf}: dip at {fmin:.0} Hz"
        );
        // back to flat in the mids
        assert!(h(&both, 50.0 * f).abs() < 0.5);
        // interaction: not the sum of the two separate controls
        let dev = grid()
            .map(|x| (h(&both, x) - (h(&boost, x) + h(&att, x))).abs())
            .fold(0.0, f64::max);
        assert!(
            dev > 3.0,
            "{lf}: trick = sum of parts (max dev {dev:.2} dB)"
        );
    }
}

/// HF attenuation and boost interact too (the attenuator loads the boost bell), and the
/// bandwidth control widens the bell and lowers its peak.
#[test]
fn hf_width_and_loading() {
    let peak = |set: &[(u16, f32)]| {
        grid()
            .map(|f| db(Unit::Eq1, set, f))
            .fold(f64::MIN, f64::max)
    };
    let sharp = peak(&[(E1_XF, 0.0), (E1_HF, 10_000.0), (E1_HB, 10.0), (E1_HW, 0.0)]);
    let broad = peak(&[
        (E1_XF, 0.0),
        (E1_HF, 10_000.0),
        (E1_HB, 10.0),
        (E1_HW, 10.0),
    ]);
    assert!(sharp > broad + 4.0, "sharp {sharp:.2} broad {broad:.2}");
    let w = |set: &[(u16, f32)]| grid().filter(|&f| db(Unit::Eq1, set, f) > 6.0).count();
    assert!(
        w(&[
            (E1_XF, 0.0),
            (E1_HF, 10_000.0),
            (E1_HB, 10.0),
            (E1_HW, 10.0)
        ]) > w(&[(E1_XF, 0.0), (E1_HF, 10_000.0), (E1_HB, 10.0), (E1_HW, 0.0)])
    );
}

/// Every selector's tokens are numbers (`20`, `3k`, `1k5`), so the pipeline delivers Hz; they map
/// to the right switch step.
#[test]
fn selector_values_map_to_the_schema_lists() {
    assert_eq!(nearest(&EQ1_LO_FREQS, 60.0), 2);
    assert_eq!(nearest(&EQ5_LO_FREQS, 1000.0), 4);
    assert_eq!(nearest(&EQ5_MID_FREQS, 1500.0), 5);
    for t in ["P1A", "PQ5"] {
        let s = TypeSpec::by_token(t).unwrap();
        for p in s
            .params
            .iter()
            .filter(|p| p.is_enum() && p.tokens().len() > 2)
        {
            assert!(
                p.values(100).all(|v| v >= 20.0),
                "{t} {}: selectors arrive in Hz",
                p.name
            );
        }
    }
    let a = unit(Unit::Eq1, &[(E1_LF, 100.0), (E1_LB, 5.0)])
        .core()
        .design_now();
    let mut q = [UNITY; SECTIONS];
    network::design_eq1(
        &Ctx::new(FS),
        &Eq1Knobs {
            lo_boost: 5.0,
            lo_atten: 0.0,
            lo_freq: 3,
            hi_width: 0.6,
            hi_boost: 0.0,
            hi_freq: 5,
            hi_atten: 0.0,
            hi_atten_freq: 2,
        },
        &mut q,
    );
    assert_eq!(a, q, "P1A defaults + LoFreq 100 + LoBoost 5");
    let b = unit(Unit::Eq5, &[(E5_LF, 700.0), (E5_MF, 2000.0), (E5_MD, 3.0)])
        .core()
        .design_now();
    network::design_eq5(
        &Ctx::new(FS),
        &Eq5Knobs {
            lo_freq: 3,
            lo_boost: 0.0,
            mid_freq: 6,
            mid_cut: 3.0,
            hi_freq: 3,
            hi_boost: 0.0,
        },
        &mut q,
    );
    assert_eq!(b, q, "PQ5 defaults + LoFreq 700 + MidFreq 2k + MidCut 3");
}
