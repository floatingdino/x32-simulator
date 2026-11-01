//! X031/X032 oracle tests against X32-Edit's reference curves (X007, docs/research/reference-curves.md
//! §4): `data/reference-curves/lowcut.json`, `keyfilter.json`, `gate-static.json`.
//!
//! Tolerances (§4): same design at the display rate fs = 96 kHz vs `mag_db` < 0.01 dB everywhere
//! (proves prototype + parameter mapping); at the engine rate 48 kHz < 0.1 dB below fs/8 (6 kHz);
//! gate static curves < 0.01 dB. Parameters are driven from the curves' int `steps` through the
//! schema tapers (`x32-model`) and the blocks' `set_param` path wherever the oracle gives steps.

use serde_json::Value as J;
use x32_blocks::gate::{param as gp, GateBlock, GateMode, GateParams};
use x32_blocks::input::{param as ip, value_f32, InputBlock, InputConfig};
use x32_blocks::key::KeyFilterType;
use x32_blocks::lowcut::Slope;
use x32_dsp::biquad::{butterworth, CutKind};
use x32_dsp::gain::db_to_lin;
use x32_dsp::Complex;
use x32_engine::strip::{StripAudio, StripBlock};
use x32_engine::ProcessCtx;
use x32_model::{Schema, Value};

fn load(name: &str) -> J {
    let p = format!(
        "{}/../../data/reference-curves/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(&p).expect(&p)).unwrap()
}

fn floats(v: &J) -> Vec<f64> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_f64().unwrap())
        .collect()
}

/// Engineering value of `path` at int step `step` (the console's own taper).
fn at_step(path: &str, step: i64) -> f32 {
    let s = Schema::get();
    let def = s.static_def(s.lookup_param(path).unwrap());
    value_f32(def.decode(step as i32).unwrap()).unwrap()
}

fn ctx(cycle: u64, n: usize, fs: f64) -> ProcessCtx {
    ProcessCtx {
        cycle,
        block_size: n,
        sample_rate: fs as f32,
    }
}

/// Steady-state gain (dB) of a mono block for a sine at `f` (1 s settle, peak over the last 0.5 s).
fn sine_db(b: &mut dyn StripBlock, f: f64, fs: f64) -> f64 {
    let n = fs as usize;
    let mut x: Vec<f32> = (0..n)
        .map(|i| (2.0 * std::f64::consts::PI * f * i as f64 / fs).sin() as f32)
        .collect();
    b.process(&ctx(1, n, fs), &mut StripAudio::mono(&mut x));
    let p = x[n / 2..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
    20.0 * (p as f64).log10()
}

/// Analog Butterworth high-pass magnitude (dB) of `order` at `f` for corner `fc`.
fn bw_hp_analog_db(order: usize, fc: f64, f: f64) -> f64 {
    let r = (f / fc).powi(2 * order as i32);
    10.0 * (r / (1.0 + r)).log10()
}

#[test]
fn lowcut_matches_x32_edit_and_prototype() {
    let j = load("lowcut");
    let freqs = floats(&j["freq_hz"]);
    let curves = j["curves"].as_array().unwrap();
    assert_eq!(curves.len(), 21);
    let (mut worst96, mut worst48, mut worst_slopes) = (0.0f64, 0.0f64, 0.0f64);
    for c in curves {
        let step = c["steps"]["hpf"].as_i64().unwrap();
        let f = at_step("/ch/01/preamp/hpf", step);
        assert_eq!(f, c["params"]["f"].as_f64().unwrap() as f32, "taper");
        let mag = floats(&c["mag_db"]);
        // Same design (24 dB/oct, X32-Edit's only drawing) at the display rate.
        let s96 = butterworth(CutKind::Highpass, 96_000.0, f as f64, Slope::Db24.order());
        let s48 = butterworth(CutKind::Highpass, 48_000.0, f as f64, Slope::Db24.order());
        for (&fr, &m) in freqs.iter().zip(&mag) {
            if m < -120.0 {
                continue;
            }
            let d96 = 20.0 * s96.response(96_000.0, fr).norm().log10() - m;
            worst96 = worst96.max(d96.abs());
            if fr <= 6000.0 {
                let d48 = 20.0 * s48.response(48_000.0, fr).norm().log10() - m;
                worst48 = worst48.max(d48.abs());
            }
        }
        // 12/18/24 at 48 kHz vs the analog Butterworth prototype of that order [I], < 0.1 dB.
        for s in [Slope::Db12, Slope::Db18, Slope::Db24] {
            let sec = butterworth(CutKind::Highpass, 48_000.0, f as f64, s.order());
            for &fr in freqs.iter().filter(|&&fr| fr <= 6000.0) {
                let want = bw_hp_analog_db(s.order(), f as f64, fr);
                if want < -100.0 {
                    continue;
                }
                let d = 20.0 * sec.response(48_000.0, fr).norm().log10() - want;
                worst_slopes = worst_slopes.max(d.abs());
            }
        }
    }
    eprintln!("lowcut worst |dev| 96k {worst96:.2e} dB, 48k {worst48:.2e} dB, 12/18/24 vs analog {worst_slopes:.2e} dB");
    assert!(worst96 < 0.01, "96 kHz {worst96}");
    assert!(worst48 < 0.1, "48 kHz {worst48}");
    assert!(worst_slopes < 0.1, "slopes {worst_slopes}");
}

#[test]
fn lowcut_block_frequency_response() {
    // The real block (set_param path, smoothing settled) measured with sines at 48 kHz: within
    // 0.1 dB of the analog prototype (the "FR within 0.1 dB of spec" criterion).
    let fs = 48_000.0;
    let mut worst = 0.0f64;
    for (slope, idx) in [(Slope::Db12, 0.0), (Slope::Db18, 1.0), (Slope::Db24, 2.0)] {
        for step in [0i64, 50, 100] {
            let fc = at_step("/ch/01/preamp/hpf", step);
            let mut b = InputBlock::new(InputConfig::channel(fs), None);
            b.set_param(ip::HP_ON, 1.0);
            b.set_param(ip::HP_SLOPE, idx);
            b.set_param(ip::HPF, fc);
            b.reset();
            for k in [0.5f64, 1.0, 2.0, 4.0, 16.0] {
                let f = fc as f64 * k;
                let want = bw_hp_analog_db(slope.order(), fc as f64, f);
                let got = sine_db(&mut b, f, fs);
                worst = worst.max((got - want).abs());
                assert!(
                    (got - want).abs() < 0.1,
                    "{slope:?} fc {fc} f {f}: {got} vs {want}"
                );
            }
        }
    }
    eprintln!("lowcut block FR worst |dev| {worst:.3e} dB");
}

/// Analog key-filter prototype `H(s)` (X007) at normalised `s = j w`.
fn key_analog(t: KeyFilterType, w: f64) -> Complex {
    let s = Complex::new(0.0, w);
    let one = Complex::new(1.0, 0.0);
    let sq2 = std::f64::consts::SQRT_2;
    match t {
        KeyFilterType::Lc6 => s / (s + one),
        KeyFilterType::Hc6 => one / (s + one),
        KeyFilterType::Lc12 => s * s / (s * s + s * sq2 + one),
        KeyFilterType::Hc12 => one / (s * s + s * sq2 + one),
        bp => {
            let q = bp.q().unwrap();
            (s * (1.0 / q)) / (s * s + s * (1.0 / q) + one)
        }
    }
}

#[test]
fn keyfilter_matches_x32_edit() {
    let j = load("keyfilter");
    let freqs = floats(&j["freq_hz"]);
    let curves = j["curves"].as_array().unwrap();
    assert_eq!(curves.len(), 99);
    let (mut worst96, mut worst48, mut worst_warp) = (0.0f64, 0.0f64, 0.0f64);
    let fs = 48_000.0;
    for c in curves {
        let token = c["type"].as_str().unwrap();
        let t = *KeyFilterType::ALL
            .iter()
            .find(|t| t.token() == token)
            .unwrap();
        let step = c["steps"]["f"].as_i64().unwrap();
        let f = at_step("/ch/01/gate/filter/f", step);
        assert_eq!(f, c["params"]["f"].as_f64().unwrap() as f32, "taper");
        // through the gate's set_param path
        let mut g = GateBlock::new(fs, 64, None);
        g.set_param(gp::FILTER_TYPE, t as u32 as f32);
        g.set_param(gp::FILTER_F, f);
        assert_eq!(g.filter_mut().kind(), t);
        let c48 = g.filter_mut().coeffs();
        let c96 = t.coeffs(f as f64, 96_000.0);
        let mag = floats(&c["mag_db"]);
        let kc = (std::f64::consts::PI * f as f64 / fs).tan();
        for (&fr, &m) in freqs.iter().zip(&mag) {
            if m < -120.0 {
                continue;
            }
            // (2) the same design at the display rate: exact
            worst96 = worst96.max((c96.magnitude_db(96_000.0, fr) - m).abs());
            let got = c48.magnitude_db(fs, fr);
            // tight check of the chosen discretisation at 48 kHz: bilinear, prewarped at f
            if fr < fs / 2.0 {
                let w = (std::f64::consts::PI * fr / fs).tan() / kc;
                let want = key_analog(t, w).db();
                if want > -150.0 {
                    worst_warp = worst_warp.max((got - want).abs());
                }
            }
            // (3) vs the oracle at 48 kHz in the low band (f <= 1.3 kHz, fr <= 2 kHz). Bilinear
            // warping at 48 vs 96 kHz grows above that: up to 0.64 dB at 5.7 kHz (HC12 stopband),
            // 0.43 dB for LC12 at 5 kHz; see the X032 log.
            if fr <= 2000.0 && f <= 1300.0 {
                worst48 = worst48.max((got - m).abs());
            }
        }
    }
    eprintln!(
        "keyfilter worst |dev| 96k {worst96:.2e} dB, 48k low band {worst48:.2e} dB, 48k vs warped prototype {worst_warp:.2e} dB"
    );
    assert!(worst96 < 0.01, "96 kHz {worst96}");
    assert!(worst48 < 0.1, "48 kHz {worst48}");
    assert!(worst_warp < 1e-3, "48 kHz warped prototype {worst_warp}");
}

#[test]
fn gate_static_curves_match_x32_edit() {
    let j = load("gate-static");
    let input = floats(&j["input_db"]);
    let curves = j["curves"].as_array().unwrap();
    assert_eq!(curves.len(), 175);
    let s = Schema::get();
    let modes = ["EXP2", "EXP3", "EXP4", "GATE", "DUCK"];
    let quant = |path: &str, v: f64| -> f32 {
        // value -> nearest step -> engineering value (the scene/OSC path)
        let def = s.static_def(s.lookup_param(path).unwrap());
        let raw = def.encode(Value::Float(v as f32)).unwrap();
        value_f32(def.decode(raw).unwrap()).unwrap()
    };
    let mut worst = 0.0f64;
    let mut worst_law = 0.0f64;
    for c in curves {
        let mode = c["mode"].as_str().unwrap();
        let mi = modes.iter().position(|m| *m == mode).unwrap();
        let thr = quant("/ch/01/gate/thr", c["params"]["thr"].as_f64().unwrap());
        let range = quant("/ch/01/gate/range", c["params"]["range"].as_f64().unwrap());
        assert_eq!(thr as f64, c["params"]["thr"].as_f64().unwrap());
        assert_eq!(range as f64, c["params"]["range"].as_f64().unwrap());
        let out = floats(&c["out_db"]);
        let law = GateParams {
            mode: GateMode::from_index(mi as u32).unwrap(),
            thr_db: thr,
            range_db: range,
            ..Default::default()
        };
        let mut g = GateBlock::new(48_000.0, 64, None);
        for (p, v) in [
            (gp::ON, 1.0),
            (gp::MODE, mi as f32),
            (gp::THR, thr),
            (gp::RANGE, range),
            (gp::ATTACK, 0.0),
            (gp::HOLD, 0.02),
            (gp::RELEASE, 5.0),
        ] {
            g.set_param(p, v);
        }
        for (&x, &want) in input.iter().zip(&out) {
            worst_law = worst_law.max((x + law.static_gain_db(x as f32) as f64 - want).abs());
            g.reset();
            let lin = db_to_lin(x as f32);
            let mut buf = [lin; 64];
            g.process(&ctx(1, 64, 48_000.0), &mut StripAudio::mono(&mut buf));
            let y = 20.0 * (buf[63] as f64).log10();
            let d = (y - want).abs();
            assert!(d < 0.01, "{} x {x}: {y} vs {want}", c["case"]);
            worst = worst.max(d);
        }
    }
    eprintln!("gate static worst |dev| block {worst:.2e} dB, law {worst_law:.2e} dB");
}
