//! X041a graphic EQ family (GEQ, GEQ2, TEQ, TEQ2): the generic harness for the TruEQ types (GEQ /
//! GEQ2 run it in `tests/fx_harness.rs`), the GEQ band law, TruEQ accuracy at the band centres
//! (solver, real audio through the async solver thread, TEQ2 halves), the documented STD vs TRU
//! plateau behaviour, and the GEQ RTA feed with a TruEQ in the slot.

use std::sync::Arc;
use std::time::{Duration, Instant};

use x32_blocks::assembly::build_console_fx;
use x32_blocks::fx::harness::{check_type, CountingAlloc, TypeCase};
use x32_blocks::fx::{FxModel, Registry, TypeSpec};
use x32_blocks::models::geq::truq::{
    centre_response, estimate, section_db, solve, tru_band, Q_TRU,
};
use x32_blocks::models::geq::{band, hf_q, Geq, Law, BANDS, FREQS, HF_W, LEVEL, Q_BASE};
use x32_dsp::design::peak_analog_db;
use x32_engine::meters::LevelBank;
use x32_engine::rta::{src, RtaReader, RtaSel};
use x32_engine::{ConsoleConfig, EngineConfig};
use x32_model::ORIGIN_LOCAL;

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

const FS: f64 = 48_000.0;

#[test]
fn teq_passes_the_generic_harness() {
    check_type(&TypeCase::new("TEQ").neutral(&[]));
}

#[test]
fn teq2_passes_the_generic_harness() {
    check_type(&TypeCase::new("TEQ2").neutral(&[]));
}

#[test]
fn all_four_types_are_registered_with_their_law() {
    for (t, law) in [
        ("GEQ", Law::Std),
        ("GEQ2", Law::Std),
        ("TEQ", Law::Tru),
        ("TEQ2", Law::Tru),
    ] {
        let s = TypeSpec::by_token(t).unwrap();
        assert!(Registry::is_implemented(s.number), "{t}");
        assert_eq!(s.params.len(), if t.ends_with('2') { 64 } else { 32 });
        let ch = if t.ends_with('2') { 1 } else { 2 };
        assert_eq!(Geq::new(t, FS, ch).law(), law);
    }
}

// ---- GEQ (STD) law -------------------------------------------------------------------------------

/// The STD band is the analog RBJ-prototype bell with constant `Q = 4.32` (WING `fx_parchg_geq`
/// through `hqpeq`'s `q / sqrt(G)`, \[H] for X32): at a mid band the digital section follows the
/// prototype within 0.05 dB over +-2 octaves at every gain, and its dB-midpoint edges sit exactly
/// 1/6 octave either side of the centre (a 1/3-octave band) at every gain (constant Q).
#[test]
fn geq_band_shape_is_constant_q_third_octave() {
    let i = 17; // 1 kHz
    let f0 = FREQS[i];
    for g in [0.5, 1.5, 3.0, 6.0, 9.0, 12.0, 15.0] {
        for sg in [g, -g] {
            let c = band(FS, i, sg);
            for k in 0..=40 {
                let f = f0 * 2f64.powf((k as f64 - 20.0) / 10.0); // +-2 octaves
                let want = peak_analog_db(f0, Q_BASE, sg, f);
                let got = c.magnitude_db(FS, f);
                assert!((got - want).abs() < 0.05, "g {sg} f {f}: {got} vs {want}");
            }
            for f in [f0 * 2f64.powf(-1.0 / 6.0), f0 * 2f64.powf(1.0 / 6.0)] {
                let got = c.magnitude_db(FS, f);
                assert!(
                    (got - sg / 2.0).abs() < 0.02 * g + 0.01,
                    "edge g {sg} f {f}: {got}"
                );
            }
            assert!((c.magnitude_db(FS, f0) - sg).abs() < 1e-9);
        }
    }
    // the law is exactly a 1/3-octave band: Q = 2^(1/6) / (2^(1/3) - 1)
    let q3 = 2f64.powf(1.0 / 6.0) / (2f64.powf(1.0 / 3.0) - 1.0);
    assert!((Q_BASE - q3).abs() < 2e-3, "{q3}");
    // WING hqpeq HF scaling: Q unchanged up to 13.9 kHz (at 48 kHz), x1.4 per rad/sample above
    assert_eq!(hf_q(FS, 12_500.0, Q_BASE), Q_BASE);
    let w = 2.0 * std::f64::consts::PI * 16_000.0 / FS;
    assert!((hf_q(FS, 16_000.0, Q_BASE) - Q_BASE * 1.4f64.powf(w - HF_W)).abs() < 1e-12);
}

/// Every GEQ band at +-15 dB hits its centre gain (models.md 9: within 0.5 dB; the law gives it
/// exactly), measured on audio, and the master level is exact.
#[test]
fn geq_each_band_hits_its_centre_and_level_is_exact() {
    for (i, &fc) in FREQS.iter().enumerate() {
        for g in [15.0f32, -15.0] {
            let mut m = Geq::new("GEQ", FS, 2);
            m.set_param(i as u16, g);
            m.commit();
            m.reset();
            let r = m.response_db(fc);
            assert!((r - g as f64).abs() < 1e-6, "band {i} {g}: {r}");
            if i.is_multiple_of(6) && fc <= 16_000.0 {
                let a = sine_gain_db(&mut m, fc);
                assert!((a - g as f64).abs() < 0.5, "band {i} {g}: audio {a}");
            }
        }
    }
    let mut m = Geq::new("GEQ", FS, 2);
    m.set_param(LEVEL, -7.5);
    m.commit();
    m.reset();
    let mut l = vec![0.25f32; 64];
    let mut r = l.clone();
    m.process(&mut l, &mut r);
    let want = 0.25 * 10f32.powf(-7.5 / 20.0);
    assert!(l.iter().chain(&r).all(|&v| v == want));
}

// ---- TEQ (TRU) -----------------------------------------------------------------------------------

fn faders(set: &[(usize, f32)]) -> [f32; BANDS] {
    let mut f = [0.0; BANDS];
    for &(i, g) in set {
        f[i] = g;
    }
    f
}

fn max_centre_err(f: &[f32; BANDS], x: &[f64; BANDS]) -> f64 {
    centre_response(FS, x)
        .iter()
        .zip(f)
        .map(|(r, &g)| (r - g as f64).abs())
        .fold(0.0, f64::max)
}

/// TEQ: a single band at every position and gain, and every adjacent pair (same and opposite
/// signs), produce the fader values at all 31 centres within +-0.5 dB (target of the task; the
/// solver reaches ~0.01 dB).
#[test]
fn teq_centres_match_single_and_adjacent_band_settings() {
    let mut worst = 0.0f64;
    for i in 0..BANDS {
        for g in [15.0f32, -15.0, 6.0, -3.5] {
            let f = faders(&[(i, g)]);
            worst = worst.max(max_centre_err(&f, &solve(FS, &f)));
        }
        if i + 1 < BANDS {
            for (a, b) in [(12.0f32, 12.0f32), (-15.0, -15.0), (9.0, -9.0), (15.0, 6.0)] {
                let f = faders(&[(i, a), (i + 1, b)]);
                worst = worst.max(max_centre_err(&f, &solve(FS, &f)));
            }
        }
    }
    assert!(worst < 0.5, "worst centre error {worst} dB");
    assert!(worst < 0.05, "solver should converge tightly: {worst} dB");
}

/// models.md 9: for random slider sets the response at the 31 centres matches within 1 dB. Random
/// sets with a smoothness limit (adjacent faders differ by <= 12 dB, i.e. any musically drawn
/// curve); fully independent +-15 dB sets need internal gains beyond [`MAX_INTERNAL`] and are only
/// reported.
#[test]
fn teq_random_curves_match_within_one_db() {
    let mut rng = x32_blocks::fx::harness::Noise::new(41);
    let mut worst = 0.0f64;
    for _ in 0..40 {
        let mut f = [0.0f32; BANDS];
        let mut g = 0.0f32;
        for v in f.iter_mut() {
            g = (g + (rng.unit() * 2.0 - 1.0) * 12.0).clamp(-15.0, 15.0);
            *v = (g * 2.0).round() / 2.0;
        }
        worst = worst.max(max_centre_err(&f, &solve(FS, &f)));
    }
    assert!(worst < 1.0, "worst {worst} dB");
    // fully independent sliders (alternating +-15 dB at 1/3-octave spacing cannot be built from
    // 0.69-octave bells): best effort, report the centre error; the response never runs away (the
    // dense-grid maximum stays near the largest fader although internal gains reach the bound)
    let mut wild = 0.0f64;
    for _ in 0..10 {
        let f: [f32; BANDS] = std::array::from_fn(|_| ((rng.unit() * 60.0).round() - 30.0) / 2.0);
        let x = solve(FS, &f);
        wild = wild.max(max_centre_err(&f, &x));
        let top = f.iter().fold(f32::MIN, |m, &v| m.max(v)) as f64;
        let dense = (0..600)
            .map(|k| {
                let fr = 20.0 * 2f64.powf(k as f64 / 60.0);
                x.iter()
                    .enumerate()
                    .map(|(i, &g)| section_db(&tru_band(FS, i, g), FS, fr))
                    .sum::<f64>()
            })
            .fold(f64::MIN, f64::max);
        assert!(
            dense < top + 3.0,
            "runaway: {dense} dB for faders up to {top}"
        );
    }
    eprintln!("TEQ independent random sliders: worst centre error {wild:.2} dB");
}

/// D. Brashler's WING plateau (+6 dB at 500 Hz and 2 kHz, +9 dB at 630 Hz..1.6 kHz): STD crowns
/// well above the sliders (he measured ~+15 dB at 1 kHz on WING), TRU stays flat at ~+9 dB.
#[test]
fn std_crowns_and_tru_stays_flat_on_a_plateau() {
    let set = [
        (14, 6.0),
        (15, 9.0),
        (16, 9.0),
        (17, 9.0),
        (18, 9.0),
        (19, 9.0),
        (20, 6.0),
    ];
    let mut s = Geq::new("GEQ", FS, 2);
    let mut t = Geq::new("TEQ", FS, 2);
    for &(i, g) in &set {
        s.set_param(i, g);
        t.set_param(i, g);
    }
    s.commit();
    t.commit();
    t.solve_blocking();
    assert!(t.solved());
    let std_1k = s.response_db(1000.0);
    let tru_1k = t.response_db(1000.0);
    eprintln!("plateau @1 kHz: STD {std_1k:.2} dB, TRU {tru_1k:.2} dB");
    assert!(std_1k > 11.0, "STD crowning {std_1k}");
    for &(i, g) in &set {
        let r = t.response_db(FREQS[i as usize]);
        assert!((r - g as f64).abs() < 0.5, "TRU band {i}: {r}");
    }
}

/// WING's closed form (the instant estimate) is ~1.7 dB off for a lone +15 dB band; the solve is not.
#[test]
fn closed_form_estimate_is_only_approximate() {
    let f = faders(&[(17, 15.0)]);
    let e = max_centre_err(&f, &estimate(&f));
    let s = max_centre_err(&f, &solve(FS, &f));
    eprintln!("lone +15 dB band: WING closed form off by {e:.2} dB, solved {s:.3} dB");
    assert!(e > 1.0 && s < 0.05);
    // the TRU sections are the wider WING TRU bells (Q 2.069, ~0.69 octave)
    let c = tru_band(FS, 17, 0.0);
    assert_eq!(c, x32_dsp::biquad::Coeffs::IDENTITY);
    let c = tru_band(FS, 17, 12.0);
    let want = peak_analog_db(1000.0, Q_TRU, 12.0, 1260.0);
    assert!((c.magnitude_db(FS, 1260.0) - want).abs() < 0.05);
}

/// Measured gain (dB) of `m`'s left channel for a sine at `f` (steady state).
fn sine_gain_db(m: &mut dyn FxModel, f: f64) -> f64 {
    let n = 64;
    let (mut pi, mut po) = (0.0f64, 0.0f64);
    let settle = (FS * 1.0) as usize / n; // 1 s: the narrow 20 Hz bells ring long
    for blk in 0..settle + 200 {
        let mut l: Vec<f32> = (0..n)
            .map(|i| {
                (2.0 * std::f64::consts::PI * f * (blk * n + i) as f64 / FS).sin() as f32 * 0.05
            })
            .collect();
        let mut r = l.clone();
        let a = l.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64;
        m.process(&mut l, &mut r);
        if blk >= settle {
            pi = pi.max(a);
            po = po.max(l.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64);
        }
    }
    20.0 * (po / pi).log10()
}

/// Real audio through the asynchronous path: commit posts to the solver thread, the closed form
/// plays meanwhile, the solved coefficients are picked up at a block start (no blocking call).
#[test]
fn teq_audio_matches_faders_through_the_solver_thread() {
    let set = [
        (9usize, 12.0f32),
        (10, 12.0),
        (17, -15.0),
        (24, 15.0),
        (25, 6.0),
    ];
    let mut m = Geq::new("TEQ", FS, 2);
    for &(i, g) in &set {
        m.set_param(i as u16, g);
    }
    m.set_param(LEVEL, -3.0);
    m.commit();
    assert!(!m.solved());
    let t0 = Instant::now();
    let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
    while !m.solved() {
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "solver thread never answered"
        );
        m.process(&mut l, &mut r);
        std::thread::sleep(Duration::from_millis(1));
    }
    eprintln!("TruEQ solve delivered after {:?}", t0.elapsed());
    for &(i, g) in &set {
        let a = sine_gain_db(&mut m, FREQS[i]);
        assert!(
            (a - (g as f64 - 3.0)).abs() < 0.5,
            "band {i} {g}: audio {a:.2} dB"
        );
    }
    // a band left at 0 between boosts stays at 0 (+ level)
    let a = sine_gain_db(&mut m, FREQS[20]);
    assert!((a + 3.0).abs() < 0.5, "{a}");
}

/// TEQ2 halves solve independently (A boosted, B cut, through the Dual wrapper of the registry).
#[test]
fn teq2_halves_solve_independently() {
    let mut a = Geq::new("TEQ2", FS, 1);
    let mut b = Geq::new("TEQ2", FS, 1);
    a.set_param(17, 15.0);
    a.set_param(18, 15.0);
    b.set_param(5, -12.0);
    a.commit();
    b.commit();
    a.solve_blocking();
    b.solve_blocking();
    for (m, i, g) in [
        (&a, 17, 15.0),
        (&a, 18, 15.0),
        (&a, 5, 0.0),
        (&b, 5, -12.0),
        (&b, 17, 0.0),
    ] {
        let r = m.response_db(FREQS[i]);
        assert!((r - g).abs() < 0.5, "band {i}: {r}");
    }
}

// ---- console: the GEQ RTA feed with a TruEQ -----------------------------------------------------

#[test]
fn rta_feed_is_preserved_for_truq_in_the_slot() {
    let cfg = ConsoleConfig {
        engine: EngineConfig {
            workers: 2,
            spin: Duration::from_micros(20),
            rt_workers: false,
            workgroup: None,
        },
        telemetry_every: 1,
        ..ConsoleConfig::default()
    };
    let (mut c, _keys, rack) = build_console_fx(cfg).unwrap();
    let st = x32_model::power_on();
    c.attach_store(&st).unwrap();
    let bank = Arc::new(LevelBank::new());
    c.set_meters(bank.clone());
    rack.attach_meters(bank.clone());
    for l in [
        "/fx/5 TEQ2",
        "/fx/5/par/32 6.0",
        "/ch/01/insert ON POST FX5L",
    ] {
        st.apply_line(l, ORIGIN_LOCAL).unwrap();
    }
    let mut run = |n: usize| {
        for _ in 0..n {
            c.cycle(|ch, b| b.fill(if ch == 0 { 0.5 } else { 0.0 }), |_, _| {});
        }
    };
    run(10);
    let feed = bank.rta();
    let db6 = 10f32.powf(6.0 / 20.0);
    for (post, want) in [(false, 0.5), (true, 0.5 * db6)] {
        feed.request(Some(RtaSel::new(src::GEQ + 2 * 4, post).unwrap()));
        run(2);
        let mut rd = RtaReader::at_end(feed);
        run(3);
        let mut buf = [0.0f32; 3 * 64];
        assert_eq!(rd.read(feed, &mut buf), 3 * 64);
        assert!(
            buf.iter().all(|&v| (v - want).abs() < 1e-5),
            "post {post}: {} vs {want}",
            buf[0]
        );
    }
}
