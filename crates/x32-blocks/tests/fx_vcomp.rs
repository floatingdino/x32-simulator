//! Family F10 (X041j) vintage compressors through the registry: the generic FX harness for all
//! seven types, FAC1M's M/S (Lat/Vert) matrix, dual-half routing, latency from the registry,
//! meter words, and the `Rivers.scn` FAC2 / LEC2 settings rendering with plausible gain reduction.
//! Static curves and time constants per model: unit tests in `src/models/vcomp/`.

use x32_blocks::fx::harness::{check_type, CountingAlloc, Noise, TypeCase};
use x32_blocks::fx::{FxModel, Registry, TypeSpec, METER_WORDS};
use x32_blocks::models::vcomp::ultimo;

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

const FS: f64 = 48_000.0;

fn build(token: &str) -> Box<dyn FxModel> {
    Registry::build_stereo(TypeSpec::by_token(token).unwrap().number, FS, 64)
}

// ---- generic harness ---------------------------------------------------------------------------

#[test]
fn fac_generic() {
    check_type(&TypeCase::new("FAC").neutral(&[(0, 0.0)]));
}

#[test]
fn fac1m_generic() {
    check_type(&TypeCase::new("FAC1M").neutral(&[(0, 0.0)]));
}

#[test]
fn fac2_generic() {
    check_type(&TypeCase::new("FAC2").neutral(&[(0, 0.0), (7, 0.0)]));
}

#[test]
fn lec_generic() {
    check_type(&TypeCase::new("LEC").neutral(&[(0, 0.0)]));
}

#[test]
fn lec2_generic() {
    check_type(&TypeCase::new("LEC2").neutral(&[(0, 0.0), (5, 0.0)]));
}

/// ULC CPU budget: the default 30 µs in release. Debug builds compile x32-dsp (the oversamplers)
/// without optimisation (only x32-blocks is opt-level 2 in dev), ~30x slower, so the debug run gets
/// a budget that still catches gross regressions (the harness multiplies it by 4).
const ULC_BUDGET: f64 = if cfg!(debug_assertions) { 300.0 } else { 30.0 };

#[test]
fn ulc_generic() {
    check_type(&TypeCase::new("ULC").neutral(&[(0, 0.0)]).budget(ULC_BUDGET));
}

#[test]
fn ulc2_generic() {
    check_type(
        &TypeCase::new("ULC2")
            .neutral(&[(0, 0.0), (6, 0.0)])
            .budget(ULC_BUDGET),
    );
}

// ---- helpers -----------------------------------------------------------------------------------

fn render(m: &mut dyn FxModel, l: &mut [f32], r: &mut [f32]) {
    for (a, b) in l.chunks_mut(64).zip(r.chunks_mut(64)) {
        m.process(a, b);
    }
}

fn rms_db(x: &[f32]) -> f64 {
    let e = x.iter().map(|&v| (v as f64) * (v as f64)).sum::<f64>() / x.len() as f64;
    10.0 * e.max(1e-30).log10()
}

/// Program-like test signal: noise with a 4 Hz syllabic envelope (peaks ~10 dB over the RMS).
fn program(seed: u64, rms_dbfs: f64, n: usize) -> Vec<f32> {
    let mut rng = Noise::new(seed);
    let mut lp = 0.0f32;
    let raw: Vec<f32> = (0..n)
        .map(|i| {
            lp += 0.2 * (rng.unit() - lp);
            let env = 0.55 + 0.45 * (2.0 * std::f32::consts::PI * 4.0 * i as f32 / FS as f32).sin();
            lp * env
        })
        .collect();
    let g = 10f64.powf((rms_dbfs - rms_db(&raw)) / 20.0) as f32;
    raw.iter().map(|v| v * g).collect()
}

// ---- FAC1M: M/S matrix -------------------------------------------------------------------------

#[test]
fn fac1m_ms_decode_is_exact_and_sides_are_independent() {
    // S below threshold everywhere, M compressing: a mono (L = R) input has no side, so the output
    // stays mono, and an anti-phase (L = -R) input is pure side, untouched by the mid's settings.
    let mut m = build("FAC1M");
    m.set_param(1, 0.0); // InGainM: hot
    m.set_param(2, 8.0); // ThreshM: low threshold
    m.set_param(5, -16.5); // OutGainM: unity below threshold
    m.set_param(8, 0.0); // ThreshS 0: +6 dBFS threshold
    m.set_param(9, 0.0); // InGainS -20 ...
    m.set_param(7, -20.0);
    m.set_param(11, 3.5); // ... + amp 16.5 + 3.5 = unity
    m.set_param(13, 0.0); // BalanceS calibrated
    m.set_param(6, 0.0); // BalanceM calibrated
    m.commit();
    m.reset();
    let x = program(3, -12.0, 48_000);
    let (mut l, mut r) = (x.clone(), x.clone());
    render(&mut *m, &mut l, &mut r);
    assert_eq!(l, r, "mono in -> mono out (no side created)");
    assert!(m.gain_reduction_db() > 3.0, "mid compresses");
    let gr_mono = rms_db(&x[24_000..]) - rms_db(&l[24_000..]);
    assert!(gr_mono > 3.0, "{gr_mono}");
    // anti-phase: only the side half runs (unity, no GR): L = -R, level preserved within the
    // tube stage's colouration
    m.reset();
    let (mut l, mut r): (Vec<f32>, Vec<f32>) = (x.clone(), x.iter().map(|v| -v).collect());
    render(&mut *m, &mut l, &mut r);
    for (a, b) in l.iter().zip(&r) {
        assert!((a + b).abs() < 1e-6, "pure side stays anti-phase");
    }
    let d = rms_db(&l[24_000..]) - rms_db(&x[24_000..]);
    assert!(d.abs() < 0.2, "side passes at unity: {d}");
    // shared On: OFF -> bit-exact dry after the fade
    m.set_param(0, 0.0);
    m.commit();
    m.reset();
    let (mut l, mut r) = (
        x[..640].to_vec(),
        x[..640].iter().map(|v| v * 0.3).collect::<Vec<_>>(),
    );
    render(&mut *m, &mut l, &mut r);
    assert_eq!(l, x[..640]);
    assert_eq!(m.param(0), Some(0.0));
}

#[test]
fn fac1m_matrix_is_the_ms_identity_when_both_halves_pass() {
    // both halves far below threshold, unity gains, no colour influence at tiny levels:
    // L = M + S, R = M - S reconstructs the input
    let mut m = build("FAC1M");
    for (p, v) in [
        (2, 0.0),
        (5, -8.5),
        (8, 0.0),
        (11, -8.5),
        (6, 0.0),
        (12, 0.0),
    ] {
        m.set_param(p, v);
    }
    m.commit();
    m.reset();
    let mut rng = Noise::new(9);
    let (mut l, mut r) = (vec![0.0f32; 4096], vec![0.0f32; 4096]);
    rng.fill(&mut l, 1e-3);
    rng.fill(&mut r, 1e-3);
    let (xl, xr) = (l.clone(), r.clone());
    render(&mut *m, &mut l, &mut r);
    for i in 0..4096 {
        assert!(
            (l[i] - xl[i]).abs() < 2e-8 && (r[i] - xr[i]).abs() < 2e-8,
            "{i}"
        );
    }
}

// ---- registry, latency, meters -----------------------------------------------------------------

#[test]
fn latency_comes_from_the_registry() {
    for (t, want) in [
        ("FAC", 0),
        ("FAC1M", 0),
        ("FAC2", 0),
        ("LEC", 0),
        ("LEC2", 0),
        ("ULC", ultimo::LATENCY),
        ("ULC2", ultimo::LATENCY),
    ] {
        let n = TypeSpec::by_token(t).unwrap().number;
        assert_eq!(Registry::max_latency(n, FS, 64), want, "{t}");
    }
    let ulc = TypeSpec::by_token("ULC").unwrap();
    let slot5 = Registry::slot_max_latency(5, FS, 64);
    assert!(ulc.allowed_in(5) && slot5 >= ultimo::LATENCY);
}

#[test]
fn dual_halves_meter_their_own_gr() {
    let mut m = build("LEC2");
    m.set_param(2, 100.0); // A: full peak reduction
    m.set_param(7, 0.0); // B: none
    m.commit();
    m.reset();
    let (mut l, mut r) = (program(5, -10.0, 9600), program(6, -10.0, 9600));
    render(&mut *m, &mut l, &mut r);
    let mut w = [0.0f32; METER_WORDS];
    assert!(m.meter_words(&mut w) >= 4);
    assert!(w[0] < 0.5 && w[1] == w[0], "A reduces: {w:?}");
    assert_eq!((w[2], w[3]), (1.0, 1.0), "B does not");
    assert!(m.gain_reduction_db() > 6.0);
}

// ---- Rivers.scn ------------------------------------------------------------------------------

/// `/fx/3 FAC2` and `/fx/5..7 LEC2` parameter lines of `fixtures/Rivers.scn` (engineering values as
/// the pipeline delivers them: ON = 1, COMP = 0).
const RIVERS_FAC2: [f32; 14] = [
    1.0, -10.5, 1.4, 2.0, 100.0, -6.0, 100.0, 1.0, -10.5, 1.5, 5.0, 100.0, -6.0, 100.0,
];
const RIVERS_LEC2: [[f32; 10]; 3] = [
    [1.0, 36.0, 48.0, 0.0, 1.0, 1.0, 40.0, 40.0, 0.0, 1.0],
    [1.0, 36.0, 48.0, 0.0, 1.0, 1.0, 40.0, 60.0, 0.0, 1.0],
    [1.0, 36.0, 62.0, 0.0, 1.0, 1.0, 40.0, 60.0, 0.0, 1.0],
];

/// Average GR (dB) over the second half of a 4 s render of program material at `rms` dBFS.
fn rivers_gr(token: &str, params: &[f32], rms: f64) -> (f64, f64, f64) {
    let mut m = build(token);
    for (k, &v) in params.iter().enumerate() {
        m.set_param(k as u16, v);
    }
    m.commit();
    m.reset();
    let n = 4 * FS as usize;
    let (mut l, mut r) = (program(1, rms, n), program(2, rms, n));
    let mut gr_sum = [0.0f64; 2];
    let mut cnt = 0;
    let mut w = [0.0f32; METER_WORDS];
    for (i, (a, b)) in l.chunks_mut(64).zip(r.chunks_mut(64)).enumerate() {
        m.process(a, b);
        if i * 64 > n / 2 {
            m.meter_words(&mut w);
            gr_sum[0] += -20.0 * (w[0] as f64).log10();
            gr_sum[1] += -20.0 * (w[2] as f64).log10();
            cnt += 1;
        }
    }
    assert!(l.iter().chain(&r).all(|v| v.is_finite() && v.abs() < 4.0));
    (
        gr_sum[0] / cnt as f64,
        gr_sum[1] / cnt as f64,
        rms_db(&l[n / 2..]),
    )
}

#[test]
fn rivers_fac2_on_the_matrix_pair_renders_plausible_gr() {
    // matrix 1/2 (post): full programme around -16 dBFS RMS (peaks ~ -6 dBFS): gentle bus
    // compression, a few dB, both halves similar (A Time 2, B Time 5)
    let (a, b, out) = rivers_gr("FAC2", &RIVERS_FAC2, -16.0);
    assert!((0.5..=8.0).contains(&a), "A GR {a:.2} dB");
    assert!((0.5..=8.0).contains(&b), "B GR {b:.2} dB");
    assert!((-24.0..=-12.0).contains(&out), "out {out:.1} dBFS");
    // quiet programme: hardly any GR
    let (a, b, _) = rivers_gr("FAC2", &RIVERS_FAC2, -36.0);
    assert!(a < 0.5 && b < 0.5, "{a} {b}");
}

#[test]
fn rivers_lec2_on_vocal_channels_renders_plausible_gr() {
    // vocal / instrument channels around -20 dBFS RMS: LA-2A levelling of a few dB, more
    // PeakRed = more GR
    let mut grs = Vec::new();
    for p in &RIVERS_LEC2 {
        let (a, b, _) = rivers_gr("LEC2", p, -20.0);
        assert!((1.0..=12.0).contains(&a), "A GR {a:.2} dB ({p:?})");
        assert!((0.0..=12.0).contains(&b), "B GR {b:.2} dB ({p:?})");
        grs.push((a, b));
    }
    assert!(grs[2].0 > grs[1].0 + 1.0, "PeakRed 62 > 48: {grs:?}");
    assert!(grs[1].1 > grs[0].1 + 1.0, "PeakRed 60 > 40: {grs:?}");
}

/// Every vintage-compressor line in the committed user scenes (`fixtures/*.scn`: Rivers.scn,
/// rivers-reaper.scn, riversxsam.scn) parses into the type's positions, round-trips, and renders
/// programme at a typical level with plausible gain reduction (finite, bounded, < 15 dB).
#[test]
fn fixture_scene_lines_render_plausibly() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let mut seen = 0;
    for e in std::fs::read_dir(&dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().and_then(|x| x.to_str()) != Some("scn") {
            continue;
        }
        let text = std::fs::read_to_string(&p).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (i, l) in lines.iter().enumerate() {
            let mut it = l.split_whitespace();
            let (Some(addr), Some(tok)) = (it.next(), it.next()) else {
                continue;
            };
            let is_fx = addr.starts_with("/fx/") && addr.matches('/').count() == 2;
            if !is_fx || !["FAC", "FAC1M", "FAC2", "LEC", "LEC2", "ULC", "ULC2"].contains(&tok) {
                continue;
            }
            let spec = TypeSpec::by_token(tok).unwrap();
            let par = lines[i + 1..]
                .iter()
                .find(|x| x.starts_with(&format!("{addr}/par ")))
                .unwrap();
            let vals: Vec<f32> = par
                .split_whitespace()
                .skip(1)
                .take(spec.len())
                .enumerate()
                .map(|(k, v)| match spec.params[k].tokens() {
                    t if !t.is_empty() && v.parse::<f32>().is_err() => {
                        t.iter().position(|x| *x == v).unwrap() as f32
                    }
                    _ => v.parse().unwrap(),
                })
                .collect();
            let mut m = build(tok);
            for (k, &v) in vals.iter().enumerate() {
                m.set_param(k as u16, v);
            }
            m.commit();
            for (k, &v) in vals.iter().enumerate() {
                assert_eq!(m.param(k as u16), Some(v), "{p:?} {addr} #{k}");
            }
            let (a, b, _) = rivers_gr(tok, &vals, -18.0);
            assert!(
                a < 15.0 && b < 15.0,
                "{p:?} {addr} {tok}: GR {a:.1} / {b:.1}"
            );
            seen += 1;
        }
    }
    assert!(
        seen >= 4,
        "expected the Rivers scenes' FAC2 / LEC2 lines, saw {seen}"
    );
}
