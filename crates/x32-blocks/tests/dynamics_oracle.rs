//! X034: the dynamics block against the X32-Edit oracles (X007, docs/research/reference-curves.md):
//! `data/reference-curves/dyn-static.json` (722 static curves) and `keyfilter.json` (99 key-filter curves).
//!
//! - The static gain computer must match every `out_db` point to < 0.01 dB (the JSON is rounded to 1e-3).
//! - End to end (DC key, PEAK detector, instant attack): the block's settled GR matches the oracle to
//!   < 0.01 dB on a sample of curves/points (`make check`); every curve and point under `--include-ignored`.
//! - The key filter designed at 96 kHz reproduces `mag_db` to < 0.01 dB, its `biquads` to 1e-6 (X32-Edit uses f32 `tanf`).

use serde_json::Value;
use x32_blocks::dynamics::*;
use x32_dsp::gain::db_to_lin;

fn load(name: &str) -> Value {
    let p = format!(
        "{}/../../data/reference-curves/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p}: {e}")))
        .unwrap()
}

struct Curve {
    case: String,
    mode: DynMode,
    thr: f32,
    ratio: f32,
    knee: f32,
    out: Vec<f64>,
}

fn dyn_curves() -> (Vec<f64>, Vec<Curve>) {
    let j = load("dyn-static.json");
    let input: Vec<f64> = j["input_db"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    let curves = j["curves"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            let p = &c["params"];
            Curve {
                case: c["case"].as_str().unwrap().to_string(),
                mode: match c["mode"].as_str().unwrap() {
                    "COMP" => DynMode::Comp,
                    "EXP" => DynMode::Exp,
                    m => panic!("mode {m}"),
                },
                thr: p["thr"].as_f64().unwrap() as f32,
                ratio: p["ratio"].as_str().unwrap().parse().unwrap(),
                knee: p["knee"].as_f64().unwrap() as f32,
                out: c["out_db"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_f64().unwrap())
                    .collect(),
            }
        })
        .collect();
    (input, curves)
}

#[test]
fn static_law_matches_dyn_static_json() {
    let (input, curves) = dyn_curves();
    assert_eq!(curves.len(), 722);
    let mut worst = 0.0f64;
    let mut n = 0;
    for c in &curves {
        assert!(
            RATIOS.contains(&c.ratio),
            "{}: ratio in the X32 list",
            c.case
        );
        for (x, &y) in input.iter().zip(&c.out) {
            let got = static_out_db(c.mode, c.thr, c.ratio, c.knee, *x as f32) as f64;
            // f32 relative rounding on outputs down to -6000 dB (EXP 1:100)
            let tol = 0.01 + 2e-6 * y.abs();
            let e = (got - y).abs();
            assert!(e < tol, "{} x {x}: {got} vs {y}", c.case);
            if y > -200.0 {
                worst = worst.max(e);
            }
            n += 1;
        }
    }
    eprintln!("dyn-static: {n} points, max |model - oracle| = {worst:.2e} dB (outputs > -200 dB)");
    assert!(worst < 2e-3, "{worst}");
}

/// Settled GR (dB, as the meter reports it) of the full block for a DC key at `x_db`.
fn block_gain_db(d: &mut Dynamics, x_db: f32) -> f32 {
    d.reset();
    let x = db_to_lin(x_db);
    let mut buf = [x; 480];
    for _ in 0..10 {
        buf.fill(x);
        d.process_mono(&mut buf, None);
    }
    -d.gain_reduction_db()
}

fn end_to_end(curve_step: usize, point_step: usize) -> (usize, f64) {
    let (input, curves) = dyn_curves();
    let mut worst = 0.0f64;
    let mut n = 0;
    for c in curves.iter().step_by(curve_step) {
        let mut d = Dynamics::new(DynParams {
            on: true,
            mode: c.mode,
            det: Detector::Peak,
            env: Envelope::Log,
            thr_db: c.thr,
            ratio: c.ratio,
            knee: c.knee,
            attack_ms: 0.0,
            hold_ms: 0.02,
            release_ms: 5.0,
            auto: false,
            ..DynParams::default()
        });
        for (x, &y) in input.iter().zip(&c.out).step_by(point_step) {
            let want = (y - x).max(-EXP_MAX_RANGE_DB as f64);
            let got = block_gain_db(&mut d, *x as f32) as f64;
            let e = (got - want).abs();
            assert!(e < 0.01, "{} x {x}: block {got} vs oracle {want}", c.case);
            worst = worst.max(e);
            n += 1;
        }
    }
    (n, worst)
}

#[test]
fn block_static_gain_matches_oracle_sampled() {
    let (n, worst) = end_to_end(7, 13);
    eprintln!("dyn-static end to end (sampled): {n} points, max error {worst:.2e} dB");
}

#[test]
#[ignore = "slow: run with make check-full"]
fn block_static_gain_matches_oracle_full() {
    let (n, worst) = end_to_end(1, 1);
    eprintln!("dyn-static end to end (full): {n} points, max error {worst:.2e} dB");
}

#[test]
fn key_filter_matches_keyfilter_json() {
    let j = load("keyfilter.json");
    let fs = j["fs_display"].as_f64().unwrap();
    let freqs: Vec<f64> = j["freq_hz"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    let curves = j["curves"].as_array().unwrap();
    assert_eq!(curves.len(), 99);
    let (mut worst_mag, mut worst_coef) = (0.0f64, 0.0f64);
    for c in curves {
        let token = c["type"].as_str().unwrap();
        let kind = *KeyFilterType::ALL
            .iter()
            .find(|k| k.token() == token)
            .unwrap_or_else(|| panic!("type {token}"));
        let f = c["params"]["f"].as_f64().unwrap();
        let co = key_filter_coeffs(kind, f, fs);
        let bq = c["biquads"][0].as_array().unwrap();
        let want: Vec<f64> = bq.iter().map(|v| v.as_f64().unwrap()).collect();
        let got = [co.b0, co.b1, co.b2, co.a1, co.a2];
        for (g, w) in got.iter().zip(&want) {
            worst_coef = worst_coef.max((g - w).abs());
        }
        for (fr, m) in freqs.iter().zip(c["mag_db"].as_array().unwrap()) {
            let m = m.as_f64().unwrap();
            if m < -120.0 {
                continue;
            }
            let e = (co.magnitude_db(fs, *fr) - m).abs();
            assert!(e < 0.01, "{} at {fr} Hz: {e}", c["case"]);
            worst_mag = worst_mag.max(e);
        }
    }
    eprintln!(
        "keyfilter: max |mag - oracle| = {worst_mag:.2e} dB, max coeff diff {worst_coef:.2e}"
    );
    // X32-Edit computes K with float `tanf` (X007), so coefficients agree to ~1e-7, not 1e-12.
    assert!(worst_coef < 1e-6, "{worst_coef}");
}
