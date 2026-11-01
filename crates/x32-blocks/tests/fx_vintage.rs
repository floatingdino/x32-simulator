//! FX family F3 (X041c): VREV, VRM, GATE, RVRS. The generic harness per type, then the type-specific
//! acceptance tests of docs/research/models.md section 9: VREV / VRM measured T60 (Schroeder energy decay,
//! 500 Hz - 2 kHz octaves) within 15 % of Decay, LO / HI MULT ratios, VREV Vintage (noise floor,
//! transformer THD, band-limit) and FRONT / REAR outputs, VRM ER L/R delays exact and Freeze sustaining with
//! the input muted; GATE envelope (attack, hold, abrupt cut at Decay +-5 %); RVRS swell rising over Decay to
//! its peak at the end, its Rise, and its trigger behaviour (every event, any level, its own swell);
//! pre-delays sample-exact, Level, output filters, silence tails, click-free parameter changes and the
//! shared slot arena.

use x32_blocks::fx::harness::{check_type, click_excess, light_rack, CountingAlloc, TypeCase};
use x32_blocks::fx::{FxModel, Registry, TypeSpec};
use x32_blocks::models::reverb;
use x32_blocks::models::vintage::{shaped, vrm, TOKENS};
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
fn vrev_generic() {
    check_type(&TypeCase::new("VREV"));
}
#[test]
fn vrm_generic() {
    check_type(&TypeCase::new("VRM"));
}
#[test]
fn gate_generic() {
    check_type(&TypeCase::new("GATE"));
}
#[test]
fn rvrs_generic() {
    check_type(&TypeCase::new("RVRS"));
}

#[test]
fn all_four_are_registered_wet_only_stereo_types_of_fx1_4() {
    for tok in TOKENS {
        let s = TypeSpec::by_token(tok).unwrap();
        assert!(Registry::is_implemented(s.number), "{tok}");
        assert!(!make(tok).is_stub());
        assert!(
            (1..=4).all(|k| s.allowed_in(k)) && !s.allowed_in(5),
            "{tok}"
        );
        assert_eq!(Registry::max_latency(s.number, FS, BLOCK), 0, "{tok}");
        assert!(s.pos("Mix").is_none(), "{tok}");
    }
}

#[test]
fn parameter_lists_match_the_schema_order() {
    let names = |tok: &str| -> Vec<&str> {
        TypeSpec::by_token(tok)
            .unwrap()
            .params
            .iter()
            .map(|p| p.name)
            .collect()
    };
    assert_eq!(
        names("VREV"),
        [
            "PreDelay", "Decay", "Mod", "Vintage", "Output", "Level", "LoCut", "HiCut", "LoMult",
            "HiMult"
        ]
    );
    assert_eq!(
        names("VRM"),
        [
            "RevDelay", "Decay", "Size", "Density", "ERLevel", "Level", "LoMult", "HiMult",
            "LoCut", "HiCut", "ERLeft", "ERRight", "Freeze"
        ]
    );
    assert_eq!(
        names("GATE"),
        [
            "PreDelay",
            "Decay",
            "Attack",
            "Density",
            "Spread",
            "Level",
            "LoCut",
            "HiSvFreq",
            "HiSvGain",
            "Diffusion"
        ]
    );
    assert_eq!(
        names("RVRS"),
        [
            "PreDelay",
            "Decay",
            "Rise",
            "Diffusion",
            "Spread",
            "Level",
            "LoCut",
            "HiSvFreq",
            "HiSvGain"
        ]
    );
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

/// Wide-open output filters, flat LF / HF decay, no level change (vintage types); flat shelf, no low
/// cut, no spread (shaped types: identical L/R).
fn neutral(m: &mut dyn FxModel, tok: &str) {
    set(m, tok, "LoCut", 10.0);
    set(m, tok, "Level", 0.0);
    match tok {
        "VREV" => {
            set(m, tok, "HiCut", 20_000.0);
            set(m, tok, "LoMult", 1.0);
            set(m, tok, "HiMult", 1.0);
        }
        "VRM" => {
            set(m, tok, "HiCut", 20_000.0);
            set(m, tok, "LoMult", 1.0);
            set(m, tok, "HiMult", 1.0);
        }
        _ => {
            set(m, tok, "HiSvGain", 0.0);
        }
    }
}

fn run(m: &mut dyn FxModel, l: &mut [f32], r: &mut [f32]) {
    for (a, b) in l.chunks_mut(BLOCK).zip(r.chunks_mut(BLOCK)) {
        m.process(a, b);
    }
}

/// Stereo response to unit impulses at `at` (sample indices, both channels), from a clean state.
fn hits(m: &mut dyn FxModel, secs: f64, at: &[(usize, f32)]) -> (Vec<f32>, Vec<f32>) {
    m.reset();
    let n = (secs * FS) as usize;
    let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
    for &(i, a) in at {
        l[i] = a;
        r[i] = a;
    }
    run(m, &mut l, &mut r);
    (l, r)
}

fn ir(m: &mut dyn FxModel, secs: f64) -> (Vec<f32>, Vec<f32>) {
    hits(m, secs, &[(0, 1.0)])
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

fn db(x: f64) -> f64 {
    20.0 * x.max(1e-30).log10()
}

fn ms(t: f64) -> usize {
    (t * FS / 1000.0).round() as usize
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

fn check_ratio(what: &str, got: f64, want: f64, tol: f64) {
    let err = got / want - 1.0;
    eprintln!("{what}: {got:.3} (want {want:.3}, {:+.1} %)", err * 100.0);
    assert!(err.abs() <= tol, "{what}: {got:.3} vs {want:.3}");
}

/// Mid-band (500 Hz, 1 kHz, 2 kHz octaves on L, 1 kHz on R) T60 of `tok` at Decay `d` within `tol`, with
/// `extra` settings.
fn mid_t60(tok: &str, d: f32, extra: &[(&str, f32)], tol: f64) {
    let mut m = make(tok);
    neutral(&mut *m, tok);
    set(&mut *m, tok, "Decay", d);
    for &(k, v) in extra {
        set(&mut *m, tok, k, v);
    }
    let (l, r) = ir(&mut *m, 1.4 * d as f64 + 0.4);
    for f in [500.0, 1000.0, 2000.0] {
        check_ratio(
            &format!("{tok} Decay {d} {extra:?} T60 {f} Hz L"),
            t60(&l, f),
            d as f64,
            tol,
        );
    }
    check_ratio(
        &format!("{tok} Decay {d} {extra:?} T60 1 kHz R"),
        t60(&r, 1000.0),
        d as f64,
        tol,
    );
}

// ---- VREV / VRM: T60 vs Decay -------------------------------------------------------------------

#[test]
fn vintage_t60_tracks_decay_within_15_percent() {
    for d in [0.4, 1.0, 3.0, 4.5] {
        mid_t60("VREV", d, &[], 0.15);
    }
    for d in [0.3, 2.16, 8.0] {
        mid_t60("VRM", d, &[], 0.15);
    }
}

#[test]
fn vintage_t60_holds_across_output_vintage_and_size() {
    mid_t60("VREV", 2.0, &[("Output", 1.0)], 0.15);
    mid_t60("VREV", 2.0, &[("Mod", 0.0)], 0.15);
    mid_t60("VRM", 1.5, &[("Size", 2.0)], 0.15);
    mid_t60("VRM", 3.0, &[("Size", 100.0)], 0.15);
}

#[test]
#[ignore = "slow: run with make check-full"]
fn vintage_t60_tracks_decay_over_the_full_range() {
    for tok in ["VREV", "VRM"] {
        let p = spec(tok).params[pos(tok, "Decay") as usize];
        let vals: Vec<f32> = p.values(9).collect();
        for d in vals {
            mid_t60(tok, d, &[], 0.15);
        }
    }
}

#[test]
fn lo_and_hi_mult_set_the_t60_ratios() {
    // (type, name, value, band of the ratio, reference band)
    for (tok, name, v, f, fref) in [
        ("VREV", "LoMult", 0.5f32, 100.0, 1000.0),
        ("VREV", "LoMult", 2.0, 100.0, 1000.0),
        ("VREV", "HiMult", 0.25, 8000.0, 1000.0),
        ("VREV", "HiMult", 0.5, 8000.0, 1000.0),
        ("VRM", "LoMult", 0.5, 80.0, 1000.0),
        ("VRM", "LoMult", 2.0, 80.0, 1000.0),
        ("VRM", "HiMult", 0.3, 6000.0, 700.0),
        ("VRM", "HiMult", 2.0, 4000.0, 700.0),
    ] {
        let d = 1.5f32;
        let mut m = make(tok);
        neutral(&mut *m, tok);
        set(&mut *m, tok, "Decay", d);
        set(&mut *m, tok, name, v);
        let (l, _) = ir(&mut *m, 1.4 * (d * v.max(1.0)) as f64 + 0.4);
        check_ratio(
            &format!("{tok} {name} {v} T60 ratio {f} / {fref} Hz"),
            t60(&l, f) / t60(&l, fref),
            v as f64,
            0.15,
        );
    }
}

// ---- VREV specifics -----------------------------------------------------------------------------

/// Wet of `m` on a `f` Hz sine of amplitude `a` (steady part).
fn sine_wet(m: &mut dyn FxModel, f: f32, a: f32, secs: f64) -> Vec<f32> {
    m.reset();
    let n = (secs * FS) as usize;
    let mut l: Vec<f32> = (0..n)
        .map(|i| a * (std::f32::consts::TAU * f * i as f32 / FS as f32).sin())
        .collect();
    let mut r = l.clone();
    run(m, &mut l, &mut r);
    l[n / 2..].to_vec()
}

/// Magnitude of `x` at `f` (Hann-windowed DFT bin).
fn tone(x: &[f32], f: f64) -> f64 {
    let n = x.len();
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for (i, &v) in x.iter().enumerate() {
        let w = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos();
        let ph = std::f64::consts::TAU * f * i as f64 / FS;
        re += w * v as f64 * ph.cos();
        im += w * v as f64 * ph.sin();
    }
    (re * re + im * im).sqrt()
}

#[test]
fn vrev_vintage_adds_transformer_thd_noise_floor_and_band_limit() {
    let tok = "VREV";
    let render = |vintage: f32, f: f32, a: f32| {
        let mut m = make(tok);
        neutral(&mut *m, tok);
        set(&mut *m, tok, "Decay", 1.0);
        set(&mut *m, tok, "Vintage", vintage);
        sine_wet(&mut *m, f, a, 3.0)
    };
    // transformer: 3rd harmonic of a loud 500 Hz sine
    let thd = |v: f32| {
        let y = render(v, 500.0, 0.7);
        db(tone(&y, 1500.0) / tone(&y, 500.0))
    };
    let (off, on) = (thd(0.0), thd(1.0));
    eprintln!("VREV H3 at -3 dBFS: Vintage OFF {off:.1} dB, ON {on:.1} dB");
    assert!(off < -90.0, "OFF is linear: {off}");
    assert!((-50.0..-15.0).contains(&on), "ON saturates: {on}");
    // noise floor with no input
    let floor = |v: f32| {
        let mut m = make(tok);
        set(&mut *m, tok, "Vintage", v);
        let n = (1.0 * FS) as usize;
        let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
        run(&mut *m, &mut l, &mut r);
        rms(&l[n / 2..])
    };
    assert_eq!(floor(0.0), 0.0, "OFF: silence is silent");
    let nf = db(floor(1.0));
    eprintln!("VREV Vintage ON noise floor {nf:.1} dBFS");
    assert!((nf + 84.0).abs() < 1.0, "{nf}");
    // band-limit: 15 kHz is gone with Vintage ON (HiCut at 20 k), present OFF
    let hf = |v: f32| rms(&render(v, 15_000.0, 0.1)) / rms(&render(v, 2000.0, 0.1));
    let (off, on) = (db(hf(0.0)), db(hf(1.0)));
    eprintln!("VREV 15 kHz / 2 kHz: OFF {off:.1} dB, ON {on:.1} dB");
    assert!(on < off - 20.0, "{off} {on}");
}

fn corr(a: &[f32], b: &[f32]) -> f64 {
    let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);
    for (&x, &y) in a.iter().zip(b) {
        ab += x as f64 * y as f64;
        aa += (x as f64).powi(2);
        bb += (y as f64).powi(2);
    }
    ab / (aa * bb).sqrt()
}

#[test]
fn vrev_rear_output_is_a_different_tap_set_at_the_same_decay() {
    let tok = "VREV";
    let render = |out: f32| {
        let mut m = make(tok);
        neutral(&mut *m, tok);
        set(&mut *m, tok, "Output", out);
        ir(&mut *m, 2.0)
    };
    let (fl, _) = render(0.0);
    let (rl, rr) = render(1.0);
    let s = ms(100.0);
    let c = corr(&fl[s..], &rl[s..]);
    eprintln!("VREV FRONT vs REAR tail correlation {c:.3}");
    assert!(c.abs() < 0.3, "{c}");
    assert!(
        corr(&rl[s..], &rr[s..]).abs() < 0.3,
        "rear L/R decorrelated"
    );
    let lvl = db(rms(&rl[s..]) / rms(&fl[s..]));
    assert!(lvl.abs() < 3.0, "rear level {lvl} dB");
    // rear has no early reflections: less energy in the first 40 ms after the pre-delay
    let pre = ms(40.0);
    let early = |x: &[f32]| rms(&x[pre..pre + ms(40.0)]);
    assert!(early(&rl) < early(&fl), "rear is less reflective");
}

#[test]
fn vrev_mod_zero_is_static_and_mod_moves_the_tail() {
    // two renders of the same input differ only through the LFO phase: with Mod 0 a delayed impulse gives
    // the same (shifted) response, with Mod 100 it does not
    let tok = "VREV";
    let shift = ms(250.0);
    let diff = |m_: f32| {
        let mut m = make(tok);
        neutral(&mut *m, tok);
        set(&mut *m, tok, "Mod", m_);
        let (a, _) = hits(&mut *m, 2.0, &[(0, 1.0)]);
        let (b, _) = hits(&mut *m, 2.0, &[(shift, 1.0)]);
        // after reset both start from the same LFO phase: compare b against a, b shifted
        let n = a.len() - shift;
        let e: f64 = (0..n)
            .map(|i| (b[i + shift] - a[i]) as f64)
            .map(|d| d * d)
            .sum();
        (e / a[..n].iter().map(|&v| (v as f64).powi(2)).sum::<f64>()).sqrt()
    };
    let (d0, d1) = (diff(0.0), diff(100.0));
    eprintln!("VREV Mod 0: {d0:.2e}, Mod 100: {d1:.2e} relative difference");
    assert!(d0 < 1e-4, "{d0}");
    assert!(d1 > 1e-2, "{d1}");
}

// ---- VRM specifics ------------------------------------------------------------------------------

/// IR of `tok` with `kv` set minus the IR with `base` set (isolates the reflection stage).
fn ir_diff(tok: &str, kv: &[(&str, f32)], base: &[(&str, f32)], secs: f64) -> (Vec<f32>, Vec<f32>) {
    let run_with = |kv: &[(&str, f32)]| {
        let mut m = make(tok);
        neutral(&mut *m, tok);
        set(&mut *m, tok, "Decay", 0.5);
        set(&mut *m, tok, "RevDelay", 20.0);
        for &(k, v) in kv {
            set(&mut *m, tok, k, v);
        }
        ir(&mut *m, secs)
    };
    let (a, b) = (run_with(kv), run_with(base));
    let d = |x: &[f32], y: &[f32]| x.iter().zip(y).map(|(p, q)| p - q).collect::<Vec<_>>();
    (d(&a.0, &b.0), d(&a.1, &b.1))
}

/// Area of `x` around sample `i` (the band-limit spreads an impulse over a few samples).
fn area(x: &[f32], i: usize) -> f32 {
    x[i - 4..i + 12].iter().sum()
}

#[test]
fn vrm_er_left_and_right_land_at_the_set_times() {
    for (er_l, er_r) in [(100.0f32, 37.0f32), (13.0, 160.0)] {
        // move the reflection on one side 40 ms later: up to the set time both renders are identical,
        // then the difference starts with the reflection itself (and the tail it feeds follows)
        let (l, r) = ir_diff(
            "VRM",
            &[("ERLevel", 100.0), ("ERLeft", er_l)],
            &[("ERLevel", 100.0), ("ERLeft", er_l + 40.0)],
            0.4,
        );
        let e = ms(20.0 + er_l as f64);
        assert!(
            peak(&l[..e - 4]) < 1e-6,
            "nothing before RevDelay + ERLeft {er_l}"
        );
        let a = area(&l, e);
        eprintln!("VRM ERLeft {er_l} ms: reflection area {a:.3} at {e}");
        assert!((a - vrm::REFL_GAIN).abs() < 0.05, "{a}");
        assert!(peak(&r[..e + 4]) < 1e-6, "R untouched by ERLeft");
        let (l, r) = ir_diff(
            "VRM",
            &[("ERLevel", 100.0), ("ERRight", er_r)],
            &[("ERLevel", 100.0), ("ERRight", er_r + 40.0)],
            0.4,
        );
        let e = ms(20.0 + er_r as f64);
        assert!(peak(&r[..e - 4]) < 1e-6);
        assert!(peak(&l[..e + 4]) < 1e-6, "L untouched by ERRight");
        let a = area(&r, e);
        assert!((a - vrm::REFL_GAIN).abs() < 0.05, "ERRight {er_r}: {a}");
    }
}

#[test]
fn vrm_freeze_sustains_with_the_input_muted() {
    let tok = "VRM";
    let mut m = make(tok);
    neutral(&mut *m, tok);
    set(&mut *m, tok, "Decay", 1.0);
    m.reset();
    let blocks = |s: f64| (s * FS) as usize / BLOCK;
    let mut src = noise(BLOCK * 4096, 5);
    src.iter_mut().for_each(|v| *v *= 0.3);
    let mut k = 0;
    let mut step = |m: &mut dyn FxModel, input: bool| {
        let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
        if input {
            let o = (k % 2000) * BLOCK;
            l.copy_from_slice(&src[o..o + BLOCK]);
            r.copy_from_slice(&src[o + BLOCK..o + 2 * BLOCK]);
        }
        k += 1;
        m.process(&mut l, &mut r);
        rms(&l).hypot(rms(&r))
    };
    // fill the room, freeze, keep playing: the input must not enter
    for _ in 0..blocks(1.0) {
        step(&mut *m, true);
    }
    set(&mut *m, tok, "Freeze", 1.0);
    let mut lv = Vec::new();
    // the modulation glides out (~2 s), then the loop is lossless
    for _ in 0..blocks(2.5) {
        step(&mut *m, true);
    }
    for _ in 0..blocks(10.0) {
        lv.push(step(&mut *m, true));
    }
    let win = |a: usize| {
        (lv[a..a + blocks(1.0)].iter().map(|v| v * v).sum::<f64>() / blocks(1.0) as f64).sqrt()
    };
    for k in 0..9 {
        eprintln!("VRM Freeze second {k}: {:.2} dB", db(win(k * blocks(1.0))));
    }
    let (first, last) = (win(0), win(lv.len() - blocks(1.0)));
    let drift = db(last / first);
    eprintln!(
        "VRM Freeze: {:.1} dBFS, drift over 9 s {drift:+.2} dB",
        db(first)
    );
    assert!(db(first) > -40.0, "frozen room keeps sounding");
    assert!(drift.abs() < 1.5, "sustains: {drift} dB");
    // the input is muted: the same frozen room with silence in sounds the same
    let mut lv2 = Vec::new();
    for _ in 0..blocks(1.0) {
        lv2.push(step(&mut *m, false));
    }
    let silent = (lv2.iter().map(|v| v * v).sum::<f64>() / lv2.len() as f64).sqrt();
    assert!(
        db(silent / last).abs() < 1.0,
        "input muted: {} dB",
        db(silent / last)
    );
    // unfreeze: the room decays again
    set(&mut *m, tok, "Freeze", 0.0);
    for _ in 0..blocks(3.0) {
        step(&mut *m, false);
    }
    let after = step(&mut *m, false);
    assert!(
        db(after / last) < -60.0,
        "decays after unfreeze: {}",
        db(after / last)
    );
}

// ---- GATE ---------------------------------------------------------------------------------------

/// RMS envelope (dB re its median over the middle of `[a, b)`) in `win`-sample windows.
fn envelope(x: &[f32], y: &[f32], win: usize) -> Vec<f64> {
    x.chunks(win)
        .zip(y.chunks(win))
        .map(|(a, b)| db(rms(a).hypot(rms(b))))
        .collect()
}

/// Shaped IR (impulse at 0) of `tok` with `kv`, neutral otherwise.
fn shaped_ir(tok: &str, kv: &[(&str, f32)], secs: f64) -> (Vec<f32>, Vec<f32>) {
    let mut m = make(tok);
    neutral(&mut *m, tok);
    for &(k, v) in kv {
        set(&mut *m, tok, k, v);
    }
    ir(&mut *m, secs)
}

/// End of the effect: the last window (5 ms) within 20 dB of the plateau level (median of the windows
/// in the middle half of the envelope), in ms.
fn end_ms(l: &[f32], r: &[f32], pre: f64, d: f64) -> f64 {
    let w = ms(1.0);
    let env = envelope(l, r, w);
    let a = ms(pre + 0.25 * d) / w;
    let b = ms(pre + 0.75 * d) / w;
    let mut mid: Vec<f64> = env[a..b].to_vec();
    mid.sort_by(|x, y| x.partial_cmp(y).unwrap());
    let plateau = mid[mid.len() / 2];
    let last = env.iter().rposition(|&e| e > plateau - 20.0).unwrap();
    (last + 1) as f64
}

#[test]
fn gate_cuts_at_decay_within_5_percent_and_abruptly() {
    for (pre, d) in [
        (0.0f64, 140.0f64),
        (8.0, 312.0),
        (50.0, 570.0),
        (0.0, 1000.0),
        (200.0, 1000.0),
    ] {
        let (l, r) = shaped_ir(
            "GATE",
            &[
                ("PreDelay", pre as f32),
                ("Decay", d as f32),
                ("Diffusion", 30.0),
            ],
            (pre + d) / 1000.0 + 0.3,
        );
        let end = end_ms(&l, &r, pre, d) - pre;
        eprintln!("GATE pre {pre} Decay {d}: effect ends {end:.1} ms after the pre-delay");
        assert!((end / d - 1.0).abs() <= 0.05, "Decay {d}: {end}");
        // abrupt: 10 ms after Decay the output is > 40 dB below the plateau, 30 ms after it > 60 dB
        // (measured above 200 Hz: below, the 10 Hz LO CUT's own settling on the burst's DC remains)
        let mut hp = Biquad::new(Coeffs::highpass(FS, 200.0, std::f64::consts::FRAC_1_SQRT_2));
        let l: Vec<f32> = l.iter().map(|&v| hp.process(v)).collect();
        let after = |t: f64| rms(&l[ms(pre + d + t)..ms(pre + d + t + 5.0)]);
        let plateau = rms(&l[ms(pre + 0.3 * d)..ms(pre + 0.7 * d)]);
        assert!(
            db(after(10.0) / plateau) < -40.0,
            "{}",
            db(after(10.0) / plateau)
        );
        assert!(
            db(after(30.0) / plateau) < -60.0,
            "{}",
            db(after(30.0) / plateau)
        );
    }
}

#[test]
fn gate_hold_is_flat_and_attack_shapes_the_onset() {
    let d = 600.0;
    let (l, r) = shaped_ir(
        "GATE",
        &[("Decay", d as f32), ("PreDelay", 0.0), ("Attack", 0.0)],
        1.0,
    );
    // hold: 50 ms windows from 10 % to 90 % stay within the droop (4 dB) +- 2 dB of texture
    let win = |x: &[f32], y: &[f32], a: f64| {
        db(rms(&x[ms(a)..ms(a + 50.0)]).hypot(rms(&y[ms(a)..ms(a + 50.0)])))
    };
    let first = win(&l, &r, 60.0);
    let mut prev = first;
    for k in 1..9 {
        let e = win(&l, &r, 60.0 + 50.0 * k as f64);
        assert!(
            e - first < 1.5 && first - e < shaped::DROOP_DB as f64 + 2.0,
            "hold {k}: {e} vs {first}"
        );
        prev = e;
    }
    eprintln!("GATE hold: {first:.1} -> {prev:.1} dB over 450 ms");
    // attack 0: full level from the first millisecond; attack 30: the first 10 ms are >= 6 dB down
    let onset = |att: f32| {
        let (l, r) = shaped_ir(
            "GATE",
            &[("Decay", d as f32), ("PreDelay", 0.0), ("Attack", att)],
            1.0,
        );
        let e = |a: f64, b: f64| rms(&l[ms(a)..ms(b)]).hypot(rms(&r[ms(a)..ms(b)]));
        (
            db(e(0.0, 10.0) / e(100.0, 300.0)),
            db(e(30.0, 60.0) / e(100.0, 300.0)),
        )
    };
    let (a0, _) = onset(0.0);
    let (a30, after30) = onset(30.0);
    eprintln!("GATE first 10 ms re hold: Attack 0 {a0:.1} dB, Attack 30 {a30:.1} dB (after rise {after30:.1})");
    assert!(a0 > -3.0, "{a0}");
    assert!(a30 < a0 - 6.0, "{a30}");
    assert!(after30 > -3.0, "risen after the attack: {after30}");
}

#[test]
fn gate_density_spread_and_level() {
    // density: more taps (both still unit energy)
    let lvl = |kv: &[(&str, f32)]| {
        let (l, r) = shaped_ir("GATE", kv, 0.6);
        rms(&l).hypot(rms(&r))
    };
    let g = db(lvl(&[("Density", 50.0)]) / lvl(&[("Density", 1.0)]));
    assert!(g.abs() < 1.5, "density keeps the level: {g}");
    // Level
    let g = db(lvl(&[("Level", 12.0)]) / lvl(&[]));
    assert!((g - 12.0).abs() < 0.01, "{g}");
    // Spread 0: identical sides on a mono input; 100: decorrelated
    let (l, r) = shaped_ir("GATE", &[("Spread", 0.0)], 0.6);
    assert_eq!(l, r);
    let (l, r) = shaped_ir("GATE", &[("Spread", 100.0)], 0.6);
    let c = corr(&l, &r);
    eprintln!("GATE Spread 100 L/R correlation {c:.3}");
    assert!(c.abs() < 0.3, "{c}");
}

// ---- RVRS ---------------------------------------------------------------------------------------

/// Envelope of an RVRS IR in 20 ms windows over [pre, pre + d), dB re the last window.
fn swell(l: &[f32], r: &[f32], pre: f64, d: f64) -> Vec<f64> {
    let w = 20.0;
    let k = (d / w) as usize;
    let e: Vec<f64> = (0..k)
        .map(|i| {
            let (a, b) = (ms(pre + i as f64 * w), ms(pre + (i + 1) as f64 * w));
            db(rms(&l[a..b]).hypot(rms(&r[a..b])))
        })
        .collect();
    let top = *e.last().unwrap();
    e.iter().map(|v| v - top).collect()
}

#[test]
fn rvrs_rises_over_decay_peaks_at_its_end_and_cuts() {
    for (pre, d) in [(30.0f64, 624.0f64), (0.0, 200.0), (100.0, 1000.0)] {
        let (l, r) = shaped_ir(
            "RVRS",
            &[
                ("PreDelay", pre as f32),
                ("Decay", d as f32),
                ("Rise", 30.0),
            ],
            (pre + d) / 1000.0 + 0.3,
        );
        let e = swell(&l, &r, pre, d);
        // rising: every 20 ms window at or below the next ones (texture +- 2.5 dB), peak in the last 10 %
        let peak_i = e
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .unwrap()
            .0;
        eprintln!(
            "RVRS pre {pre} Decay {d}: swell {:.1} dB, peak window {peak_i}/{}",
            e[0],
            e.len()
        );
        assert!(
            peak_i as f64 >= 0.85 * e.len() as f64 - 1.0,
            "peak at the end"
        );
        for i in 1..e.len() {
            assert!(
                e[i] > e[i - 1] - 2.5,
                "window {i}: {} after {}",
                e[i],
                e[i - 1]
            );
        }
        // the depth: Rise 30 -> 36 dB from start to end (first window centre is 10 ms in)
        let want = -36.0 * (1.0 - 20.0 / d);
        assert!((e[0] - want).abs() < 4.0, "depth {} vs {want}", e[0]);
        // ends at pre + Decay (+-5 %) and then it is cut
        let end = end_ms(&l, &r, pre, d) - pre;
        let plateau_end = rms(&l[ms(pre + 0.9 * d)..ms(pre + d - 3.0)]);
        let after = rms(&l[ms(pre + d + 10.0)..ms(pre + d + 15.0)]);
        eprintln!(
            "RVRS end {end:.1} ms (Decay {d}), cut {:.1} dB",
            db(after / plateau_end)
        );
        assert!(end <= d * 1.05 && end > 0.9 * d, "{end}");
        assert!(db(after / plateau_end) < -40.0);
    }
}

/// Time (ms after the pre-delay) at which the swell first comes within `x` dB of its peak.
fn within_db_of_peak(l: &[f32], r: &[f32], d: f64, x: f64) -> f64 {
    let e = swell(l, r, 0.0, d);
    let i = e.iter().position(|&v| v > -x).unwrap();
    i as f64 * 20.0 + 10.0
}

#[test]
fn rvrs_rise_sets_how_late_the_swell_arrives() {
    let d = 800.0;
    for rise in [10.0f32, 25.0, 50.0] {
        let (l, r) = shaped_ir(
            "RVRS",
            &[("PreDelay", 0.0), ("Decay", d as f32), ("Rise", rise)],
            1.2,
        );
        let t = within_db_of_peak(&l, &r, d, 10.0);
        let depth = shaped::RISE_DB_PER_UNIT as f64 * rise as f64;
        let want = d * (1.0 - 10.0 / depth);
        eprintln!("RVRS Rise {rise}: within 10 dB of the peak at {t:.0} ms (model {want:.0})");
        assert!((t - want).abs() < 0.08 * d, "{t} vs {want}");
    }
    // Rise 0: flat (no swell)
    let (l, r) = shaped_ir(
        "RVRS",
        &[("PreDelay", 0.0), ("Decay", d as f32), ("Rise", 0.0)],
        1.2,
    );
    let e = swell(&l, &r, 0.0, d);
    assert!(e.iter().all(|v| v.abs() < 3.0), "{e:?}");
}

#[test]
fn rvrs_every_event_triggers_its_own_swell_at_any_level() {
    let (pre, d) = (30.0f64, 400.0f64);
    let kv = [
        ("PreDelay", pre as f32),
        ("Decay", d as f32),
        ("Rise", 30.0),
    ];
    let mut m = make("RVRS");
    neutral(&mut *m, "RVRS");
    for &(k, v) in &kv {
        set(&mut *m, "RVRS", k, v);
    }
    let (loud, _) = hits(&mut *m, 1.5, &[(0, 1.0)]);
    // a -60 dBFS event: the same swell 60 dB down (no threshold)
    let (quiet, _) = hits(&mut *m, 1.5, &[(0, 0.001)]);
    let e: f64 = loud
        .iter()
        .zip(&quiet)
        .map(|(&a, &b)| ((a * 0.001 - b) as f64).powi(2))
        .sum::<f64>();
    assert!(
        e.sqrt() < 1e-6 * rms(&loud) * (loud.len() as f64).sqrt(),
        "linear: {e}"
    );
    // two events 250 ms apart (the second arrives during the first's swell): two swells, each ending
    // at its event + PreDelay + Decay, superimposed
    let t2 = ms(250.0);
    let (both, _) = hits(&mut *m, 1.5, &[(0, 1.0), (t2, 0.5)]);
    let mut want = loud.clone();
    for i in t2..want.len() {
        want[i] += 0.5 * loud[i - t2];
    }
    let err = both
        .iter()
        .zip(&want)
        .map(|(a, b)| (a - b).abs())
        .fold(0f32, f32::max);
    assert!(err < 1e-5, "superposition: {err}");
    let end1 = ms(pre + d);
    let end2 = t2 + ms(pre + d);
    let lvl = |a: usize| rms(&both[a..a + ms(5.0)]);
    assert!(
        lvl(end1 - ms(10.0)) > 10.0 * lvl(end1 + ms(10.0)),
        "first swell cut at its end"
    );
    assert!(
        lvl(end2 - ms(10.0)) > 100.0 * lvl(end2 + ms(10.0)),
        "second swell cut at its end"
    );
    // sustained input: continuous output (no hold-and-close of a trigger gate)
    let n = (3.0 * FS) as usize;
    let mut l = noise(n, 3);
    let mut r = noise(n, 4);
    m.reset();
    run(&mut *m, &mut l, &mut r);
    let w = ms(50.0);
    let lv: Vec<f64> = l[n / 3..].chunks(w).map(rms).collect();
    let (lo, hi) = lv
        .iter()
        .fold((f64::MAX, 0f64), |(a, b), &v| (a.min(v), b.max(v)));
    assert!(
        db(hi / lo) < 6.0,
        "sustained input: steady wet {:.1} dB",
        db(hi / lo)
    );
}

// ---- common: pre-delay, level, filters, silence, parameter changes ------------------------------

#[test]
fn pre_delay_is_exact_to_the_sample() {
    for (tok, name, max) in [
        ("VREV", "PreDelay", 120.0f32),
        ("VRM", "RevDelay", 200.0),
        ("GATE", "PreDelay", 200.0),
        ("RVRS", "PreDelay", 200.0),
    ] {
        for pre in [0.0f32, 2.0, 38.0, max] {
            let mut m = make(tok);
            neutral(&mut *m, tok);
            if tok == "GATE" {
                set(&mut *m, tok, "Attack", 0.0);
            }
            set(&mut *m, tok, name, pre);
            let (l, r) = ir(&mut *m, 0.4);
            let first = |x: &[f32]| x.iter().position(|v| v.abs() > 1e-9).unwrap();
            let onset = first(&l).min(first(&r));
            let want = ms(pre as f64);
            assert_eq!(onset, want, "{tok} {name} {pre}");
        }
    }
}

#[test]
fn level_scales_the_wet_output() {
    for tok in TOKENS {
        let render = |dbv: f32| {
            let mut m = make(tok);
            set(&mut *m, tok, "Level", dbv);
            let (l, _) = ir(&mut *m, 0.8);
            rms(&l)
        };
        for v in [12.0f32, -12.0] {
            let g = db(render(v) / render(0.0));
            assert!((g - v as f64).abs() < 0.01, "{tok} {v}: {g}");
        }
    }
}

#[test]
fn shaped_shelf_and_lo_cut() {
    for tok in ["GATE", "RVRS"] {
        let gain = |kv: &[(&str, f32)], f: f32| {
            let mut m = make(tok);
            neutral(&mut *m, tok);
            for &(k, v) in kv {
                set(&mut *m, tok, k, v);
            }
            rms(&sine_wet(&mut *m, f, 0.25, 2.0))
        };
        // HiSvGain -12 at 2 kHz: -12 dB well above, ~0 well below
        let hi =
            db(gain(&[("HiSvFreq", 2000.0), ("HiSvGain", -12.0)], 12_000.0) / gain(&[], 12_000.0));
        let lo = db(gain(&[("HiSvFreq", 2000.0), ("HiSvGain", -12.0)], 200.0) / gain(&[], 200.0));
        eprintln!("{tok} shelf 2 kHz -12 dB: 12 kHz {hi:.2} dB, 200 Hz {lo:.2} dB");
        assert!((hi + 12.0).abs() < 0.5 && lo.abs() < 0.3, "{hi} {lo}");
        // LoCut 200 Hz: -3 dB at the corner
        let c = db(gain(&[("LoCut", 200.0)], 200.0) / gain(&[], 200.0));
        assert!((c + 3.01).abs() < 0.3, "{tok} LoCut corner {c}");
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
        let g = db(rms(&l[n / 2..]) / rin);
        eprintln!("{tok}: wet/dry RMS at defaults {g:.1} dB");
        assert!((-20.0..=3.0).contains(&g), "{tok}: {g} dB");
    }
}

#[test]
fn silence_tails_reach_exact_zero() {
    for tok in TOKENS {
        let mut m = make(tok);
        // the longest Decay of the type, at most 5 s (VRM 20 s would need ~2 min to reach 1e-18)
        let p = spec(tok).params[1];
        let longest = p.value(p.range().1);
        set(
            &mut *m,
            tok,
            "Decay",
            if tok == "VRM" { 5.0 } else { longest },
        );
        let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        l[0] = 1.0;
        r[3] = -0.5;
        m.process(&mut l, &mut r);
        let blocks = (90.0 * FS) as usize / BLOCK;
        let mut last_nonzero = 0;
        for b in 0..blocks {
            let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
            m.process(&mut l, &mut r);
            for &v in l.iter().chain(r.iter()) {
                assert!(v.is_finite());
                assert!(v == 0.0 || v.abs() >= f32::MIN_POSITIVE, "{tok}: subnormal");
                if v != 0.0 {
                    last_nonzero = b;
                }
            }
        }
        let t = last_nonzero as f64 * BLOCK as f64 / FS;
        eprintln!("{tok}: output exactly zero after {t:.2} s (longest Decay)");
        assert!(t < 85.0, "{tok}: still ringing at {t} s");
    }
}

#[test]
fn shaped_parameter_changes_are_click_free() {
    // a 200 Hz sine through GATE / RVRS; every 200 ms Decay, PreDelay and Density / Rise jump together
    // (a tap-set crossfade): no step in the crossfade window beyond the harness click bound (the steady
    // signals' largest steps before and after plus the slope of a crossfade between them)
    let period = 150; // blocks
    for (tok, k3) in [("GATE", "Density"), ("RVRS", "Rise")] {
        let mut m = make(tok);
        neutral(&mut *m, tok);
        m.reset();
        let n = (4.0 * FS) as usize;
        let mut l: Vec<f32> = (0..n)
            .map(|i| 0.25 * (std::f32::consts::TAU * 200.0 * i as f32 / FS as f32).sin())
            .collect();
        let mut r = l.clone();
        let mut jumps = Vec::new();
        for (b, (a, c)) in l.chunks_mut(BLOCK).zip(r.chunks_mut(BLOCK)).enumerate() {
            if b >= 2 * period && b % period == 0 && (b + period) * BLOCK < n {
                let k = (b / period) % 3;
                set(&mut *m, tok, "Decay", [300.0, 900.0, 500.0][k]);
                set(&mut *m, tok, "PreDelay", [10.0, 150.0, 60.0][k]);
                set(&mut *m, tok, k3, [5.0, 25.0, 15.0][k]);
                jumps.push(b * BLOCK);
            }
            m.process(a, c);
        }
        let window = ms(1000.0 * shaped::XFADE_S as f64) + BLOCK;
        let steady = ms(50.0);
        let fade = ms(2.5);
        for &at in &jumps {
            let e = click_excess(&l, at, steady, fade, window);
            assert!(e <= 0.0, "{tok}: click at {at}: {e}");
        }
        eprintln!("{tok}: {} tap-set crossfades, no click", jumps.len());
    }
}

// ---- arena --------------------------------------------------------------------------------------

#[test]
fn arena_need_fits_the_x041b_slot_arena() {
    let biggest_x041b = reverb::TOKENS
        .iter()
        .map(|t| make(t).arena_len())
        .max()
        .unwrap();
    for tok in TOKENS {
        let n = make(tok).arena_len();
        eprintln!(
            "{tok}: {n} samples ({:.2} MB) of arena at 48 kHz",
            n as f64 * 4.0 / 1e6
        );
        assert!(n > 0 && n <= biggest_x041b, "{tok}: {n} vs {biggest_x041b}");
    }
}

#[test]
fn rack_switch_hall_to_gate_and_vrm_starts_from_a_clean_arena() {
    for other in ["GATE", "VRM", "RVRS"] {
        let (hall, t) = (spec("HALL").number, spec(other).number);
        let rack = light_rack(hall, t);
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
        select(t);
        let mut y = Vec::new();
        for _ in 0..40 {
            block(0.0, &mut y);
        }
        assert_eq!(rack.current_type(0), Some(t));
        assert!(
            y[30 * BLOCK..].iter().all(|&v| v == 0.0),
            "{other} must start from silence: {}",
            peak(&y[30 * BLOCK..])
        );
    }
}
