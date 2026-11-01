//! X062: consolidated fidelity suite. Measures every channel block and all 61 FX types, checks each
//! measurement against the oracle that exists for it and writes `docs/fidelity-report.md`.
//!
//! * `cargo test -p x32-blocks --test fidelity_all`: the sampled fast set (part of `make check`).
//! * `make fidelity-report`: the `#[ignore]`d full variant in release (every reference curve, longer
//!   impulse responses); with `X32_FIDELITY_REPORT=<path>` it writes the report there (otherwise to
//!   `$CARGO_TARGET_TMPDIR/fidelity-report.md`, as the fast variant always does).
//! * `committed_report_lists_every_block_and_fx_type` checks the committed report covers everything.
//!
//! Oracles (column "Oracle"):
//! * **X32-Edit curve**: X007's reference curves (`data/reference-curves/*.json`, exact prototypes at
//!   X32-Edit's 96 kHz display rate; docs/research/reference-curves.md).
//! * **param spec**: the parameter's documented meaning (Decay = mid-band RT60, delay Time in ms,
//!   pitch Semi, GEQ slider gain), as the X32 manual / family task logs define it.
//! * **model contract**: what the rest of the simulator relies on (an FX type's reported latency is the
//!   delay the rack compensates).
//! * **WING lineage**: the WING's documented law for the same block (X32 lineage plausible, [H]).
//! * **none**: no oracle without a console. The row reports the measured value and is UNVERIFIED;
//!   docs/VERIFY-ON-HARDWARE.md says how `tools/verify-hardware` measures it.
//!
//! Forked from wing-simulator `crates/wing-blocks/tests/fidelity_all.rs` @ 957b406 (T072): row model,
//! sampled/full modes, report writer and the committed-report check. The measurements are X32's own.

use serde_json::Value;
use std::f64::consts::PI;
use std::path::PathBuf;
use std::time::Duration;

use x32_blocks::dynamics::{
    static_out_db, Detector, DynMode, DynParams, Dynamics, Envelope, EXP_MAX_RANGE_DB,
};
use x32_blocks::eq::{param as eqp, BandType, Eq, EqKind, DEFAULT_DISCRETISATION};
use x32_blocks::fx::{FxModel, Registry, TypeSpec};
use x32_blocks::gate::{param as gp, GateBlock, GateMode, GateParams};
use x32_blocks::key::KeyFilterType;
use x32_blocks::lowcut::Slope;
use x32_dsp::biquad::{butterworth, CutKind};
use x32_dsp::design::Discretisation;
use x32_dsp::gain::db_to_lin;
use x32_dsp::{BiquadF64, Coeffs};
use x32_engine::strip::{StripAudio, StripBlock};
use x32_engine::ProcessCtx;

const FS: f64 = 48_000.0;
const BLOCK: usize = 64;
/// Samples a reported FX latency may precede the first output energy (see `fx_all`).
const ONSET_SLACK: usize = 4;

/// Sampling: the fast set thins the oracle grids and shortens the impulse responses.
#[derive(Clone, Copy)]
struct Mode {
    /// Every `thin`-th curve of the large grids.
    thin: usize,
    /// Reverb impulse response length (s).
    ir_s: f64,
}
const FAST: Mode = Mode { thin: 9, ir_s: 4.0 };
const FULL: Mode = Mode { thin: 1, ir_s: 8.0 };

// ---- rows -------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum Oracle {
    X32Edit,
    ParamSpec,
    Contract,
    Wing,
    None,
}

impl Oracle {
    fn label(self) -> &'static str {
        match self {
            Oracle::X32Edit => "X32-Edit curve",
            Oracle::ParamSpec => "param spec",
            Oracle::Contract => "model contract",
            Oracle::Wing => "WING lineage",
            Oracle::None => "none",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Status {
    Pass,
    Fail,
    Unverified,
    Stub,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Status::Pass => "PASS",
            Status::Fail => "FAIL",
            Status::Unverified => "UNVERIFIED",
            Status::Stub => "STUB",
        }
    }
}

/// One measurement.
#[derive(Clone, Debug)]
struct Row {
    /// `lowcut`, `eq`, `dyn`, `gate`, `keyfilter`, `fx`.
    block: &'static str,
    /// Model / type id (`PEQ`, `HALL`).
    id: String,
    /// What was measured.
    what: String,
    oracle: Oracle,
    /// Measured value (error vs the oracle for checked rows, the quantity itself otherwise).
    value: f64,
    unit: &'static str,
    /// Pass bound on `|value|` (checked rows only).
    tol: Option<f64>,
    /// Worst case / context.
    at: String,
    stub: bool,
}

impl Row {
    fn status(&self) -> Status {
        if self.stub {
            return Status::Stub;
        }
        match self.tol {
            None => Status::Unverified,
            Some(t) if self.value.is_finite() && self.value.abs() <= t => Status::Pass,
            Some(_) => Status::Fail,
        }
    }
}

#[derive(Default)]
struct Out(Vec<Row>);

impl Out {
    #[allow(clippy::too_many_arguments)]
    fn check(
        &mut self,
        block: &'static str,
        id: &str,
        what: &str,
        oracle: Oracle,
        err: (f64, String),
        unit: &'static str,
        tol: f64,
    ) {
        self.push(Row {
            block,
            id: id.into(),
            what: what.into(),
            oracle,
            value: if err.0.is_nan() { f64::INFINITY } else { err.0 },
            unit,
            tol: Some(tol),
            at: err.1,
            stub: false,
        });
    }

    fn measure(
        &mut self,
        block: &'static str,
        id: &str,
        what: &str,
        value: f64,
        unit: &'static str,
        at: impl Into<String>,
    ) {
        self.push(Row {
            block,
            id: id.into(),
            what: what.into(),
            oracle: Oracle::None,
            value,
            unit,
            tol: None,
            at: at.into(),
            stub: false,
        });
    }

    fn push(&mut self, r: Row) {
        eprintln!(
            "{}/{} [{}]: {:.5} {} ({}) {}",
            r.block,
            r.id,
            r.what,
            r.value,
            r.unit,
            r.at,
            r.status().label()
        );
        self.0.push(r);
    }
}

fn track(w: &mut (f64, String), e: f64, what: impl FnOnce() -> String) {
    if e > w.0 || e.is_nan() {
        *w = (e, what());
    }
}

// ---- reference data ---------------------------------------------------------------------------------

fn reference_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data/reference-curves")
}

fn load(name: &str) -> Value {
    let p = reference_dir().join(name);
    serde_json::from_str(&std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p:?}: {e}")))
        .expect("json")
}

fn f64s(v: &Value) -> Vec<f64> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_f64().unwrap())
        .collect()
}

// ---- signal helpers ---------------------------------------------------------------------------------

fn db(x: f64) -> f64 {
    20.0 * x.abs().max(1e-12).log10()
}

fn sine(f: f64, level_db: f64, n: usize) -> Vec<f32> {
    let a = 10f64.powf(level_db / 20.0);
    (0..n)
        .map(|i| (a * (2.0 * PI * f * i as f64 / FS).sin()) as f32)
        .collect()
}

fn rms_db(x: &[f32]) -> f64 {
    let s: f64 = x.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / x.len().max(1) as f64;
    10.0 * s.max(1e-24).log10()
}

/// `20 log10 |sum h[n] e^{-j w n}|`.
fn dtft_db(h: &[f32], f: f64) -> f64 {
    let w = 2.0 * PI * f / FS;
    let (zr, zi) = (w.cos(), -w.sin());
    let (mut ar, mut ai) = (0.0f64, 0.0f64);
    for &x in h.iter().rev() {
        let r = ar * zr - ai * zi + x as f64;
        ai = ar * zi + ai * zr;
        ar = r;
    }
    10.0 * (ar * ar + ai * ai).max(1e-30).log10()
}

/// Amplitude of the DFT bin at `f` over `x` (whole periods expected): `2 |X| / n`.
fn tone_amp(x: &[f32], f: f64) -> f64 {
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for (i, &v) in x.iter().enumerate() {
        let ph = 2.0 * PI * f * i as f64 / FS;
        re += v as f64 * ph.cos();
        im -= v as f64 * ph.sin();
    }
    2.0 * (re * re + im * im).sqrt() / x.len() as f64
}

/// Amplitude of the component at `f` in `x` (Hann window, any length).
fn tone_amp_hann(x: &[f32], f: f64) -> f64 {
    let n = x.len() as f64;
    let (mut re, mut im, mut ws) = (0.0f64, 0.0f64, 0.0f64);
    for (i, &v) in x.iter().enumerate() {
        let w = 0.5 - 0.5 * (2.0 * PI * (i as f64 + 0.5) / n).cos();
        let ph = 2.0 * PI * f * i as f64 / FS;
        re += w * v as f64 * ph.cos();
        im -= w * v as f64 * ph.sin();
        ws += w;
    }
    2.0 * (re * re + im * im).sqrt() / ws
}

/// THD (H2..H10 over H1, %) of the steady part `x` (whole periods of `f0`).
fn thd_pct(x: &[f32], f0: f64) -> f64 {
    let h1 = tone_amp(x, f0);
    let hs: f64 = (2..=10)
        .map(|h| f0 * h as f64)
        .filter(|&f| f < FS / 2.0 - 500.0)
        .map(|f| tone_amp(x, f).powi(2))
        .sum();
    100.0 * hs.sqrt() / h1.max(1e-12)
}

/// Lag (0..=max) maximising the cross-correlation of `y` with `x`.
fn xcorr_lag(x: &[f32], y: &[f32], max: usize) -> usize {
    let n = x.len().min(y.len()) - max;
    (0..=max)
        .max_by(|&a, &b| {
            let c = |lag: usize| -> f64 {
                (0..n).map(|i| x[i] as f64 * y[i + lag] as f64).sum::<f64>()
            };
            c(a).total_cmp(&c(b))
        })
        .unwrap()
}

/// 10 % -> 90 % time (ms) of a gain trace `g` (dB, one value per `hop` samples) between its value
/// at index `a` and its settled value at the end; `None` when it barely moves.
fn ten_ninety_ms(g: &[f64], a: usize, hop: usize) -> Option<f64> {
    let g = &g[a..];
    let tail = (g.len() / 10).max(1);
    let end = g[g.len() - tail..].iter().sum::<f64>() / tail as f64;
    let start = g[0];
    let d = end - start;
    if d.abs() < 1.0 {
        return None;
    }
    let t = |frac: f64| g.iter().position(|&v| (v - start) / d >= frac);
    Some((t(0.9)? as f64 - t(0.1)? as f64).max(0.0) * hop as f64 * 1000.0 / FS)
}

/// Schroeder-integrated decay of the mid band (500 Hz - 2 kHz) of `h`: RT60 (s) from the T20 slope
/// (-5..-25 dB), or `None` when the decay never reaches -25 dB.
fn rt60_mid(h: &[f32]) -> Option<f64> {
    let mut hp = BiquadF64::new(Coeffs::highpass(FS, 500.0, 0.707));
    let mut lp = BiquadF64::new(Coeffs::lowpass(FS, 2000.0, 0.707));
    let e: Vec<f64> = h
        .iter()
        .map(|&x| lp.tick(hp.tick(x as f64)).powi(2))
        .collect();
    let mut sch = vec![0.0f64; e.len() + 1];
    for i in (0..e.len()).rev() {
        sch[i] = sch[i + 1] + e[i];
    }
    let total = sch[0].max(1e-30);
    let lvl = |i: usize| 10.0 * (sch[i] / total).max(1e-30).log10();
    let i5 = (0..e.len()).find(|&i| lvl(i) <= -5.0)?;
    let i25 = (i5..e.len()).find(|&i| lvl(i) <= -25.0)?;
    Some((i25 - i5) as f64 / FS * 3.0)
}

// ---- FX helpers -------------------------------------------------------------------------------------

fn build_fx(t: u16) -> Box<dyn FxModel> {
    Registry::build_stereo(t, FS, BLOCK)
}

fn run(m: &mut dyn FxModel, l: &[f32], r: &[f32]) -> (Vec<f32>, Vec<f32>) {
    let (mut ol, mut or) = (l.to_vec(), r.to_vec());
    for (a, b) in ol.chunks_mut(BLOCK).zip(or.chunks_mut(BLOCK)) {
        m.process(a, b);
    }
    (ol, or)
}

/// Commit parameters and let asynchronous solvers (TruEQ) and smoothers settle on silence.
fn settle(m: &mut dyn FxModel, token: &str) {
    m.commit();
    let mut z = [0.0f32; BLOCK];
    let mut z2 = [0.0f32; BLOCK];
    let async_solver = token.starts_with("TEQ");
    for k in 0..400 {
        m.process(&mut z, &mut z2);
        if async_solver && k % 4 == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    m.reset();
}

fn set(m: &mut dyn FxModel, spec: &TypeSpec, name: &str, v: f32) {
    let pos = spec
        .pos(name)
        .unwrap_or_else(|| panic!("{}: no parameter {name}", spec.token));
    m.set_param(pos, v);
}

/// Deterministic white noise.
fn noise(n: usize, amp: f32, seed: u64) -> Vec<f32> {
    let mut s = seed | 1;
    (0..n)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            ((s >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0) * amp
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Cat {
    /// Linear-ish, time-invariant: EQs, enhancers, saturators, stereo tools.
    Tone,
    /// Compressors, limiters, de-essers, transient designers.
    Dyn,
    Reverb,
    /// GATE / RVRS: envelope-shaped reverbs.
    ShapedReverb,
    Delay,
    /// Time-variant (LFO) effects.
    Mod,
    Pitch,
    /// Combination effects (delay/chorus/flanger + reverb).
    Combo,
}

fn category(token: &str) -> Cat {
    match token {
        "HALL" | "AMBI" | "RPLT" | "ROOM" | "CHAM" | "PLAT" | "VREV" | "VRM" => Cat::Reverb,
        "GATE" | "RVRS" => Cat::ShapedReverb,
        "DLY" | "3TAP" | "4TAP" => Cat::Delay,
        "CRS" | "FLNG" | "PHAS" | "DIMC" | "FILT" | "ROTA" | "PAN" => Cat::Mod,
        "PIT" | "PIT2" | "SUB" => Cat::Pitch,
        "D/RV" | "CR/R" | "FL/R" | "D/CR" | "D/FL" | "MODD" => Cat::Combo,
        "DES" | "DES2" | "WAVD" | "LIM" | "CMB" | "CMB2" | "FAC" | "FAC1M" | "FAC2" | "LEC"
        | "LEC2" | "ULC" | "ULC2" => Cat::Dyn,
        _ => Cat::Tone,
    }
}

// ---- channel blocks ---------------------------------------------------------------------------------

/// Analog Butterworth high-pass magnitude (dB).
fn bw_hp_analog_db(order: usize, fc: f64, f: f64) -> f64 {
    let r = (f / fc).powi(2 * order as i32);
    10.0 * (r / (1.0 + r)).log10()
}

fn lowcut(out: &mut Out) {
    let j = load("lowcut.json");
    let freqs = f64s(&j["freq_hz"]);
    let curves = j["curves"].as_array().unwrap();
    let (mut w96, mut w48) = ((0.0, String::new()), (0.0, String::new()));
    for c in curves {
        let f = c["params"]["f"].as_f64().unwrap();
        let mag = f64s(&c["mag_db"]);
        let s96 = butterworth(CutKind::Highpass, 96_000.0, f, Slope::Db24.order());
        let s48 = butterworth(CutKind::Highpass, FS, f, Slope::Db24.order());
        for (&fr, &m) in freqs.iter().zip(&mag) {
            if m < -120.0 {
                continue;
            }
            let d = (20.0 * s96.response(96_000.0, fr).norm().log10() - m).abs();
            track(&mut w96, d, || format!("{f:.1} Hz @ {fr:.0} Hz"));
            if fr <= 6000.0 {
                let d = (20.0 * s48.response(FS, fr).norm().log10() - m).abs();
                track(&mut w48, d, || format!("{f:.1} Hz @ {fr:.0} Hz"));
            }
        }
    }
    let n = curves.len();
    out.check(
        "lowcut",
        "24 dB/oct",
        &format!("{n} curves @96 kHz vs lowcut.json"),
        Oracle::X32Edit,
        w96,
        "dB",
        0.01,
    );
    out.check(
        "lowcut",
        "24 dB/oct",
        &format!("{n} curves @48 kHz <= 6 kHz vs lowcut.json"),
        Oracle::X32Edit,
        w48,
        "dB",
        0.1,
    );
    // X32-Edit always draws 24 dB/oct; the 12 / 18 dB slopes are assumed Butterworth [H].
    for s in [Slope::Db12, Slope::Db18] {
        let fc = 100.0;
        let sec = butterworth(CutKind::Highpass, FS, fc, s.order());
        let at = 20.0 * sec.response(FS, fc / 2.0).norm().log10();
        let mut w = 0.0f64;
        for k in [0.25f64, 0.5, 1.0, 2.0, 4.0] {
            let got = 20.0 * sec.response(FS, fc * k).norm().log10();
            w = w.max((got - bw_hp_analog_db(s.order(), fc, fc * k)).abs());
        }
        out.measure(
            "lowcut",
            &format!("{} dB/oct", s.order() * 6),
            "response one octave below a 100 Hz corner (Butterworth assumed)",
            at,
            "dB",
            format!("max {w:.3} dB from analog Butterworth; X32-Edit draws only 24 dB/oct"),
        );
    }
}

fn keyfilter(out: &mut Out) {
    let j = load("keyfilter.json");
    let freqs = f64s(&j["freq_hz"]);
    let curves = j["curves"].as_array().unwrap();
    let mut w = (0.0, String::new());
    let mut w48 = (0.0, String::new());
    for c in curves {
        let token = c["type"].as_str().unwrap();
        let t = *KeyFilterType::ALL
            .iter()
            .find(|t| t.token() == token)
            .unwrap();
        let f = c["params"]["f"].as_f64().unwrap() as f32;
        // through the gate's parameter path, designed at the display rate
        let mut g = GateBlock::new(96_000.0, 64, None);
        g.set_param(gp::FILTER_TYPE, t as u32 as f32);
        g.set_param(gp::FILTER_F, f);
        let co = g.filter_mut().coeffs();
        let mut g48 = GateBlock::new(FS, 64, None);
        g48.set_param(gp::FILTER_TYPE, t as u32 as f32);
        g48.set_param(gp::FILTER_F, f);
        let c48 = g48.filter_mut().coeffs();
        for (&fr, m) in freqs.iter().zip(f64s(&c["mag_db"])) {
            if m < -120.0 {
                continue;
            }
            let d = (co.magnitude_db(96_000.0, fr) - m).abs();
            track(&mut w, d, || format!("{token} {f} Hz @ {fr:.0} Hz"));
            if (2000.0..=12_000.0).contains(&fr) && f <= 5100.0 && m > -40.0 {
                let d = c48.magnitude_db(FS, fr) - m;
                if d.abs() > w48.0 {
                    w48 = (d.abs(), format!("{token} {f} Hz @ {fr:.0} Hz: {d:+.2} dB"));
                }
            }
        }
    }
    out.check(
        "keyfilter",
        "9 types",
        &format!("{} curves @96 kHz vs keyfilter.json", curves.len()),
        Oracle::X32Edit,
        w,
        "dB",
        0.01,
    );
    out.measure(
        "keyfilter",
        "9 types",
        "48 kHz bilinear vs display, 2-12 kHz above -40 dB, f <= 5 kHz (console discretisation unknown)",
        w48.0,
        "dB",
        w48.1,
    );
}

/// Per band type: worst 96 kHz deviation, worst 48 kHz deviation, curves.
type TypeWorst = ((f64, String), (f64, String), usize);

fn new_eq(kind: EqKind, fs: f64, d: Discretisation) -> Eq {
    let mut eq = Eq::new(kind);
    eq.prepare(fs);
    eq.set_discretisation(d);
    for b in 0..kind.bands() {
        eq.set_param(eqp::band(b, eqp::GAIN), 0.0);
    }
    eq.set_param(eqp::ON, 1.0);
    eq.reset();
    eq
}

fn set_band(eq: &mut Eq, band: usize, ty: BandType, f: f32, g: f32, q: f32) {
    eq.set_param(eqp::band(band, eqp::TYPE), ty as usize as f32);
    eq.set_param(eqp::band(band, eqp::FREQ), f);
    eq.set_param(eqp::band(band, eqp::GAIN), g);
    eq.set_param(eqp::band(band, eqp::Q), q);
}

fn eq(out: &mut Out, mode: Mode) {
    let freqs = f64s(&load("eq-bands.json")["freq_hz"]);
    // single bands (identical code for every strip type) and crossovers
    for (file, kind) in [
        ("eq-bands.json", EqKind::Bus),
        ("eq-xover.json", EqKind::MainMatrix),
    ] {
        let j = load(file);
        let curves = j["curves"].as_array().unwrap();
        let mut by_type: std::collections::BTreeMap<String, TypeWorst> = Default::default();
        for c in curves.iter().step_by(mode.thin) {
            let ty_key = c["type"].as_str().unwrap();
            let ty = BandType::from_key(ty_key).unwrap();
            let band = c.get("band").and_then(|b| b.as_u64()).unwrap_or(3) as usize - 1;
            let p = &c["params"];
            let (f, g, q) = (
                p["f"].as_f64().unwrap() as f32,
                p["g"].as_f64().unwrap() as f32,
                p["q"].as_f64().unwrap() as f32,
            );
            let mag = f64s(&c["mag_db"]);
            let mut e96 = new_eq(kind, 96_000.0, Discretisation::Bilinear);
            set_band(&mut e96, band, ty, f, g, q);
            let mut e48 = new_eq(kind, FS, DEFAULT_DISCRETISATION);
            set_band(&mut e48, band, ty, f, g, q);
            let e = by_type.entry(ty_key.to_string()).or_default();
            e.2 += 1;
            let case = c["case"].as_str().unwrap();
            for (i, (&fr, &m)) in freqs.iter().zip(&mag).enumerate() {
                if m <= -120.0 {
                    continue;
                }
                track(&mut e.0, (e96.magnitude_db(fr) - m).abs(), || {
                    format!("{case} @ {fr:.0} Hz")
                });
                // 48 kHz: flat regions (|slope| <= 1 dB/oct) below 6 kHz, bands <= 5 kHz
                let lo = mag[i.saturating_sub(1)];
                let hi = mag[(i + 1).min(mag.len() - 1)];
                let slope = (m - lo).abs().max((hi - m).abs()) * 12.0;
                if fr <= 6000.0 && f <= 5100.0 && slope <= 1.0 && m > -40.0 {
                    track(&mut e.1, (e48.magnitude_db(fr) - m).abs(), || {
                        format!("{case} @ {fr:.0} Hz")
                    });
                }
            }
        }
        for (ty, (w96, w48, n)) in by_type {
            out.check(
                "eq",
                &ty,
                &format!("{n} curves @96 kHz vs {file}"),
                Oracle::X32Edit,
                w96,
                "dB",
                0.01,
            );
            out.check(
                "eq",
                &ty,
                &format!("{n} curves @48 kHz, flat regions <= 6 kHz vs {file}"),
                Oracle::X32Edit,
                w48,
                "dB",
                0.1,
            );
        }
    }
    // whole EQs as X32-Edit cascades them
    let j = load("eq-combined.json");
    let curves = j["curves"].as_array().unwrap();
    let mut w = (0.0, String::new());
    for c in curves {
        let kind = match c["strip_index"].as_u64().unwrap() {
            0..=47 => EqKind::Input,
            48..=63 => EqKind::Bus,
            _ => EqKind::MainMatrix,
        };
        let mut e = new_eq(kind, 96_000.0, Discretisation::Bilinear);
        for b in c["bands"].as_array().unwrap() {
            let ty = BandType::from_key(b["type"].as_str().unwrap()).unwrap();
            let band = b["band"].as_u64().unwrap() as usize - 1;
            let p = f64s(&b["params"]);
            set_band(&mut e, band, ty, p[0] as f32, p[1] as f32, p[2] as f32);
        }
        for (&fr, m) in freqs.iter().zip(f64s(&c["mag_db"])) {
            if m > -120.0 {
                track(&mut w, (e.magnitude_db(fr) - m).abs(), || {
                    format!("{} @ {fr:.0} Hz", c["case"].as_str().unwrap())
                });
            }
        }
    }
    out.check(
        "eq",
        "combined",
        &format!(
            "{} whole-EQ curves (ch/auxin/bus/mtx) @96 kHz vs eq-combined.json",
            curves.len()
        ),
        Oracle::X32Edit,
        w,
        "dB",
        0.01,
    );
    // Near Nyquist: the console's discretisation is not in X32-Edit (reference-curves.md section 4).
    for (ty, what) in [
        (BandType::Peq, "PEQ +12 dB Q2 at 10 kHz, read at 15 kHz"),
        (BandType::HShv, "HShv +12 dB at 10 kHz, read at 15 kHz"),
    ] {
        let mut d96 = new_eq(EqKind::Input, 96_000.0, Discretisation::Bilinear);
        set_band(&mut d96, 2, ty, 10_000.0, 12.0, 2.0);
        let mut alt = Vec::new();
        for d in [Discretisation::Bilinear, Discretisation::Matched] {
            let mut e = new_eq(EqKind::Input, FS, d);
            set_band(&mut e, 2, ty, 10_000.0, 12.0, 2.0);
            alt.push((d, e.magnitude_db(15_000.0)));
        }
        let sim = alt
            .iter()
            .find(|(d, _)| *d == DEFAULT_DISCRETISATION)
            .unwrap()
            .1;
        out.measure(
            "eq",
            ty.key(),
            what,
            sim,
            "dB",
            format!(
                "sim ({DEFAULT_DISCRETISATION:?}) {sim:.2}; Matched {:.2}; X32-Edit display {:.2}",
                alt[1].1,
                d96.magnitude_db(15_000.0)
            ),
        );
    }
    // eq/1 crossover type on main/matrix: does it disable eq/2 on the console?
    let mut m = new_eq(EqKind::MainMatrix, FS, DEFAULT_DISCRETISATION);
    set_band(
        &mut m,
        0,
        BandType::from_key("BU12").unwrap(),
        100.0,
        0.0,
        1.0,
    );
    set_band(&mut m, 1, BandType::Peq, 1000.0, 12.0, 2.0);
    out.measure(
        "eq",
        "xover",
        "main/mtx eq/1 = BU12: gain of eq/2 (PEQ +12 at 1 kHz) at 1 kHz",
        m.magnitude_db(1000.0),
        "dB",
        "X32-Edit hides eq/2 under 1-section crossover types; console behaviour [H]",
    );
}

/// Gain trace (dB, per `hop` samples) of a mono process closure fed `x`.
fn gain_trace(x: &[f32], mut process: impl FnMut(&mut [f32]) -> f64, hop: usize) -> Vec<f64> {
    let mut buf = x.to_vec();
    buf.chunks_mut(hop).map(&mut process).collect()
}

/// Level-step stimulus: 1 kHz at `lo` dBFS (0.5 s), `hi` (1 s), `lo` (1.5 s). Returns the signal
/// and the step indices (samples).
fn steps(lo: f64, hi: f64) -> (Vec<f32>, usize, usize) {
    let n = (3.0 * FS) as usize;
    let (a, b) = ((0.5 * FS) as usize, (1.5 * FS) as usize);
    let x = (0..n)
        .map(|i| {
            let l = if (a..b).contains(&i) { hi } else { lo };
            (10f64.powf(l / 20.0) * (2.0 * PI * 1000.0 * i as f64 / FS).sin()) as f32
        })
        .collect();
    (x, a, b)
}

fn dynamics(out: &mut Out, mode: Mode) {
    let j = load("dyn-static.json");
    let input = f64s(&j["input_db"]);
    let curves = j["curves"].as_array().unwrap();
    let parse = |c: &Value| {
        let p = &c["params"];
        (
            if c["mode"].as_str().unwrap() == "COMP" {
                DynMode::Comp
            } else {
                DynMode::Exp
            },
            p["thr"].as_f64().unwrap() as f32,
            p["ratio"].as_str().unwrap().parse::<f32>().unwrap(),
            p["knee"].as_f64().unwrap() as f32,
            f64s(&c["out_db"]),
        )
    };
    // the static law, every curve and point
    let mut w = (0.0, String::new());
    for c in curves {
        let (m, thr, ratio, knee, o) = parse(c);
        for (x, &y) in input.iter().zip(&o) {
            if y > -200.0 {
                let e = (static_out_db(m, thr, ratio, knee, *x as f32) as f64 - y).abs();
                track(&mut w, e, || {
                    format!("{} x {x}", c["case"].as_str().unwrap())
                });
            }
        }
    }
    out.check(
        "dyn",
        "COMP/EXP",
        &format!("static law, {} curves vs dyn-static.json", curves.len()),
        Oracle::X32Edit,
        w,
        "dB",
        0.01,
    );
    // end to end through the block (DC key, PEAK, instant attack)
    let mut w = (0.0, String::new());
    let mut n = 0;
    for c in curves.iter().step_by(mode.thin * 3) {
        let (m, thr, ratio, knee, o) = parse(c);
        let mut d = Dynamics::new(DynParams {
            on: true,
            mode: m,
            det: Detector::Peak,
            env: Envelope::Log,
            thr_db: thr,
            ratio,
            knee,
            attack_ms: 0.0,
            hold_ms: 0.02,
            release_ms: 5.0,
            ..DynParams::default()
        });
        n += 1;
        for (x, &y) in input.iter().zip(&o).step_by(13) {
            d.reset();
            let lin = db_to_lin(*x as f32);
            let mut buf = [lin; 480];
            for _ in 0..10 {
                buf.fill(lin);
                d.process_mono(&mut buf, None);
            }
            let want = (y - x).max(-EXP_MAX_RANGE_DB as f64);
            let e = (-d.gain_reduction_db() as f64 - want).abs();
            track(&mut w, e, || {
                format!("{} x {x}", c["case"].as_str().unwrap())
            });
        }
    }
    out.check(
        "dyn",
        "COMP/EXP",
        &format!("block settled gain, {n} curves vs dyn-static.json"),
        Oracle::X32Edit,
        w,
        "dB",
        0.01,
    );
    // time constants (firmware only: none in X32-Edit)
    let (x, a, b) = steps(-40.0, -6.0);
    for (det, env, auto, label) in [
        (Detector::Peak, Envelope::Log, false, "PEAK LOG"),
        (Detector::Rms, Envelope::Log, false, "RMS LOG"),
        (Detector::Peak, Envelope::Lin, false, "PEAK LIN"),
        (Detector::Peak, Envelope::Log, true, "PEAK LOG AUTO"),
    ] {
        let mut d = Dynamics::new(DynParams {
            on: true,
            mode: DynMode::Comp,
            det,
            env,
            thr_db: -30.0,
            ratio: 4.0,
            knee: 0.0,
            attack_ms: 10.0,
            hold_ms: 10.0,
            release_ms: 151.0,
            auto,
            ..DynParams::default()
        });
        d.reset();
        let hop = 8;
        let g = gain_trace(
            &x,
            |c| {
                d.process_mono(c, None);
                db(d.current_gain() as f64)
            },
            hop,
        );
        let gr = -g[b / hop - 1];
        let att = ten_ninety_ms(&g[..b / hop], a / hop, hop).unwrap_or(f64::NAN);
        let rel = ten_ninety_ms(&g, b / hop, hop).unwrap_or(f64::NAN);
        out.measure(
            "dyn",
            &format!("COMP {label}"),
            "attack 10 ms: 10-90 % GR time, -40 -> -6 dBFS 1 kHz, thr -30, 4:1",
            att,
            "ms",
            format!("settled GR {gr:.2} dB (static law 18.0)"),
        );
        out.measure(
            "dyn",
            &format!("COMP {label}"),
            "release 151 ms (hold 10): 10-90 % GR recovery, -6 -> -40 dBFS",
            rel,
            "ms",
            "",
        );
    }
}

fn gate(out: &mut Out, mode: Mode) {
    let j = load("gate-static.json");
    let input = f64s(&j["input_db"]);
    let curves = j["curves"].as_array().unwrap();
    let modes = ["EXP2", "EXP3", "EXP4", "GATE", "DUCK"];
    let ctx = |n| ProcessCtx {
        cycle: 1,
        block_size: n,
        sample_rate: FS as f32,
    };
    let mut w = (0.0, String::new());
    let mut n = 0;
    for c in curves.iter().step_by(mode.thin.div_ceil(3)) {
        let mi = modes
            .iter()
            .position(|m| *m == c["mode"].as_str().unwrap())
            .unwrap();
        let thr = c["params"]["thr"].as_f64().unwrap() as f32;
        let range = c["params"]["range"].as_f64().unwrap() as f32;
        let o = f64s(&c["out_db"]);
        let mut g = GateBlock::new(FS, 64, None);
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
        n += 1;
        for (&x, &want) in input.iter().zip(&o).step_by(5) {
            g.reset();
            let lin = db_to_lin(x as f32);
            let mut buf = [lin; 64];
            g.process(&ctx(64), &mut StripAudio::mono(&mut buf));
            let y = 20.0 * (buf[63] as f64).log10();
            track(&mut w, (y - want).abs(), || {
                format!("{} x {x}", c["case"].as_str().unwrap())
            });
        }
    }
    out.check(
        "gate",
        "EXP2/3/4 GATE DUCK",
        &format!("block static gain, {n} curves vs gate-static.json"),
        Oracle::X32Edit,
        w,
        "dB",
        0.01,
    );
    let law = GateParams {
        mode: GateMode::Gate,
        thr_db: -30.0,
        range_db: 60.0,
        ..Default::default()
    };
    assert_eq!(law.static_gain_db(-20.0), 0.0);
    // time constants: GATE thr -30, range 60, attack 10, hold 50, release 200
    let (x, a, b) = steps(-50.0, -10.0);
    let mut g = GateBlock::new(FS, 64, None);
    for (p, v) in [
        (gp::ON, 1.0),
        (gp::MODE, 3.0),
        (gp::THR, -30.0),
        (gp::RANGE, 60.0),
        (gp::ATTACK, 10.0),
        (gp::HOLD, 50.0),
        (gp::RELEASE, 200.0),
    ] {
        g.set_param(p, v);
    }
    g.reset();
    let hop = 16;
    let tr = gain_trace(
        &x,
        |c| {
            let n = c.len();
            g.process(&ctx(n), &mut StripAudio::mono(c));
            g.gain_db() as f64
        },
        hop,
    );
    let att = ten_ninety_ms(&tr[..b / hop], a / hop, hop).unwrap_or(f64::NAN);
    // hold: time from the step down until the gain has fallen 1 dB
    let hold = tr[b / hop..]
        .iter()
        .position(|&v| v < -1.0)
        .map_or(f64::NAN, |i| (i * hop) as f64 * 1000.0 / FS);
    let rel = tr[b / hop..]
        .iter()
        .position(|&v| v < -54.0)
        .map_or(f64::NAN, |i| (i * hop) as f64 * 1000.0 / FS)
        - hold;
    out.measure(
        "gate",
        "GATE",
        "attack 10 ms: 10-90 % opening time (dB), -50 -> -10 dBFS, thr -30, range 60",
        att,
        "ms",
        "",
    );
    out.measure(
        "gate",
        "GATE",
        "hold 50 ms: time to the first 1 dB of closing after the step down",
        hold,
        "ms",
        "includes the 40 Hz detector release",
    );
    out.measure(
        "gate",
        "GATE",
        "release 200 ms: time from -1 dB to -54 dB (90 % of range)",
        rel,
        "ms",
        "",
    );
}

// ---- FX ---------------------------------------------------------------------------------------------

/// Per-type summary (the FX table).
struct FxSummary {
    token: &'static str,
    name: &'static str,
    owner: &'static str,
    cat: Cat,
    stub: bool,
    latency: usize,
    measured: Vec<String>,
}

fn fx_all(out: &mut Out, mode: Mode, summaries: &mut Vec<FxSummary>) {
    for spec in TypeSpec::all() {
        let t = spec.number;
        let tok = spec.token;
        let cat = category(tok);
        let mut m = build_fx(t);
        let stub = m.is_stub();
        let mut s = FxSummary {
            token: tok,
            name: spec.name,
            owner: x32_blocks::fx::registry::owner_task(tok),
            cat,
            stub,
            latency: m.latency(),
            measured: Vec::new(),
        };
        if stub {
            out.push(Row {
                block: "fx",
                id: tok.into(),
                what: "not emulated yet (pass-through stub)".into(),
                oracle: Oracle::None,
                value: f64::NAN,
                unit: "",
                tol: None,
                at: format!("family task {}", s.owner),
                stub: true,
            });
            summaries.push(s);
            continue;
        }
        settle(m.as_mut(), tok);

        // level and THD of a 1 kHz sine at -12 dBFS (1 s, measured over the last 0.5 s)
        let x = sine(1000.0, -12.0, FS as usize);
        let (l, r) = run(m.as_mut(), &x, &x);
        let tail = &l[l.len() / 2..];
        let tail_r = &r[r.len() / 2..];
        let gain =
            db(tone_amp(tail, 1000.0).max(tone_amp(tail_r, 1000.0)) / db_to_lin(-12.0) as f64);
        let thd = thd_pct(tail, 1000.0);
        s.measured.push(format!("1 kHz -12 dBFS: {gain:+.2} dB"));
        out.measure(
            "fx",
            tok,
            "1 kHz -12 dBFS gain at the defaults (louder channel)",
            gain,
            "dB",
            "",
        );
        if !matches!(
            cat,
            Cat::Reverb | Cat::ShapedReverb | Cat::Delay | Cat::Combo
        ) {
            s.measured.push(format!("THD {thd:.3} %"));
            out.measure(
                "fx",
                tok,
                "THD H2-H10 of 1 kHz at -12 dBFS, defaults",
                thd,
                "%",
                "",
            );
        }

        // latency: the reported latency is what the rack compensates
        if matches!(cat, Cat::Tone | Cat::Dyn) {
            // The reported latency (the delay the rack compensates) must not lie after the
            // cross-correlation peak (where the energy arrives) nor more than ONSET_SLACK samples
            // before the first output energy of a small impulse (-60 dB re its peak): minimum-phase
            // band limits start slowly; linear-phase oversamplers ring before the delay.
            m.reset();
            let x = noise(16_384, 0.03, 7 + t as u64);
            let (l, r) = run(m.as_mut(), &x, &x);
            let y: Vec<f32> = l.iter().zip(&r).map(|(a, b)| a + b).collect();
            let lag = xcorr_lag(&x[..12_000], &y[..12_000 + 512], 512);
            m.reset();
            let mut imp = vec![0.0f32; 4096];
            imp[0] = 0.01;
            let (l, r) = run(m.as_mut(), &imp, &imp);
            let pk = l.iter().chain(&r).fold(0.0f32, |a, v| a.max(v.abs()));
            let onset = l
                .iter()
                .zip(&r)
                .position(|(a, b)| a.abs().max(b.abs()) > pk * 1e-3)
                .unwrap_or(0);
            let lat = m.latency();
            let (lo, hi) = (onset.saturating_sub(ONSET_SLACK).min(lag), lag);
            let outside = if lat < lo {
                lat as f64 - lo as f64
            } else if lat > hi {
                lat as f64 - hi as f64
            } else {
                0.0
            };
            out.check(
                "fx",
                tok,
                "reported latency within [impulse onset - 4, noise cross-correlation peak]",
                Oracle::Contract,
                (
                    outside,
                    format!("reported {lat}, onset {onset}, xcorr peak {lag}"),
                ),
                "samples",
                0.0,
            );
        }
        s.measured.push(format!("latency {} smp", m.latency()));

        // small-signal frequency response range at the defaults (time-invariant types)
        if cat == Cat::Tone {
            // stepped sines at -20 dBFS, 1/3 octave (nonlinear types: their -20 dBFS response)
            let fr: Vec<f64> = (0..=30)
                .map(|k| 1000.0 * 2f64.powf((k as f64 - 15.0) / 3.0))
                .filter(|&f| (30.0..=16_000.0).contains(&f))
                .map(|f| {
                    m.reset();
                    let x = sine(f, -20.0, (0.3 * FS) as usize);
                    let (l, r) = run(m.as_mut(), &x, &x);
                    let k = l.len() / 3;
                    db(tone_amp_hann(&l[k..], f).max(tone_amp_hann(&r[k..], f))
                        / db_to_lin(-20.0) as f64)
                })
                .collect();
            let (lo, hi) = fr
                .iter()
                .fold((f64::MAX, f64::MIN), |(a, b), &v| (a.min(v), b.max(v)));
            s.measured.push(format!("FR {lo:+.1}..{hi:+.1} dB"));
            out.measure(
                "fx",
                tok,
                "response range 31.5 Hz - 16 kHz (1/3 oct sines at -20 dBFS), defaults",
                hi - lo,
                "dB",
                format!("{lo:+.2} .. {hi:+.2} dB"),
            );
        }

        match cat {
            Cat::Reverb => {
                m.reset();
                let n = (mode.ir_s * FS) as usize;
                let mut imp = vec![0.0f32; n];
                imp[0] = 0.5;
                let (l, r) = run(m.as_mut(), &imp, &imp);
                let h: Vec<f32> = l.iter().zip(&r).map(|(a, b)| (a + b) / 2.0).collect();
                let decay = spec.pos("Decay").map(|p| m.param(p).unwrap() as f64);
                let rt = rt60_mid(&h);
                let onset = h
                    .iter()
                    .position(|v| v.abs() > 1e-4)
                    .map_or(f64::NAN, |i| i as f64 * 1000.0 / FS);
                s.measured.push(format!(
                    "RT60(mid) {} s, onset {onset:.1} ms",
                    rt.map_or("n/a".into(), |v| format!("{v:.2}"))
                ));
                if let (Some(d), Some(rt)) = (decay, rt) {
                    out.check(
                        "fx",
                        tok,
                        "RT60 500 Hz-2 kHz (Schroeder T20) vs Decay, relative error",
                        Oracle::ParamSpec,
                        (rt / d - 1.0, format!("measured {rt:.2} s, Decay {d:.2} s")),
                        "rel",
                        0.2,
                    );
                }
                let pre = spec
                    .pos("PreDelay")
                    .or(spec.pos("RevDelay"))
                    .map_or(f64::NAN, |p| m.param(p).unwrap() as f64);
                out.measure(
                    "fx",
                    tok,
                    "first output above -74 dBFS after a 0.5 impulse (pre-delay / early reflections)",
                    onset,
                    "ms",
                    format!("PreDelay {pre} ms"),
                );
            }
            Cat::ShapedReverb => {
                m.reset();
                let n = (2.0 * FS) as usize;
                let mut imp = vec![0.0f32; n];
                imp[0] = 0.5;
                let (l, r) = run(m.as_mut(), &imp, &imp);
                let h: Vec<f32> = l.iter().zip(&r).map(|(a, b)| (a + b) / 2.0).collect();
                // 5 ms RMS envelope: peak time and the span above -20 dB re peak
                let win = (0.005 * FS) as usize;
                let env: Vec<f64> = h.chunks(win).map(rms_db).collect();
                let (pk, pv) =
                    env.iter()
                        .enumerate()
                        .fold((0, f64::MIN), |a, (i, &v)| if v > a.1 { (i, v) } else { a });
                let first = env.iter().position(|&v| v > pv - 20.0).unwrap_or(0);
                let last = env.iter().rposition(|&v| v > pv - 20.0).unwrap_or(0);
                let decay = spec
                    .pos("Decay")
                    .map_or(f64::NAN, |p| m.param(p).unwrap() as f64);
                let span = (last + 1 - first) as f64 * 5.0;
                s.measured.push(format!(
                    "envelope peak {:.0} ms, span {span:.0} ms",
                    pk as f64 * 5.0
                ));
                let pre = spec
                    .pos("PreDelay")
                    .map_or(0.0, |p| m.param(p).unwrap() as f64);
                let peak_ms = pk as f64 * 5.0;
                if tok == "GATE" {
                    // the gated tail is cut at Decay
                    out.check(
                        "fx",
                        tok,
                        "impulse envelope span above -20 dB re peak (5 ms RMS) vs Decay, relative",
                        Oracle::ParamSpec,
                        (
                            span / decay - 1.0,
                            format!("span {span:.0} ms, Decay {decay:.0} ms"),
                        ),
                        "rel",
                        0.1,
                    );
                } else {
                    // the reverse swell peaks at PreDelay + Decay
                    out.check(
                        "fx",
                        tok,
                        "impulse envelope peak time vs PreDelay + Decay, relative",
                        Oracle::ParamSpec,
                        (
                            peak_ms / (pre + decay) - 1.0,
                            format!("peak {peak_ms:.0} ms, PreDelay {pre} + Decay {decay:.0} ms"),
                        ),
                        "rel",
                        0.1,
                    );
                }
            }
            Cat::Delay => {
                // first tap per channel vs the TIME (x FACTOR + offset) law
                let (tl, tr) = match tok {
                    "DLY" => {
                        let p = |n: &str| m.param(spec.pos(n).unwrap()).unwrap() as f64;
                        let f = |v: f64| x32_blocks::models::delay::factor(v as f32);
                        let (t, off) = (p("Time"), p("Offset"));
                        (
                            t * f(p("FactorL")) + (-off).max(0.0),
                            t * f(p("FactorR")) + off.max(0.0),
                        )
                    }
                    _ => {
                        let t = m.param(spec.pos("Time").unwrap()).unwrap() as f64;
                        (t, t)
                    }
                };
                m.reset();
                let n = (1.0 * FS) as usize;
                let mut imp = vec![0.0f32; n];
                imp[0] = 0.5;
                let (l, r) = run(m.as_mut(), &imp, &imp);
                let first = |h: &[f32]| {
                    let pk = h.iter().fold(0.0f32, |a, v| a.max(v.abs()));
                    h.iter().position(|v| v.abs() > pk * 0.5).unwrap_or(0) as f64
                };
                let (ml, mr) = (first(&l), first(&r));
                let want = |ms: f64| ms * FS / 1000.0;
                let (dl, dr) = (ml - want(tl), mr - want(tr));
                let worst = if dl.abs() >= dr.abs() { dl } else { dr };
                s.measured.push(format!(
                    "first taps L {:.1} / R {:.1} ms",
                    ml * 1000.0 / FS,
                    mr * 1000.0 / FS
                ));
                out.check(
                    "fx",
                    tok,
                    "first echo vs Time x Factor (+ Offset) per channel",
                    Oracle::ParamSpec,
                    (
                        worst,
                        format!("want L {tl:.1} / R {tr:.1} ms, got {ml} / {mr} samples"),
                    ),
                    "samples",
                    2.0,
                );
            }
            Cat::Combo => {
                // impulse response: decay of the combined effect (reverb part, if any) and the
                // first echo; X041g's laws are inferred, so measured only
                m.reset();
                let n = (mode.ir_s * FS) as usize;
                let mut imp = vec![0.0f32; n];
                imp[0] = 0.5;
                let (l, r) = run(m.as_mut(), &imp, &imp);
                let h: Vec<f32> = l.iter().zip(&r).map(|(a, b)| (a + b) / 2.0).collect();
                let rt = rt60_mid(&h);
                let decay = spec.pos("Decay").map(|p| m.param(p).unwrap() as f64);
                let pk = h.iter().fold(0.0f32, |a, v| a.max(v.abs()));
                let first = h
                    .iter()
                    .position(|v| v.abs() > pk * 0.5)
                    .map_or(f64::NAN, |i| i as f64 * 1000.0 / FS);
                s.measured.push(format!(
                    "RT60(mid) {}, first peak {first:.1} ms",
                    rt.map_or("n/a".into(), |v| format!("{v:.2} s"))
                ));
                out.measure(
                    "fx",
                    tok,
                    "RT60 500 Hz-2 kHz of the impulse response (Schroeder T20), defaults",
                    rt.unwrap_or(f64::NAN),
                    "s",
                    format!(
                        "Decay {}; first peak (-6 dB re max) {first:.1} ms",
                        decay.map_or("-".into(), |d| format!("{d:.2}"))
                    ),
                );
            }
            Cat::Pitch if tok != "SUB" => {
                // +12 semitones (voice 1) on 440 Hz: output fundamental, cents error
                let semi = spec.pos("Semi").or(spec.pos("Semi1")).unwrap();
                m.set_param(semi, 12.0);
                if let Some(c) = spec.pos("Cent").or(spec.pos("Cent1")) {
                    m.set_param(c, 0.0);
                }
                if tok == "PIT2" {
                    set(m.as_mut(), spec, "Gain2", 0.0);
                }
                settle(m.as_mut(), tok);
                let x = sine(440.0, -12.0, (2.0 * FS) as usize);
                let (l, r) = run(m.as_mut(), &x, &x);
                let y: Vec<f32> = l.iter().zip(&r).map(|(a, b)| a + b).collect();
                let seg = &y[y.len() / 2..];
                // peak search around 880 Hz, 0.1 Hz steps
                let f = (0..200)
                    .map(|k| 870.0 + k as f64 * 0.1)
                    .max_by(|&a, &b| tone_amp(seg, a).total_cmp(&tone_amp(seg, b)))
                    .unwrap();
                let cents = 1200.0 * (f / 880.0).log2();
                s.measured.push(format!("+12 st -> {f:.1} Hz"));
                out.check(
                    "fx",
                    tok,
                    "Semi +12 on 440 Hz: output fundamental vs 880 Hz",
                    Oracle::ParamSpec,
                    (cents, format!("{f:.2} Hz")),
                    "cents",
                    2.0,
                );
            }
            Cat::Tone if tok.starts_with("GEQ") || tok.starts_with("TEQ") => {
                m.set_param(spec.pos("1k").unwrap(), 12.0);
                settle(m.as_mut(), tok);
                let n = 1 << 15;
                let mut imp = vec![0.0f32; n];
                imp[0] = 1.0;
                let (l, _) = run(m.as_mut(), &imp, &imp);
                let at1k = dtft_db(&l, 1000.0);
                out.check(
                    "fx",
                    tok,
                    "1k slider +12 dB: response at 1 kHz minus 12",
                    Oracle::ParamSpec,
                    (at1k - 12.0, format!("{at1k:.3} dB")),
                    "dB",
                    0.25,
                );
                // half-gain (dB midpoint) edges -> Q
                let edge = |dir: f64| {
                    let mut f = 1000.0;
                    while dtft_db(&l, f) > at1k / 2.0 && f > 200.0 && f < 5000.0 {
                        f *= 2f64.powf(dir / 600.0);
                    }
                    f
                };
                let q = 1000.0 / (edge(1.0) - edge(-1.0));
                s.measured.push(format!("1k +12 dB: Q {q:.2}"));
                if tok.starts_with("GEQ") {
                    out.check(
                        "fx",
                        tok,
                        "1k band +12 dB: Q from the dB-midpoint edges vs WING GEQ 4.32",
                        Oracle::Wing,
                        (q / 4.32 - 1.0, format!("Q {q:.3}")),
                        "rel",
                        0.03,
                    );
                } else {
                    let at = [800.0, 1250.0].map(|f| dtft_db(&l, f));
                    let worst = if at[0].abs() > at[1].abs() {
                        at[0]
                    } else {
                        at[1]
                    };
                    out.check(
                        "fx",
                        tok,
                        "TruEQ 1k +12 dB: neighbour band centres (800 Hz, 1.25 kHz) at 0 dB",
                        Oracle::ParamSpec,
                        (
                            worst,
                            format!("800 Hz {:+.2}, 1.25 kHz {:+.2}", at[0], at[1]),
                        ),
                        "dB",
                        1.0,
                    );
                }
            }
            Cat::Dyn => {
                // static gain at -40 / -20 / -6 / 0 dBFS (1 kHz) and step timing -40 -> -6 dBFS
                let mut st = Vec::new();
                for lvl in [-40.0, -20.0, -6.0, 0.0] {
                    m.reset();
                    let x = sine(1000.0, lvl, FS as usize);
                    let (l, r) = run(m.as_mut(), &x, &x);
                    let g = db(tone_amp(&l[l.len() / 2..], 1000.0)
                        .max(tone_amp(&r[r.len() / 2..], 1000.0))
                        / db_to_lin(lvl as f32) as f64);
                    st.push(format!("{lvl:.0}: {g:+.1}"));
                }
                s.measured.push(format!("gain {}", st.join(", ")));
                out.measure(
                    "fx",
                    tok,
                    "static gain (dB) at input -40 / -20 / -6 / 0 dBFS, 1 kHz, defaults",
                    f64::NAN,
                    "dB",
                    st.join(", "),
                );
                m.reset();
                let (x, a, b) = steps(-40.0, -6.0);
                let (l, r) = run(m.as_mut(), &x, &x);
                let hop = 12;
                let env = |y: &[f32]| -> Vec<f64> {
                    x.chunks(hop)
                        .zip(y.chunks(hop))
                        .map(|(i, o)| rms_db(o) - rms_db(i))
                        .collect()
                };
                let g: Vec<f64> = env(&l).iter().zip(env(&r)).map(|(a, b)| a.max(b)).collect();
                let att = ten_ninety_ms(&g[..b / hop], a / hop, hop);
                let rel = ten_ninety_ms(&g, b / hop, hop);
                let f = |v: Option<f64>| v.map_or("no GR".into(), |v| format!("{v:.1} ms"));
                s.measured.push(format!("att {} rel {}", f(att), f(rel)));
                out.measure(
                    "fx",
                    tok,
                    "10-90 % gain change after -40 -> -6 dBFS (attack) and back (release), defaults",
                    att.unwrap_or(f64::NAN),
                    "ms",
                    format!("release {}", f(rel)),
                );
                if tok == "LIM" {
                    // brickwall: +12 dB input gain on a 0 dBFS-peak sine stays under OutGain
                    set(m.as_mut(), spec, "InGain", 12.0);
                    set(m.as_mut(), spec, "AutoGain", 1.0);
                    settle(m.as_mut(), tok);
                    let x = sine(997.0, 0.0, FS as usize);
                    let (l, r) = run(m.as_mut(), &x, &x);
                    let pk = l[l.len() / 4..]
                        .iter()
                        .chain(&r[r.len() / 4..])
                        .fold(0.0f32, |a, v| a.max(v.abs()));
                    let ceil = m.param(spec.pos("OutGain").unwrap()).unwrap() as f64;
                    out.check(
                        "fx",
                        tok,
                        "sample peak, InGain +12 dB with AutoGain, minus the OutGain ceiling",
                        Oracle::ParamSpec,
                        (
                            (db(pk as f64) - ceil).max(0.0),
                            format!("peak {:.2} dBFS", db(pk as f64)),
                        ),
                        "dB",
                        0.05,
                    );
                }
            }
            _ => {}
        }
        summaries.push(s);
    }
}

// ---- report -----------------------------------------------------------------------------------------

fn fmt_val(r: &Row) -> String {
    if r.value.is_nan() {
        return "-".into();
    }
    match r.unit {
        "samples" => format!("{:+.0} {}", r.value, r.unit),
        "rel" => format!("{:+.1} %", r.value * 100.0),
        _ if r.value.abs() < 0.01 && r.value != 0.0 => format!("{:.1e} {}", r.value, r.unit),
        _ => format!("{:.3} {}", r.value, r.unit),
    }
}

fn fmt_tol(r: &Row) -> String {
    match (r.tol, r.unit) {
        (None, _) => "-".into(),
        (Some(t), "rel") => format!("{:.0} %", t * 100.0),
        (Some(t), u) => format!("{t} {u}"),
    }
}

fn counts(rows: &[Row]) -> [usize; 4] {
    let mut n = [0; 4];
    for r in rows {
        n[match r.status() {
            Status::Pass => 0,
            Status::Fail => 1,
            Status::Unverified => 2,
            Status::Stub => 3,
        }] += 1;
    }
    n
}

fn cat_label(c: Cat) -> &'static str {
    match c {
        Cat::Tone => "EQ / tone / saturation",
        Cat::Dyn => "dynamics",
        Cat::Reverb => "reverb",
        Cat::ShapedReverb => "gated / reverse reverb",
        Cat::Delay => "delay",
        Cat::Mod => "modulation (time-variant)",
        Cat::Pitch => "pitch / octaver",
        Cat::Combo => "combination",
    }
}

fn report(rows: &[Row], fx: &[FxSummary], mode_name: &str) -> String {
    let mut s = String::from("# Fidelity report\n\n");
    s.push_str(
        "Generated by `make fidelity-report` (`cargo test -p x32-blocks --release --test fidelity_all -- \
         --ignored fidelity_all_full`). Do not edit by hand. `make check` runs the same measurements on a \
         sampled subset (`fidelity_all_sampled`) and checks that this file lists every block and FX type.\n\n",
    );
    s.push_str(&format!("Run mode: {mode_name}.\n\n"));
    s.push_str(
        "Oracles: **X32-Edit curve** = X007's reference curves (exact prototypes at the 96 kHz display rate, \
         [reference-curves.md](research/reference-curves.md)); **param spec** = the parameter's documented \
         meaning (Decay = mid-band RT60, delay Time, pitch Semi, slider gain); **model contract** = what the \
         simulator itself relies on (reported FX latency = measured delay); **WING lineage** = the WING's law \
         for the same block; **none** = only a console can tell. Status: PASS / FAIL against the oracle, \
         UNVERIFIED = measured value with no oracle (needs hardware: \
         [VERIFY-ON-HARDWARE.md](VERIFY-ON-HARDWARE.md), `tools/verify-hardware/`), STUB = FX type not \
         emulated yet (pass-through).\n\n",
    );
    let n = counts(rows);
    s.push_str(&format!(
        "**Totals: {} PASS, {} FAIL, {} UNVERIFIED (needs hardware), {} STUB** over {} rows.\n\n",
        n[0],
        n[1],
        n[2],
        n[3],
        rows.len()
    ));

    s.push_str("## Channel blocks\n\n| Block | Model | Measurement | Oracle | Value | Tolerance | Status | Worst case / notes |\n|---|---|---|---|---|---|---|---|\n");
    for r in rows.iter().filter(|r| r.block != "fx") {
        s.push_str(&format!(
            "| {} | `{}` | {} | {} | {} | {} | {} | {} |\n",
            r.block,
            r.id,
            r.what,
            r.oracle.label(),
            fmt_val(r),
            fmt_tol(r),
            r.status().label(),
            r.at.replace('|', "/")
        ));
    }

    s.push_str("\n## FX types\n\nOne line per type: the measurements at the type's defaults and the checks' outcome.\n\n| # | Type | Name | Family | Category | Measured | Checks | Status |\n|---|---|---|---|---|---|---|---|\n");
    for (i, f) in fx.iter().enumerate() {
        let rs: Vec<&Row> = rows
            .iter()
            .filter(|r| r.block == "fx" && r.id == f.token)
            .collect();
        let checked: Vec<&&Row> = rs.iter().filter(|r| r.tol.is_some()).collect();
        let pass = checked
            .iter()
            .filter(|r| r.status() == Status::Pass)
            .count();
        let status = if f.stub {
            "STUB"
        } else if pass < checked.len() {
            "FAIL"
        } else if checked.is_empty() {
            "UNVERIFIED"
        } else {
            "PASS + UNVERIFIED voicing"
        };
        let _ = f.latency;
        s.push_str(&format!(
            "| {i} | `{}` | {} | {} | {} | {} | {}/{} | {} |\n",
            f.token,
            f.name,
            f.owner,
            cat_label(f.cat),
            if f.stub {
                "-".into()
            } else {
                f.measured.join("; ")
            },
            pass,
            checked.len(),
            status
        ));
    }

    s.push_str("\n## FX measurements\n\n| Type | Measurement | Oracle | Value | Tolerance | Status | Notes |\n|---|---|---|---|---|---|---|\n");
    for r in rows.iter().filter(|r| r.block == "fx" && !r.stub) {
        s.push_str(&format!(
            "| `{}` | {} | {} | {} | {} | {} | {} |\n",
            r.id,
            r.what,
            r.oracle.label(),
            fmt_val(r),
            fmt_tol(r),
            r.status().label(),
            r.at.replace('|', "/")
        ));
    }
    s.push_str(
        "\nNot measured here (engine-level assumptions: pan / LCR laws, automix, monitor and solo semantics, \
         meter word layouts, console I/O latency): see [VERIFY-ON-HARDWARE.md](VERIFY-ON-HARDWARE.md).\n",
    );
    s
}

// ---- driver -----------------------------------------------------------------------------------------

fn run_all(mode: Mode, mode_name: &str, full: bool) {
    let mut out = Out::default();
    lowcut(&mut out);
    keyfilter(&mut out);
    eq(&mut out, mode);
    dynamics(&mut out, mode);
    gate(&mut out, mode);
    let mut fx = Vec::new();
    fx_all(&mut out, mode, &mut fx);
    assert_eq!(fx.len(), 61);

    let text = report(&out.0, &fx, mode_name);
    let path = std::env::var_os("X32_FIDELITY_REPORT")
        .filter(|_| full)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("fidelity-report.md"));
    std::fs::write(&path, &text).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
    let n = counts(&out.0);
    eprintln!(
        "fidelity report written to {}: {} PASS, {} FAIL, {} UNVERIFIED, {} STUB",
        path.display(),
        n[0],
        n[1],
        n[2],
        n[3]
    );
    let failed: Vec<String> = out
        .0
        .iter()
        .filter(|r| r.status() == Status::Fail)
        .map(|r| {
            format!(
                "{}/{} [{}]: {} ({})",
                r.block,
                r.id,
                r.what,
                fmt_val(r),
                r.at
            )
        })
        .collect();
    assert!(
        failed.is_empty(),
        "fidelity failures:\n{}",
        failed.join("\n")
    );
}

#[test]
fn fidelity_all_sampled() {
    run_all(
        FAST,
        "sampled (oracle grids thinned, 4 s reverb impulse responses)",
        false,
    );
}

#[test]
#[ignore = "slow: run with make check-full"]
fn fidelity_all_full() {
    run_all(
        FULL,
        "full (every reference curve, 8 s reverb impulse responses)",
        true,
    );
}

/// The committed report must list every FX type and every channel block group (catches types that
/// were never regenerated into it).
#[test]
fn committed_report_lists_every_block_and_fx_type() {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/fidelity-report.md");
    let text = std::fs::read_to_string(&p)
        .unwrap_or_else(|_| panic!("{} missing: run `make fidelity-report`", p.display()));
    for s in TypeSpec::all() {
        assert!(
            text.contains(&format!("| `{}` | {} |", s.token, s.name)),
            "FX {} missing from docs/fidelity-report.md: run `make fidelity-report`",
            s.token
        );
    }
    for b in [
        "| lowcut |",
        "| keyfilter |",
        "| eq |",
        "| dyn |",
        "| gate |",
    ] {
        assert!(text.contains(b), "{b} missing: run `make fidelity-report`");
    }
}
