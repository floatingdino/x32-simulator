//! Family F9 (X041i) Pultec family through the registry: the generic FX harness for P1A, P1A2,
//! PQ5 and PQ5S; the split EQ1 + EQ5 designs against WING's PULSAR reference curves (WING-Edit
//! 3.3.4, `tests/data/wing_pulsar_curves.json`); the audio path realising the designed response;
//! dual halves equal to the stereo unit per channel and independent of each other; click-free
//! knob and selector moves. Design-level tests (published ranges, the boost + attenuation trick,
//! transformer THD): `src/models/pultec/tests.rs`.

use x32_blocks::fx::harness::{check_type, CountingAlloc, Noise, TypeCase};
use x32_blocks::fx::{FxModel, Registry, TypeSpec};
use x32_blocks::models::pultec::{self, Unit};

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

const FS: f64 = 48_000.0;

// ---- generic harness ---------------------------------------------------------------------------

#[test]
fn p1a_generic() {
    check_type(&TypeCase::new("P1A").neutral(&[(0, 0.0)]));
}

#[test]
fn p1a2_generic() {
    check_type(&TypeCase::new("P1A2").neutral(&[(0, 0.0), (11, 0.0)]));
}

#[test]
fn pq5_generic() {
    check_type(&TypeCase::new("PQ5").neutral(&[(0, 0.0)]));
}

#[test]
fn pq5s_generic() {
    check_type(&TypeCase::new("PQ5S").neutral(&[(0, 0.0), (9, 0.0)]));
}

// ---- helpers -----------------------------------------------------------------------------------

fn build(token: &str, set: &[(u16, f32)]) -> Box<dyn FxModel> {
    let mut m = Registry::build_stereo(TypeSpec::by_token(token).unwrap().number, FS, 64);
    for &(p, v) in set {
        m.set_param(p, v);
    }
    m.commit();
    m.reset();
    m
}

fn render(m: &mut dyn FxModel, l: &mut [f32], r: &mut [f32]) {
    for (a, b) in l.chunks_mut(64).zip(r.chunks_mut(64)) {
        m.process(a, b);
    }
}

fn sine(f: f64, amp: f64, n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| (amp * (2.0 * core::f64::consts::PI * f * i as f64 / FS).sin()) as f32)
        .collect()
}

/// Gain (dB) of the steady part of `y` relative to a sine of amplitude `amp` at `f` (single-bin
/// DFT over whole periods).
fn gain_db(y: &[f32], f: f64, amp: f64) -> f64 {
    let per = FS / f;
    let n = ((y.len() as f64 / per).floor() * per) as usize;
    let y = &y[y.len() - n..];
    let (mut re, mut im) = (0.0, 0.0);
    for (i, &v) in y.iter().enumerate() {
        let w = 2.0 * core::f64::consts::PI * f * i as f64 / FS;
        re += v as f64 * w.cos();
        im += v as f64 * w.sin();
    }
    20.0 * (2.0 * re.hypot(im) / n as f64 / amp).log10()
}

// ---- WING reference curves ----------------------------------------------------------------------

fn s(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        o => o.to_string(),
    }
}

/// Hz of a selector token (`20`, `3k`, `1k5`).
fn hz(t: &str) -> f32 {
    match t.split_once('k') {
        Some((a, "")) => a.parse::<f32>().unwrap() * 1000.0,
        Some((a, b)) => format!("{a}.{b}").parse::<f32>().unwrap() * 1000.0,
        None => t.parse().unwrap(),
    }
}

/// Every PULSAR curve WING-Edit draws (148: flat, EQP-1A low incl. boost + attenuation together,
/// high boost x bandwidth x frequency, high attenuation, MEQ-5 bands) equals the X32 EQ1's
/// response plus the EQ5's (PULSAR is the two in cascade), with the PULSAR parameters mapped onto
/// the X32 positions. None of the reference cases trigger WING-Edit's dropped mid-dip quirk
/// (`network` docs), so the split designs match to the fixture's 0.001 dB rounding (worst 0.0005 dB).
#[test]
fn split_designs_match_wing_pulsar_curves() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/wing_pulsar_curves.json"
    );
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let freqs: Vec<f64> = v["freq_hz"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_f64().unwrap())
        .collect();
    let curves = v["curves"].as_array().unwrap();
    assert_eq!(curves.len(), 148);
    let mut worst = (0.0f64, String::new());
    let mut state: serde_json::Map<String, serde_json::Value> = serde_json::from_str(
        r#"{"1lb":0,"1latt":0,"1lf":"30","1hw":5,"1hb":0,"1hf":"10k","1hatt":0,"1hattf":"20k",
            "5lb":0,"5lf":"300","5md":0,"5mf":"1k","5hb":0,"5hf":"3k"}"#,
    )
    .unwrap();
    for c in curves {
        // a case lists only the keys it set; the others keep the previous case's values (the
        // generator drove one WING-Edit instance through the cases in order), starting from
        // WING's PULSAR defaults (wing-blocks pulsar::DEFAULTS)
        for (k, x) in c["params"].as_object().unwrap() {
            state.insert(k.clone(), x.clone());
        }
        let p = &state;
        let get = |k: &str| p.get(k).cloned();
        let num = |k: &str| get(k).map(|x| x.as_f64().unwrap() as f32);
        let sel = |k: &str| get(k).map(|x| hz(&s(&x)));
        // EQ1 (P1A): Transf OFF, Gain 0
        let mut e1 = vec![(10u16, 0.0f32)];
        for (k, pos) in [
            ("1lb", 2),
            ("1latt", 4),
            ("1hw", 5),
            ("1hb", 6),
            ("1hatt", 8),
        ] {
            if let Some(x) = num(k) {
                e1.push((pos, x));
            }
        }
        for (k, pos) in [("1lf", 3), ("1hf", 7), ("1hattf", 9)] {
            if let Some(x) = sel(k) {
                e1.push((pos, x));
            }
        }
        let mut e5 = vec![(8u16, 0.0f32)];
        for (k, pos) in [("5lb", 3), ("5md", 5), ("5hb", 7)] {
            if let Some(x) = num(k) {
                e5.push((pos, x));
            }
        }
        for (k, pos) in [("5lf", 2), ("5mf", 4), ("5hf", 6)] {
            if let Some(x) = sel(k) {
                e5.push((pos, x));
            }
        }
        let mk = |u: Unit, tok: &str, set: &[(u16, f32)]| {
            let mut m = pultec::stereo(u, tok, FS, 64);
            for &(p, x) in set {
                m.set_param(p, x);
            }
            m.commit();
            m.reset();
            m
        };
        let m1 = mk(Unit::Eq1, "P1A", &e1);
        let m5 = mk(Unit::Eq5, "PQ5", &e5);
        for (f, want) in freqs.iter().zip(c["mag_db"].as_array().unwrap()) {
            let want = want.as_f64().unwrap();
            let got = m1.core().magnitude_db(*f) + m5.core().magnitude_db(*f);
            let d = (got - want).abs();
            if d > worst.0 {
                worst = (
                    d,
                    format!(
                        "{} {} at {f:.0} Hz: {got:.3} vs {want:.3}",
                        s(&c["case"]),
                        c["params"]
                    ),
                );
            }
        }
    }
    assert!(
        worst.0 < 0.002,
        "worst deviation {:.4} dB: {}",
        worst.0,
        worst.1
    );
}

// ---- audio path --------------------------------------------------------------------------------

/// The processed signal follows the designed response (f64 sections, gain, transformer's linear
/// part) at small level, for busy settings of both units.
#[test]
fn audio_path_realises_the_design() {
    type Case<'a> = (Unit, &'a str, &'a [(u16, f32)]);
    let cases: [Case; 3] = [
        (
            Unit::Eq1,
            "P1A",
            &[
                (2, 10.0),
                (3, 60.0),
                (4, 10.0),
                (6, 7.0),
                (7, 8000.0),
                (8, 4.0),
                (1, 3.0),
            ],
        ),
        (
            Unit::Eq1,
            "P1A",
            &[(2, 5.0), (3, 20.0), (10, 0.0), (1, -6.0)],
        ),
        (
            Unit::Eq5,
            "PQ5",
            &[
                (2, 300.0),
                (3, 8.0),
                (4, 3000.0),
                (5, 6.0),
                (6, 5000.0),
                (7, 9.0),
            ],
        ),
    ];
    let amp = 0.01;
    for (u, tok, set) in cases {
        for f in [40.0, 100.0, 250.0, 700.0, 2000.0, 5000.0, 8000.0, 12000.0] {
            let mut m = pultec::stereo(u, tok, FS, 64);
            for &(p, x) in set {
                m.set_param(p, x);
            }
            m.commit();
            m.reset();
            let want = m.core().magnitude_db(f);
            let mut l = sine(f, amp, 24_000);
            let mut r = l.clone();
            render(&mut m, &mut l, &mut r);
            let got = gain_db(&l[12_000..], f, amp);
            assert!(
                (got - want).abs() < 0.05,
                "{tok} {set:?} {f} Hz: {got:.3} vs {want:.3}"
            );
            let got_r = gain_db(&r[12_000..], f, amp);
            assert!((got_r - got).abs() < 1e-6, "L/R differ");
        }
    }
}

/// Dual types: each half is the stereo unit's channel exactly (same arithmetic), and one half's
/// settings / input never reach the other.
#[test]
fn dual_halves_equal_the_stereo_unit_and_are_independent() {
    for (stereo, dual, n, set) in [
        (
            "P1A",
            "P1A2",
            11u16,
            &[(2u16, 10.0f32), (4, 10.0), (3, 30.0), (6, 6.0), (1, 4.0)][..],
        ),
        (
            "PQ5",
            "PQ5S",
            9,
            &[(3, 9.0), (5, 7.0), (4, 700.0), (7, 4.0), (1, -5.0)][..],
        ),
    ] {
        let mut noise = Noise::new(7);
        let src: Vec<f32> = (0..9600).map(|_| noise.unit() * 0.5).collect();
        // the dual types' own defaults differ (PQ5S: both halves OFF, other selectors): start
        // both halves from the stereo type's defaults
        let spec = TypeSpec::by_token(stereo).unwrap();
        let defs: Vec<(u16, f32)> = (0..n).map(|p| (p, spec.default(p))).collect();
        let both: Vec<(u16, f32)> = defs
            .iter()
            .chain(defs.iter())
            .enumerate()
            .map(|(k, &(_, v))| (k as u16, v))
            .collect();
        let with = |extra: &[(u16, f32)]| -> Vec<(u16, f32)> {
            both.iter().chain(extra).copied().collect()
        };
        // A set, B at defaults
        let mut st = build(stereo, set);
        let mut du = build(dual, &with(set));
        let (mut l1, mut r1) = (src.clone(), src.clone());
        let (mut l2, mut r2) = (src.clone(), src.clone());
        render(st.as_mut(), &mut l1, &mut r1);
        render(du.as_mut(), &mut l2, &mut r2);
        assert_eq!(l1, l2, "{dual}: half A == stereo {stereo} channel");
        let mut flat = build(dual, &with(&[]));
        let (mut l3, mut r3) = (src.clone(), src.clone());
        render(flat.as_mut(), &mut l3, &mut r3);
        assert_eq!(r2, r3, "{dual}: B unaffected by A's settings");
        // B set (positions n..), A at defaults: A unaffected
        let bset: Vec<(u16, f32)> = set.iter().map(|&(p, v)| (p + n, v)).collect();
        let mut du_b = build(dual, &with(&bset));
        let (mut l4, mut r4) = (src.clone(), src.clone());
        render(du_b.as_mut(), &mut l4, &mut r4);
        assert_eq!(l4, l3, "{dual}: A unaffected by B's settings");
        assert_eq!(r4, l1, "{dual}: half B == stereo channel");
    }
}

/// Knob sweeps and selector flips on a running sine stay smooth (glides and crossfades): no
/// sample step larger than the signal's own largest step plus a small margin.
#[test]
fn knob_and_selector_moves_are_click_free() {
    let f = 200.0;
    let amp = 0.5;
    let x = sine(f, amp, 48_000);
    let base_step = (2.0 * core::f64::consts::PI * f / FS * amp) as f32;
    for (tok, moves) in [
        (
            "P1A",
            &[
                (2u16, 10.0f32),
                (3, 100.0),
                (4, 10.0),
                (3, 20.0),
                (1, 12.0),
                (10, 0.0),
                (6, 10.0),
                (7, 3000.0),
            ][..],
        ),
        (
            "PQ5",
            &[
                (3, 10.0),
                (2, 1000.0),
                (5, 10.0),
                (4, 200.0),
                (2, 200.0),
                (1, -12.0),
                (8, 0.0),
            ][..],
        ),
    ] {
        let mut m = build(tok, &[]);
        let (mut l, mut r) = (x.clone(), x.clone());
        for (k, (a, b)) in l.chunks_mut(64).zip(r.chunks_mut(64)).enumerate() {
            if k % 80 == 40 {
                if let Some(&(p, v)) = moves.get(k / 80) {
                    m.set_param(p, v);
                    m.commit();
                }
            }
            m.process(a, b);
        }
        // gain may reach ~+16 dB (low boost) + 12 dB make-up: allow the slope of that sine
        let max_step = l[1000..]
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max);
        assert!(max_step.is_finite());
        let bound = base_step * 10f32.powf(30.0 / 20.0) + 1e-3;
        assert!(max_step < bound, "{tok}: step {max_step} > {bound}");
        // and no discontinuity: the second difference stays bounded like a sine's
        let max_d2 = l[1000..]
            .windows(3)
            .map(|w| (w[2] - 2.0 * w[1] + w[0]).abs())
            .fold(0.0f32, f32::max);
        assert!(max_d2 < 0.02, "{tok}: second difference {max_d2}");
    }
}
