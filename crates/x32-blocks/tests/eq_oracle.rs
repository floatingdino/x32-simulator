//! X033 EQ against the X32-Edit reference curves (X007, `data/reference-curves/eq-{bands,xover,combined}.json`).
//!
//! - **96 kHz** (X32-Edit's display rate, [`Discretisation::Bilinear`]): every curve, driven through
//!   [`Eq::set_param`] from the curves' int steps (decoded with the schema tapers), must match `mag_db` to
//!   < 0.01 dB (analytic response of the block's designs; sampled curves also through the RT `process` path).
//! - **48 kHz** (engine rate): bands up to 5 kHz, evaluated up to 6 kHz where the oracle is above -40 dB, must
//!   match to < 0.1 dB + 0.05 octave of the local slope (scaled by (48k/fs)^2 at 44.1 kHz) (pure bilinear frequency warping between 96 and
//!   48 kHz moves steep skirts sideways by up to ~3.5 % at 6 kHz; flat and gently sloped regions are held to
//!   0.1 dB). The exact 48 kHz law (bilinear pre-warped at f) is checked against the warped analog prototype.
//!
//! The full RT-path sweep over every curve is `#[ignore]` (run by `make check-full`).

use serde_json::Value;
use std::path::PathBuf;
use x32_blocks::eq::{param, BandType, Eq, EqKind};
use x32_dsp::design::Discretisation;

const ORACLE_TOL_DB: f64 = 0.01;

fn load(name: &str) -> Value {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../data/reference-curves")
        .join(name);
    serde_json::from_str(&std::fs::read_to_string(&p).expect("reference curves")).expect("json")
}

fn f64s(v: &Value) -> Vec<f64> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_f64().unwrap())
        .collect()
}

/// Schema tapers (data/schema/x32.json `eq/N/{f,g,q}`), evaluated in f32 like X32-Edit's `Cparam::getFloat`.
fn decode(steps: [i64; 3]) -> [f32; 3] {
    let f = 20.0f32 * (0.034_538_776_f32 * steps[0] as f32).exp();
    let g = -15.0f32 + 0.25 * steps[1] as f32;
    let q = 10.0f32 * (-0.049_388_14_f32 * steps[2] as f32).exp();
    [f, g, q]
}

fn check_decode(steps: [i64; 3], params: [f64; 3]) -> [f32; 3] {
    let d = decode(steps);
    for i in 0..3 {
        let rel = ((d[i] as f64 - params[i]) / params[i].abs().max(1.0)).abs();
        assert!(rel < 2e-6, "taper {i}: {steps:?} -> {d:?} vs {params:?}");
    }
    // drive the block with the exact float32 values the oracle used
    [params[0] as f32, params[1] as f32, params[2] as f32]
}

/// Set band `band` (0-based) through the parameter interface.
fn set_band(eq: &mut Eq, band: usize, ty: BandType, v: [f32; 3]) {
    assert!(eq.set_param(param::band(band, param::TYPE), ty as usize as f32));
    assert!(eq.set_param(param::band(band, param::FREQ), v[0]));
    assert!(eq.set_param(param::band(band, param::GAIN), v[1]));
    assert!(eq.set_param(param::band(band, param::Q), v[2]));
    assert_eq!(eq.params().bands[band].ty, ty);
}

fn new_eq(kind: EqKind, fs: f64, d: Discretisation) -> Eq {
    let mut eq = Eq::new(kind);
    eq.prepare(fs);
    eq.set_discretisation(d);
    // neutral bands: every default band is a gain type at 0 dB (exact identity)
    for b in 0..kind.bands() {
        assert!(eq.set_param(param::band(b, param::GAIN), 0.0));
    }
    eq.set_param(param::ON, 1.0);
    eq.reset();
    eq
}

/// One oracle curve as a configured block.
struct Case {
    name: String,
    eq: Eq,
    mag: Vec<f64>,
    /// Highest band frequency used.
    fmax: f64,
    /// Lowest band frequency used.
    fmin: f64,
}

fn band_cases(fs: f64, d: Discretisation) -> Vec<Case> {
    let j = load("eq-bands.json");
    let mut out = Vec::new();
    for c in j["curves"].as_array().unwrap() {
        let ty = BandType::from_key(c["type"].as_str().unwrap()).unwrap();
        let s = &c["steps"];
        let p = &c["params"];
        let steps = [
            s["f"].as_i64().unwrap(),
            s["g"].as_i64().unwrap(),
            s["q"].as_i64().unwrap(),
        ];
        let params = [
            p["f"].as_f64().unwrap(),
            p["g"].as_f64().unwrap(),
            p["q"].as_f64().unwrap(),
        ];
        let v = check_decode(steps, params);
        // identical code for every strip type (X007): use a bus band 3
        let mut eq = new_eq(EqKind::Bus, fs, d);
        set_band(&mut eq, 2, ty, v);
        eq.reset();
        out.push(Case {
            name: c["case"].as_str().unwrap().to_string(),
            eq,
            mag: f64s(&c["mag_db"]),
            fmax: params[0],
            fmin: params[0],
        });
    }
    out
}

fn xover_cases(fs: f64, d: Discretisation) -> Vec<Case> {
    let j = load("eq-xover.json");
    let mut out = Vec::new();
    for c in j["curves"].as_array().unwrap() {
        let ty = BandType::from_key(c["type"].as_str().unwrap()).unwrap();
        let band = c["band"].as_u64().unwrap() as usize - 1;
        let s = &c["steps"];
        let p = &c["params"];
        let v = check_decode(
            [
                s["f"].as_i64().unwrap(),
                s["g"].as_i64().unwrap(),
                s["q"].as_i64().unwrap(),
            ],
            [
                p["f"].as_f64().unwrap(),
                p["g"].as_f64().unwrap(),
                p["q"].as_f64().unwrap(),
            ],
        );
        let mut eq = new_eq(EqKind::MainMatrix, fs, d);
        set_band(&mut eq, band, ty, v);
        eq.reset();
        out.push(Case {
            name: c["case"].as_str().unwrap().to_string(),
            eq,
            mag: f64s(&c["mag_db"]),
            fmax: v[0] as f64,
            fmin: v[0] as f64,
        });
    }
    out
}

fn combined_cases(fs: f64, d: Discretisation) -> Vec<Case> {
    let j = load("eq-combined.json");
    let mut out = Vec::new();
    for c in j["curves"].as_array().unwrap() {
        let kind = match c["strip_index"].as_u64().unwrap() {
            0..=47 => EqKind::Input,
            48..=63 => EqKind::Bus,
            _ => EqKind::MainMatrix,
        };
        let mut eq = new_eq(kind, fs, d);
        let mut fmax = 0.0f64;
        let mut fmin = f64::MAX;
        for b in c["bands"].as_array().unwrap() {
            let ty = BandType::from_key(b["type"].as_str().unwrap()).unwrap();
            let band = b["band"].as_u64().unwrap() as usize - 1;
            let st: Vec<i64> = b["steps"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_i64().unwrap())
                .collect();
            let pr = f64s(&b["params"]);
            let v = check_decode([st[0], st[1], st[2]], [pr[0], pr[1], pr[2]]);
            set_band(&mut eq, band, ty, v);
            if eq.effective_type(band).is_some() {
                fmax = fmax.max(pr[0]);
                fmin = fmin.min(pr[0]);
            }
        }
        eq.reset();
        out.push(Case {
            name: c["case"].as_str().unwrap().to_string(),
            eq,
            mag: f64s(&c["mag_db"]),
            fmax,
            fmin,
        });
    }
    out
}

fn freqs() -> Vec<f64> {
    f64s(&load("eq-bands.json")["freq_hz"])
}

/// Max |model - oracle| over the oracle grid (points above the oracle's -120 dB floor).
fn analytic_dev(cases: &[Case], freqs: &[f64]) -> (f64, String) {
    let mut worst = (0.0, String::new());
    for c in cases {
        for (&f, &m) in freqs.iter().zip(&c.mag) {
            if m <= -120.0 {
                continue;
            }
            let e = (c.eq.magnitude_db(f) - m).abs();
            if e > worst.0 {
                worst = (e, format!("{} @ {f:.1} Hz", c.name));
            }
        }
    }
    worst
}

#[test]
fn oracle_96k_bands_xover_combined() {
    let fr = freqs();
    for (what, cases) in [
        ("eq-bands", band_cases(96_000.0, Discretisation::Bilinear)),
        ("eq-xover", xover_cases(96_000.0, Discretisation::Bilinear)),
        (
            "eq-combined",
            combined_cases(96_000.0, Discretisation::Bilinear),
        ),
    ] {
        assert!(!cases.is_empty());
        let (e, at) = analytic_dev(&cases, &fr);
        println!("{what}: {} curves, max dev {e:.2e} dB ({at})", cases.len());
        assert!(e < ORACLE_TOL_DB, "{what}: {e} dB at {at}");
    }
}

#[test]
fn oracle_96k_every_band_type_covered() {
    let b = band_cases(96_000.0, Discretisation::Bilinear);
    let x = xover_cases(96_000.0, Discretisation::Bilinear);
    for t in BandType::ALL {
        let n = b
            .iter()
            .chain(&x)
            .filter(|c| c.name.contains(&format!(" {} ", t.key())) || c.name.starts_with(t.key()))
            .count();
        assert!(n >= 20, "{t:?}: {n} curves");
    }
}

/// `20 log10 |sum h[n] e^{-j w n}|` (Horner in z^-1: one complex multiply per sample).
fn dtft_db(h: &[f64], w: f64) -> f64 {
    let (zr, zi) = (w.cos(), -w.sin());
    let (mut ar, mut ai) = (0.0f64, 0.0f64);
    for &x in h.iter().rev() {
        let r = ar * zr - ai * zi + x;
        ai = ar * zi + ai * zr;
        ar = r;
    }
    10.0 * (ar * ar + ai * ai).log10()
}

/// Processed (RT path) impulse response vs oracle at 96 kHz for curves `step`-sampled, all bands >= 150 Hz
/// (so 2^17 samples cover the decay).
fn processed_dev(step: usize) -> (f64, usize) {
    let fs = 96_000.0;
    let fr = freqs();
    let n = 1 << 17;
    let mut worst = 0.0f64;
    let mut count = 0;
    let mut all = band_cases(fs, Discretisation::Bilinear);
    all.extend(xover_cases(fs, Discretisation::Bilinear));
    all.extend(combined_cases(fs, Discretisation::Bilinear));
    for mut c in all.into_iter().step_by(step) {
        if c.fmin < 150.0 {
            continue;
        }
        count += 1;
        let mut l = vec![0.0f32; n];
        let mut r = vec![0.0f32; n];
        l[0] = 1.0;
        r[0] = 1.0;
        for (a, b) in l.chunks_mut(64).zip(r.chunks_mut(64)) {
            c.eq.process(a, Some(b));
        }
        assert_eq!(l, r, "{}: stereo-linked channels differ", c.name);
        // decayed tail (f32 samples below 1e-10) contributes nothing measurable
        let end = l.iter().rposition(|x| x.abs() > 1e-10).unwrap_or(0) + 1;
        assert!(end < n, "{}: impulse response not decayed", c.name);
        let h: Vec<f64> = l[..end].iter().map(|&x| x as f64).collect();
        for (&f, &m) in fr.iter().zip(&c.mag) {
            if m <= -60.0 {
                continue; // f32 output samples
            }
            let got = dtft_db(&h, 2.0 * core::f64::consts::PI * f / fs);
            let e = (got - m).abs();
            assert!(e < ORACLE_TOL_DB, "{} @ {f}: {got} vs {m}", c.name);
            worst = worst.max(e);
        }
    }
    (worst, count)
}

#[test]
fn oracle_96k_processed_sampled() {
    let (e, n) = processed_dev(23);
    assert!(n > 50);
    println!("processed (sampled, {n} curves) max dev {e:.2e} dB");
}

#[test]
#[ignore = "slow: run with make check-full"]
fn oracle_96k_processed_all() {
    let (e, n) = processed_dev(1);
    println!("processed (all with bands >= 150 Hz: {n} curves) max dev {e:.2e} dB");
}

/// 48 kHz vs the 96 kHz oracle: returns (max excess over the slope-aware tolerance, max plain dev on flat
/// points |slope| <= 1 dB/oct).
fn dev_48k(cases: &[Case], freqs: &[f64], fs: f64) -> (f64, f64, String) {
    let mut excess = f64::MIN;
    let mut flat = 0.0f64;
    let mut at = String::new();
    for c in cases.iter().filter(|c| c.fmax <= 5100.0) {
        let m = &c.mag;
        for (i, &f) in freqs.iter().enumerate() {
            if f > 6000.0 || m[i] < -40.0 {
                continue;
            }
            let lo = m[i.saturating_sub(1)];
            let hi = m[(i + 1).min(m.len() - 1)];
            let slope = (m[i] - lo).abs().max((hi - m[i]).abs()) * 12.0; // grid is 1/12 octave
            let e = (c.eq.magnitude_db(f) - m[i]).abs();
            // warping grows as (f/fs)^2: 0.05 octave at 48 kHz
            let x = e - (0.1 + 0.05 * (48_000.0 / fs) * (48_000.0 / fs) * slope);
            if x > excess {
                excess = x;
                at = format!(
                    "{} @ {f:.0} Hz (dev {e:.3}, slope {slope:.1} dB/oct, fs {fs})",
                    c.name
                );
            }
            if slope <= 1.0 {
                flat = flat.max(e);
            }
        }
    }
    (excess, flat, at)
}

#[test]
fn oracle_48k_below_6k() {
    let fr = freqs();
    for fs in [48_000.0, 44_100.0] {
        for d in [Discretisation::Bilinear, Discretisation::Matched] {
            for (what, cases) in [
                ("eq-bands", band_cases(fs, d)),
                ("eq-xover", xover_cases(fs, d)),
                ("eq-combined", combined_cases(fs, d)),
            ] {
                let (x, flat, at) = dev_48k(&cases, &fr, fs);
                println!(
                    "{what} {d:?} fs {fs}: flat-region max dev {flat:.3} dB, worst excess {x:.3} ({at})"
                );
                assert!(x < 0.0, "{what} {d:?}: {at}");
                assert!(flat < 0.1, "{what} {d:?}: flat {flat}");
            }
        }
    }
}

#[test]
fn bilinear_48k_is_warped_analog_law() {
    // The 48 kHz design is the same analog prototype, pre-warped at f: H48(f) = H96(f') with
    // tan(pi f'/96k)/tan(pi f0/96k) = tan(pi f/48k)/tan(pi f0/48k).
    let fr = freqs();
    let b96 = band_cases(96_000.0, Discretisation::Bilinear);
    let b48 = band_cases(48_000.0, Discretisation::Bilinear);
    let mut worst = 0.0f64;
    for (a, b) in b96.iter().zip(&b48).step_by(3) {
        let f0 = a.eq.params().bands[2].freq as f64;
        if f0 >= 20_000.0 {
            continue;
        }
        let ty = a.eq.params().bands[2].ty;
        let ratio = |fs: f64| (core::f64::consts::PI * f0 / fs).tan();
        for &f in fr.iter().filter(|&&f| f < 23_000.0) {
            let x = (core::f64::consts::PI * f / 48_000.0).tan() / ratio(48_000.0);
            let f96 = (x * ratio(96_000.0)).atan() * 96_000.0 / core::f64::consts::PI;
            let want = a.eq.magnitude_db(f96);
            if want < -100.0 {
                continue;
            }
            let e = (b.eq.magnitude_db(f) - want).abs();
            assert!(e < 1e-6, "{ty:?} {} @ {f}: {e}", a.name);
            worst = worst.max(e);
        }
    }
    println!("48k warped-law max dev {worst:.2e} dB");
}

/// Near Nyquist (bands at 10 / 20 kHz evaluated up to 20 kHz, 48 kHz): how far each discretisation is from
/// the 96 kHz display (which is itself within ~1 dB of the analog prototype there). Documents the
/// [`DEFAULT_DISCRETISATION`] trade-off for X062; asserts the decramped option is the closer one overall.
#[test]
fn near_nyquist_discretisation_report() {
    let fr = freqs();
    let mut res = Vec::new();
    for d in [Discretisation::Bilinear, Discretisation::Matched] {
        let cases = band_cases(48_000.0, d);
        let (mut worst, mut sum, mut n) = (0.0f64, 0.0f64, 0usize);
        for c in cases
            .iter()
            .filter(|c| c.fmax >= 10_000.0 && c.fmax < 19_000.0)
        {
            for (&f, &m) in fr.iter().zip(&c.mag) {
                if !(6000.0..=20_000.0).contains(&f) || m < -40.0 {
                    continue;
                }
                let e = (c.eq.magnitude_db(f) - m).abs();
                worst = worst.max(e);
                sum += e;
                n += 1;
            }
        }
        println!(
            "{d:?} @48k, 10 kHz bands, 6..20 kHz: mean |dev| {:.3} dB, max {worst:.2} dB vs 96 kHz display",
            sum / n as f64
        );
        res.push(sum / n as f64);
    }
    assert!(res[1] < res[0], "{res:?}");
    assert_eq!(
        x32_blocks::eq::DEFAULT_DISCRETISATION,
        Discretisation::Bilinear
    );
}
