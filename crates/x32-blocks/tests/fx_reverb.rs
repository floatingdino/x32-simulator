//! FX family F2 (X041b): HALL, AMBI, RPLT, ROOM, CHAM, PLAT. The generic harness per type, then the
//! type-specific acceptance tests of docs/research/models.md section 9: measured T60 (500 Hz - 2 kHz octave
//! bands, Schroeder energy decay) against Decay over the range, BassMult as an LF T60 ratio, damping, exact
//! pre-delay, LO / HI CUT -3 dB points, stereo decorrelation, echo / reflection taps at the set times,
//! silence tails that reach exact zero without subnormals (and without a CPU spike), the Rivers.scn ROOM /
//! HALL settings and the user scenes' HALL / PLAT, and the per-slot shared arena in a rack.

use std::time::Instant;

use x32_blocks::fx::harness::{check_type, light_rack, CountingAlloc, TypeCase};
use x32_blocks::fx::{FxModel, Registry, TypeSpec};
use x32_blocks::models::reverb::core::ReverbCore;
use x32_blocks::models::reverb::{self, cham, room, Reverb, TOKENS};
use x32_dsp::biquad::{Biquad, Coeffs};
use x32_engine::graph::ProcessCtx;
use x32_engine::strip::StripAudio;
use x32_engine::topology::StripRef;

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

const FS: f64 = 48_000.0;
const BLOCK: usize = 64;

// ---- generic harness ----------------------------------------------------------------------------

#[test]
fn hall_generic() {
    check_type(&TypeCase::new("HALL"));
}
#[test]
fn ambi_generic() {
    check_type(&TypeCase::new("AMBI"));
}
#[test]
fn rplt_generic() {
    check_type(&TypeCase::new("RPLT"));
}
#[test]
fn room_generic() {
    check_type(&TypeCase::new("ROOM"));
}
#[test]
fn cham_generic() {
    check_type(&TypeCase::new("CHAM"));
}
#[test]
fn plat_generic() {
    check_type(&TypeCase::new("PLAT"));
}

#[test]
fn all_six_are_registered_wet_only_stereo_types_of_fx1_4() {
    for tok in TOKENS {
        let s = TypeSpec::by_token(tok).unwrap();
        assert!(Registry::is_implemented(s.number), "{tok}");
        assert!(!make(tok).is_stub());
        assert!(
            (1..=4).all(|k| s.allowed_in(k)) && !s.allowed_in(5),
            "{tok}"
        );
        assert_eq!(Registry::max_latency(s.number, FS, BLOCK), 0, "{tok}");
        // no Mix / On control: pure wet
        assert!(s.pos("Mix").is_none(), "{tok}");
    }
}

// ---- helpers ------------------------------------------------------------------------------------

fn spec(tok: &str) -> &'static TypeSpec {
    TypeSpec::by_token(tok).unwrap()
}

fn make(tok: &str) -> Box<dyn FxModel> {
    Registry::build_stereo(spec(tok).number, FS, BLOCK)
}

fn pos(tok: &str, name: &str) -> u16 {
    spec(tok)
        .pos(name)
        .unwrap_or_else(|| panic!("{tok} has no {name}"))
}

fn set(m: &mut dyn FxModel, tok: &str, name: &str, v: f32) {
    m.set_param(pos(tok, name), v);
    m.commit();
}

fn has(tok: &str, name: &str) -> bool {
    spec(tok).pos(name).is_some()
}

/// Wide-open output filters, flat bass / HF decay, no echoes / reflections, no level change.
fn neutral(m: &mut dyn FxModel, tok: &str) {
    set(m, tok, "LoCut", 10.0);
    set(m, tok, "HiCut", 20_000.0);
    set(m, tok, "Damping", 20_000.0);
    set(m, tok, "Level", 0.0);
    if has(tok, "BassMult") {
        set(m, tok, "BassMult", 1.0);
    }
    match tok {
        "ROOM" | "RPLT" => {
            // no echo level control: zero time and no feedback fold the echo into the direct ER
            for k in ["EcLeft", "EcRight", "EcFbL", "EcFbR"] {
                set(m, tok, k, 0.0);
            }
        }
        "CHAM" => {
            set(m, tok, "ERLvlL", 0.0);
            set(m, tok, "ERLvlR", 0.0);
        }
        _ => {}
    }
}

fn run(m: &mut dyn FxModel, l: &mut [f32], r: &mut [f32]) {
    for (a, b) in l.chunks_mut(BLOCK).zip(r.chunks_mut(BLOCK)) {
        m.process(a, b);
    }
}

/// Stereo impulse response (unit impulse into L and R), from a clean state.
fn ir(m: &mut dyn FxModel, secs: f64) -> (Vec<f32>, Vec<f32>) {
    m.reset();
    let n = (secs * FS) as usize;
    let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
    l[0] = 1.0;
    r[0] = 1.0;
    run(m, &mut l, &mut r);
    (l, r)
}

fn noise(n: usize, seed: u32) -> Vec<f32> {
    let mut s = seed;
    (0..n)
        .map(|_| {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (s >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
        })
        .collect()
}

fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt()
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0f32, |a, v| a.max(v.abs()))
}

/// T60 in the octave band around `f0` from the Schroeder energy decay curve (linear fit -5..-35 dB).
fn t60(x: &[f32], f0: f64) -> f64 {
    let c = Coeffs::bandpass(FS, f0, std::f64::consts::SQRT_2);
    let (mut b1, mut b2) = (Biquad::new(c), Biquad::new(c));
    let y: Vec<f64> = x
        .iter()
        .map(|&v| b2.process(b1.process(v)) as f64)
        .collect();
    let mut edc = vec![0.0f64; y.len()];
    let mut acc = 0.0;
    for i in (0..y.len()).rev() {
        acc += y[i] * y[i];
        edc[i] = acc;
    }
    let e0 = edc[0];
    let (mut sx, mut sy, mut sxx, mut sxy, mut n) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (i, &e) in edc.iter().enumerate() {
        let d = 10.0 * (e / e0).log10();
        if (-35.0..=-5.0).contains(&d) {
            let t = i as f64 / FS;
            sx += t;
            sy += d;
            sxx += t * t;
            sxy += t * d;
            n += 1.0;
        }
    }
    let slope = (n * sxy - sx * sy) / (n * sxx - sx * sx);
    -60.0 / slope
}

fn check_t60(what: &str, got: f64, want: f64, tol: f64) {
    let err = got / want - 1.0;
    eprintln!(
        "{what}: T60 {got:.3} s (want {want:.3}, {:+.1} %)",
        err * 100.0
    );
    assert!(err.abs() <= tol, "{what}: {got:.3} vs {want:.3}");
}

/// Mid-band (500 Hz, 1 kHz, 2 kHz octaves, L and R) T60 of `tok` at Decay `d`, Size `size` (None:
/// default) within `tol`.
fn mid_t60(tok: &str, d: f32, size: Option<f32>, tol: f64) {
    let mut m = make(tok);
    neutral(&mut *m, tok);
    set(&mut *m, tok, "Decay", d);
    if let Some(s) = size {
        set(&mut *m, tok, "Size", s);
    }
    let (l, r) = ir(&mut *m, 1.4 * d as f64 + 0.4);
    for f in [500.0, 1000.0, 2000.0] {
        check_t60(
            &format!("{tok} Decay {d} {f} Hz L"),
            t60(&l, f),
            d as f64,
            tol,
        );
    }
    check_t60(
        &format!("{tok} Decay {d} 1 kHz R"),
        t60(&r, 1000.0),
        d as f64,
        tol,
    );
}

// ---- T60 vs Decay -------------------------------------------------------------------------------

/// Decays sampled for the fast set (low, the schema default, high) per type.
fn fast_decays(tok: &str) -> [f32; 3] {
    match tok {
        "HALL" => [0.5, 1.57, 4.0],
        "AMBI" => [0.4, 0.84, 4.0],
        "PLAT" => [0.6, 2.11, 6.0],
        _ => [0.5, 1.7, 6.0],
    }
}

#[test]
fn t60_tracks_decay_mid_band() {
    for tok in TOKENS {
        for d in fast_decays(tok) {
            mid_t60(tok, d, None, 0.10);
        }
    }
}

#[test]
#[ignore = "slow: run with make check-full"]
fn t60_tracks_decay_over_the_full_range() {
    for tok in TOKENS {
        let p = spec(tok).params[pos(tok, "Decay") as usize];
        let vals: Vec<f32> = p.values(9).collect();
        for d in vals {
            // the shortest settings (0.2..0.3 s) leave only a few loop passes of the longest line in
            // the -5..-35 dB fit window: 15 %
            let tol = if d < 0.45 { 0.15 } else { 0.10 };
            mid_t60(tok, d, None, tol);
        }
    }
}

#[test]
fn t60_holds_at_size_extremes() {
    for (tok, d, size) in [
        ("HALL", 0.8, 2.0),
        ("HALL", 3.0, 100.0),
        ("AMBI", 0.6, 2.0),
        ("AMBI", 3.0, 100.0),
        ("RPLT", 2.0, 4.0),
        ("RPLT", 2.0, 39.0),
        ("ROOM", 0.6, 4.0),
        ("ROOM", 4.0, 76.0),
        ("CHAM", 1.0, 4.0),
        ("CHAM", 4.0, 76.0),
        ("PLAT", 1.0, 2.0),
        ("PLAT", 4.0, 100.0),
    ] {
        mid_t60(tok, d, Some(size), 0.10);
    }
}

#[test]
fn bass_mult_sets_the_lf_t60_ratio() {
    for tok in TOKENS {
        if !has(tok, "BassMult") {
            continue;
        }
        let p = spec(tok).params[pos(tok, "BassMult") as usize];
        let (lo, hi) = (p.value(p.range().0), p.value(p.range().1));
        for mult in [lo.max(0.5), hi.min(2.0)] {
            let d = 1.5f32;
            let mut m = make(tok);
            neutral(&mut *m, tok);
            set(&mut *m, tok, "Decay", d);
            set(&mut *m, tok, "BassMult", mult);
            if tok == "PLAT" {
                set(&mut *m, tok, "Xover", 500.0);
            }
            let (l, _) = ir(&mut *m, 1.4 * (d * mult.max(1.0)) as f64 + 0.4);
            let lf = t60(&l, 80.0);
            let mid = t60(&l, 2000.0);
            check_t60(
                &format!("{tok} BassMult {mult} ratio (80 Hz / 2 kHz)"),
                lf / mid,
                mult as f64,
                0.15,
            );
        }
    }
}

#[test]
fn damping_shortens_the_hf_t60() {
    for (tok, hf) in [
        ("HALL", 0.3),
        ("AMBI", 0.35),
        ("RPLT", 0.5),
        ("ROOM", 0.35),
        ("CHAM", 0.4),
        ("PLAT", 0.45),
    ] {
        let d = 1.5f32;
        let mut m = make(tok);
        neutral(&mut *m, tok);
        set(&mut *m, tok, "Decay", d);
        set(&mut *m, tok, "Damping", 1500.0);
        let (l, _) = ir(&mut *m, 1.4 * d as f64 + 0.4);
        check_t60(
            &format!("{tok} Damping 1.5k, 8 kHz"),
            t60(&l, 8000.0),
            (d * hf) as f64,
            0.15,
        );
        check_t60(
            &format!("{tok} Damping 1.5k, 250 Hz"),
            t60(&l, 250.0),
            d as f64,
            0.10,
        );
    }
}

// ---- pre-delay, filters, stereo -----------------------------------------------------------------

#[test]
fn pre_delay_is_exact_to_the_sample() {
    for tok in TOKENS {
        for pre in [0.0f32, 2.0, 38.0, 200.0] {
            let mut m = make(tok);
            neutral(&mut *m, tok);
            set(&mut *m, tok, "PreDelay", pre);
            let (l, r) = ir(&mut *m, 0.3);
            let first = |x: &[f32]| x.iter().position(|v| v.abs() > 1e-9).unwrap();
            let onset = first(&l).min(first(&r));
            let want = (pre as f64 * FS / 1000.0).round() as usize;
            assert_eq!(onset, want, "{tok} PreDelay {pre} ms");
        }
    }
}

/// Wet RMS ratio (dB) of `tok` on a sine at `f` with `name` = `v` against `name` = `open`.
fn cut_gain_db(tok: &str, f: f32, name: &str, v: f32, open: f32) -> f64 {
    let render = |cut: f32| {
        let mut m = make(tok);
        neutral(&mut *m, tok);
        set(&mut *m, tok, "Decay", 0.6);
        set(&mut *m, tok, name, cut);
        m.reset();
        let n = (1.5 * FS) as usize;
        let mut l: Vec<f32> = (0..n)
            .map(|i| (std::f32::consts::TAU * f * i as f32 / FS as f32).sin() * 0.25)
            .collect();
        let mut r = l.clone();
        run(&mut *m, &mut l, &mut r);
        rms(&l[n / 2..]) + rms(&r[n / 2..])
    };
    20.0 * (render(v) / render(open)).log10()
}

#[test]
fn lo_and_hi_cut_are_minus_3_db_at_the_set_frequency() {
    for tok in TOKENS {
        // the wet filters are 2nd-order Butterworth: -3.01 dB at the corner, so a +-5 % corner error is
        // about +-0.2 dB (12 dB/oct x log2(1.05) / 2 near the corner)
        for (name, fc, open) in [
            ("LoCut", 100.0f32, 10.0f32),
            ("LoCut", 300.0, 10.0),
            ("HiCut", 2000.0, 20_000.0),
            ("HiCut", 6000.0, 20_000.0),
        ] {
            let g = cut_gain_db(tok, fc, name, fc, open);
            eprintln!("{tok} {name} {fc} Hz: {g:.2} dB at the corner");
            assert!((g + 3.01).abs() < 0.25, "{tok} {name} {fc}: {g:.2} dB");
        }
        // and well inside the stop band
        let g = cut_gain_db(tok, 500.0, "HiCut", 4000.0, 20_000.0);
        assert!(g.abs() < 0.1, "{tok} pass band {g}");
        let g = cut_gain_db(tok, 4000.0, "HiCut", 500.0, 20_000.0);
        assert!(g < -30.0, "{tok} stop band {g}");
    }
}

fn corr(a: &[f32], b: &[f32], lag: isize) -> f64 {
    let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);
    for (i, &x) in a.iter().enumerate() {
        let j = i as isize + lag;
        if j < 0 || j as usize >= b.len() {
            continue;
        }
        let (x, y) = (x as f64, b[j as usize] as f64);
        ab += x * y;
        aa += x * x;
        bb += y * y;
    }
    ab / (aa * bb).sqrt()
}

#[test]
fn stereo_tails_are_decorrelated() {
    for tok in TOKENS {
        let mut m = make(tok);
        neutral(&mut *m, tok);
        if has(tok, "Spread") {
            set(&mut *m, tok, "Spread", 50.0);
        }
        // mono (identical L/R) impulse in
        let (l, r) = ir(&mut *m, 1.0);
        let s = (0.05 * FS) as usize;
        let mut worst = 0f64;
        for lag in -48..=48 {
            worst = worst.max(corr(&l[s..], &r[s..], lag).abs());
        }
        eprintln!("{tok}: max |IACC| (+-1 ms) = {worst:.3}");
        assert!(worst < 0.3, "{tok}: {worst}");
    }
}

#[test]
fn level_scales_the_wet_output() {
    for tok in TOKENS {
        let render = |db: f32| {
            let mut m = make(tok);
            set(&mut *m, tok, "Level", db);
            let (l, _) = ir(&mut *m, 0.5);
            rms(&l)
        };
        let g = 20.0 * (render(12.0) / render(0.0)).log10();
        assert!((g - 12.0).abs() < 0.01, "{tok}: {g}");
        let g = 20.0 * (render(-12.0) / render(0.0)).log10();
        assert!((g + 12.0).abs() < 0.01, "{tok}: {g}");
    }
}

#[test]
fn wet_level_is_sane_at_defaults() {
    for tok in TOKENS {
        let mut m = make(tok);
        let n = (3.0 * FS) as usize;
        let mut l = noise(n, 7);
        let mut r = noise(n, 9);
        let rin = rms(&l);
        run(&mut *m, &mut l, &mut r);
        let db = 20.0 * (rms(&l[n / 2..]) / rin).log10();
        eprintln!("{tok}: wet/dry RMS at defaults {db:.1} dB");
        assert!((-20.0..=3.0).contains(&db), "{tok}: {db} dB");
    }
}

// ---- echoes and reflections ---------------------------------------------------------------------

/// IR of `tok` with `kv` set minus the IR with `base` set (isolates the echo stage).
fn ir_diff(tok: &str, kv: &[(&str, f32)], base: &[(&str, f32)], secs: f64) -> (Vec<f32>, Vec<f32>) {
    let run_with = |kv: &[(&str, f32)]| {
        let mut m = make(tok);
        neutral(&mut *m, tok);
        set(&mut *m, tok, "Decay", 0.5);
        set(&mut *m, tok, "PreDelay", 20.0);
        for &(k, v) in kv {
            set(&mut *m, tok, k, v);
        }
        ir(&mut *m, secs)
    };
    let (a, b) = (run_with(kv), run_with(base));
    let d = |x: &[f32], y: &[f32]| x.iter().zip(y).map(|(p, q)| p - q).collect::<Vec<_>>();
    (d(&a.0, &b.0), d(&a.1, &b.1))
}

/// Area of `x` around sample `i` (the 20 kHz output low-pass spreads an impulse over a few samples).
fn area(x: &[f32], i: usize) -> f32 {
    x[i - 2..i + 6].iter().sum()
}

#[test]
fn cham_reflections_at_the_set_times_and_levels() {
    // ERLeft = 100 ms at 100 % on L only -> an echo of REFL_GAIN at pre (20 ms) + 100 ms on L
    let (l, r) = ir_diff(
        "CHAM",
        &[("ERLvlL", 100.0), ("ERLeft", 100.0)],
        &[("ERLeft", 100.0)],
        0.3,
    );
    let e = (0.120 * FS) as usize;
    assert!(peak(&l[..e - 2]) < 1e-6, "nothing before the reflection");
    assert!(
        (area(&l, e) - cham::REFL_GAIN).abs() < 0.03,
        "{}",
        area(&l, e)
    );
    assert!(peak(&r[..e + 200]) < 1e-6, "R untouched before the tail");
    // ERRight 0.5 s at 40 %
    let (_, r) = ir_diff(
        "CHAM",
        &[("ERLvlR", 40.0), ("ERRight", 500.0)],
        &[("ERRight", 500.0)],
        0.6,
    );
    let e = (0.520 * FS) as usize;
    assert!(peak(&r[..e - 2]) < 1e-6);
    assert!(
        (area(&r, e) - 0.4 * cham::REFL_GAIN).abs() < 0.02,
        "{}",
        area(&r, e)
    );
}

#[test]
fn room_and_rplt_echoes_recirculate_at_the_set_times() {
    for tok in ["ROOM", "RPLT"] {
        // EcLeft = 150 ms, feedback 50 % -> echoes at pre + 150 / 300 ms of 0.3 and 0.15
        let (l, _) = ir_diff(
            tok,
            &[("EcLeft", 150.0), ("EcFbL", 50.0)],
            &[("EcLeft", 0.0), ("EcFbL", 0.0)],
            0.5,
        );
        let at = |t: f64| area(&l, ((0.020 + t) * FS) as usize).abs();
        let (e1, e2) = (at(0.150), at(0.300));
        assert!((e1 - room::ECHO_LEVEL).abs() < 0.05, "{tok} {e1}");
        assert!((e2 / e1 - 0.5).abs() < 0.1, "{tok} {e1} {e2}");
        // negative feedback inverts every other echo
        let (l, _) = ir_diff(
            tok,
            &[("EcLeft", 150.0), ("EcFbL", -50.0)],
            &[("EcLeft", 0.0), ("EcFbL", 0.0)],
            0.5,
        );
        let (s1, s2) = (
            area(&l, (0.170 * FS) as usize),
            area(&l, (0.320 * FS) as usize),
        );
        assert!(s1 * s2 < 0.0, "{tok} {s1} {s2}");
        // EcRight acts on R only
        let (l, r) = ir_diff(tok, &[("EcRight", 400.0)], &[("EcRight", 0.0)], 0.5);
        let e = ((0.020 + 0.400) * FS) as usize;
        assert!((area(&r, e).abs() - room::ECHO_LEVEL).abs() < 0.05, "{tok}");
        assert!(area(&l, e).abs() < 0.05, "{tok}: no echo on L");
    }
}

// ---- silence, denormals, CPU --------------------------------------------------------------------

#[test]
fn silence_tails_reach_exact_zero_without_subnormals() {
    for tok in TOKENS {
        let mut m = make(tok);
        // longest-ringing settings of the type
        set(&mut *m, tok, "Decay", 5.0);
        let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        l[0] = 1.0;
        r[3] = -0.5;
        m.process(&mut l, &mut r);
        let blocks = (60.0 * FS) as usize / BLOCK;
        let mut last_nonzero = 0;
        for b in 0..blocks {
            let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
            m.process(&mut l, &mut r);
            for &v in l.iter().chain(r.iter()) {
                assert!(v.is_finite(), "{tok}");
                assert!(
                    v == 0.0 || v.abs() >= f32::MIN_POSITIVE,
                    "{tok}: subnormal output"
                );
                if v != 0.0 {
                    last_nonzero = b;
                }
            }
        }
        let t = last_nonzero as f64 * BLOCK as f64 / FS;
        eprintln!("{tok}: output exactly zero after {t:.1} s (Decay 5 s)");
        assert!(t < 55.0, "{tok}: still ringing at {t} s");
    }
    // the whole state is exactly zero, nothing subnormal (HALL, 16 lines)
    let mut h = Reverb::<16>::new(&reverb::hall::SPEC, FS);
    let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
    l[0] = 1.0;
    h.process(&mut l, &mut r);
    for _ in 0..(40.0 * FS) as usize / BLOCK {
        let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
        h.process(&mut l, &mut r);
    }
    let (sum, sub) = h.core_mut().state_report();
    assert!(!sub, "subnormal state");
    assert_eq!(sum, 0.0, "HALL state not flushed");
}

/// Median µs per block over `blocks` blocks of `input` (the median ignores preemption by other tests; a
/// denormal slowdown would hit every block of a chunk).
fn time_blocks(m: &mut dyn FxModel, blocks: usize, input: f32) -> f64 {
    let mut src = noise(BLOCK * 2, 3);
    src.iter_mut().for_each(|v| *v *= input);
    let mut t = Vec::with_capacity(blocks);
    for _ in 0..blocks {
        let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
        l.copy_from_slice(&src[..BLOCK]);
        r.copy_from_slice(&src[BLOCK..]);
        let t0 = Instant::now();
        m.process(&mut l, &mut r);
        t.push(t0.elapsed().as_secs_f64() * 1e6);
        std::hint::black_box(&l);
    }
    t.sort_by(|a, b| a.partial_cmp(b).unwrap());
    t[t.len() / 2]
}

#[test]
fn decaying_tail_costs_no_more_cpu_than_audio() {
    // a denormal tail (x86 without FTZ) costs 10-100x per operation; the tail must stay as cheap as
    // loud audio over its whole decay (including the stretch where values would go subnormal)
    for tok in TOKENS {
        let mut m = make(tok);
        set(&mut *m, tok, "Decay", 2.0);
        let loud = time_blocks(&mut *m, 2000, 1.0);
        let mut worst = 0f64;
        // 2 s per chunk, 40 s of silence: the tail falls through -60 dB, the f32 normal range and to 0
        for _ in 0..20 {
            worst = worst.max(time_blocks(&mut *m, (2.0 * FS) as usize / BLOCK, 0.0));
        }
        eprintln!(
            "{tok}: median {loud:.2} µs/block loud, worst silent-tail chunk median {worst:.2}"
        );
        assert!(
            worst < 3.0 * loud + 2.0,
            "{tok}: tail {worst} vs loud {loud}"
        );
    }
}

// ---- user scenes ---------------------------------------------------------------------------------

/// The `/fx/N/par` values of `fixtures/<file>` for slot `n` (engineering units via the schema).
fn scene_params(file: &str, n: usize, tok: &str) -> Vec<f32> {
    let path = format!("{}/../../fixtures/{file}", env!("CARGO_MANIFEST_DIR"));
    let scn = std::fs::read_to_string(&path).expect(file);
    let head = format!("/fx/{n} ");
    let ty = scn.lines().find(|l| l.starts_with(&head)).unwrap();
    assert_eq!(ty.split_whitespace().nth(1), Some(tok));
    let line = scn
        .lines()
        .find(|l| l.starts_with(&format!("/fx/{n}/par ")))
        .unwrap();
    let s = spec(tok);
    line.split_whitespace()
        .skip(1)
        .zip(s.params.iter())
        .map(|(t, p)| p.value(p.def.parse(t).unwrap()))
        .collect()
}

#[test]
fn user_scene_reverbs_render_cleanly() {
    // Rivers.scn (ROOM, HALL) and the user's REAPER-matched scenes (HALL at Decay 5 s, PLAT)
    for (file, slot, tok) in [
        ("Rivers.scn", 1, "ROOM"),
        ("Rivers.scn", 2, "HALL"),
        ("rivers-reaper.scn", 1, "HALL"),
        ("rivers-reaper.scn", 2, "PLAT"),
        ("riversxsam.scn", 1, "HALL"),
        ("riversxsam.scn", 2, "PLAT"),
    ] {
        let vals = scene_params(file, slot, tok);
        eprintln!("{file} /fx/{slot} {tok}: {vals:?}");
        let mut m = make(tok);
        for (k, &v) in vals.iter().enumerate() {
            m.set_param(k as u16, v);
            assert_eq!(m.param(k as u16), Some(v));
        }
        m.commit();
        m.reset();
        // a decaying-chord-like test signal: noise bursts, then silence
        let n = (6.0 * FS) as usize;
        let mut l = noise(n, 11);
        let mut r = noise(n, 13);
        for (i, (a, b)) in l.iter_mut().zip(r.iter_mut()).enumerate() {
            let env = if (i / (FS as usize / 2)).is_multiple_of(2) && i < n / 2 {
                0.3
            } else {
                0.0
            };
            *a *= env;
            *b *= env;
        }
        run(&mut *m, &mut l, &mut r);
        assert!(l.iter().chain(&r).all(|v| v.is_finite()));
        let pk = peak(&l).max(peak(&r));
        assert!(pk < 2.0, "{tok}: peak {pk}");
        // the tail after the last burst decays smoothly: no sample-to-sample step above the tail's own
        // signal level (clicks / discontinuities would show as isolated steps)
        let tail = &l[n / 2 + (0.2 * FS) as usize..];
        let step = tail
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0f32, f32::max);
        assert!(
            step < peak(tail),
            "{tok}: step {step} vs tail peak {}",
            peak(tail)
        );
        // and it decays with the scene's Decay: -20 dB after ~Decay/3
        let d = vals[1] as f64;
        let early = rms(&l[n / 2 + (0.3 * FS) as usize..n / 2 + (0.5 * FS) as usize]);
        let at = n / 2 + ((0.3 + d / 3.0) * FS) as usize;
        let late = rms(&l[at..at + (0.2 * FS) as usize]);
        let db = 20.0 * (late / early).log10();
        eprintln!("{file} {tok}: {db:.1} dB after Decay/3");
        assert!((-26.0..=-14.0).contains(&db), "{tok}: {db} dB");
    }
}

// ---- the shared slot arena in a rack ------------------------------------------------------------

#[test]
fn rack_switch_between_reverbs_starts_from_a_clean_arena() {
    let (hall, roomt) = (spec("HALL").number, spec("ROOM").number);
    let rack = light_rack(hall, roomt);
    let mut ins = rack.insert(StripRef::Ch(0)).unwrap();
    use x32_blocks::assembly::InsertRack;
    let sel = 1; // FX1L
    ins.configure(true, sel);
    let mut cycle = 0u64;
    let mut block = |input: f32, out: &mut Vec<f32>| {
        rack.service_all();
        let mut x = noise(BLOCK, cycle as u32 + 1);
        x.iter_mut().for_each(|v| *v *= input);
        cycle += 1;
        let ctx = ProcessCtx {
            cycle,
            block_size: BLOCK,
            sample_rate: FS as f32,
        };
        ins.process_insert(true, sel, &ctx, &mut StripAudio::mono(&mut x));
        out.extend_from_slice(&x);
    };
    let select = |t: u16| {
        rack.select(0, t);
        let s = TypeSpec::by_number(t).unwrap();
        for (k, p) in s.params.iter().enumerate() {
            rack.set_target(0, k as u16, p.default);
        }
        rack.commit(0);
    };
    select(hall);
    let mut y = Vec::new();
    for _ in 0..200 {
        block(0.5, &mut y);
    }
    assert!(rms(&y[100 * BLOCK..]) > 0.01, "HALL runs");
    // switch to ROOM with silence from now on: once ROOM runs, its output must be exactly zero (it
    // shares HALL's arena memory, which HALL filled with a loud tail)
    select(roomt);
    let mut y = Vec::new();
    for _ in 0..40 {
        block(0.0, &mut y);
    }
    assert_eq!(rack.current_type(0), Some(roomt));
    assert!(y[..BLOCK].iter().any(|&v| v != 0.0), "HALL fades out first");
    assert!(
        y[30 * BLOCK..].iter().all(|&v| v == 0.0),
        "ROOM must start from silence: {}",
        peak(&y[30 * BLOCK..])
    );
    // and back to HALL: also clean
    select(hall);
    let mut y = Vec::new();
    for _ in 0..40 {
        block(0.0, &mut y);
    }
    assert!(y[30 * BLOCK..].iter().all(|&v| v == 0.0));
}

#[test]
fn reverbs_report_their_arena_need_and_fit_one_slot_arena() {
    let mut need = Vec::new();
    for tok in TOKENS {
        let m = make(tok);
        let n = m.arena_len();
        eprintln!(
            "{tok}: {n} samples ({:.2} MB) of arena at 48 kHz",
            n as f64 * 4.0 / 1e6
        );
        assert!(n > 0 && n * 4 < 2_000_000, "{tok}: {n}");
        need.push(n);
    }
    let sum: usize = need.iter().sum();
    let max = *need.iter().max().unwrap();
    eprintln!(
        "per FX 1-4 slot: {:.2} MB shared instead of {:.2} MB",
        max as f64 * 4.0 / 1e6,
        sum as f64 * 4.0 / 1e6
    );
    // the core's own memory without the arena is small
    let c = ReverbCore::<16>::new(reverb::hall::CHARACTER, FS);
    assert_eq!(c.arena_len(), c.layout().len(16));
}
