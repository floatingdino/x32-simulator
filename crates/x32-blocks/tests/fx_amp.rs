//! Family F12 (X041l) amp and tube through the registry: the generic FX harness for AMP, AMP2,
//! DRV and DRV2; aliasing of a 5 kHz sine at full drive (4x oversampling + ADAA); DRV Even / Odd
//! harmonic parity; gain staging at the defaults; Level / Gain monotonic; the AMP cabinet's
//! band-limiting shape and cross-fade; latency (from the registry) equal to the measured impulse
//! delay; dual halves equal to the stereo model per channel. Design-level tests (schema positions,
//! antiderivatives, curve parity, cabinet minimum phase): `src/models/amp/`.

use core::f64::consts::PI;
use x32_blocks::fx::harness::{check_type, CountingAlloc, Noise, TypeCase};
use x32_blocks::fx::{FxModel, Registry, TypeSpec};
use x32_blocks::models::amp::guitar::{self, cab_coeffs};
use x32_blocks::models::amp::tube;

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

const FS: f64 = 48_000.0;

// ---- generic harness ---------------------------------------------------------------------------

#[test]
fn amp_generic() {
    check_type(&TypeCase::new("AMP"));
}

#[test]
fn amp2_generic() {
    check_type(&TypeCase::new("AMP2"));
}

#[test]
fn drv_generic() {
    check_type(&TypeCase::new("DRV"));
}

#[test]
fn drv2_generic() {
    check_type(&TypeCase::new("DRV2"));
}

// ---- helpers -----------------------------------------------------------------------------------

fn number(token: &str) -> u16 {
    TypeSpec::by_token(token).unwrap().number
}

fn build(token: &str, set: &[(u16, f32)]) -> Box<dyn FxModel> {
    let mut m = Registry::build_stereo(number(token), FS, 64);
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
        .map(|i| (amp * (2.0 * PI * f * i as f64 / FS).sin()) as f32)
        .collect()
}

fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
}

fn lin_db(x: f64) -> f64 {
    20.0 * x.max(1e-30).log10()
}

/// In-place radix-2 FFT (tests only).
fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let w = -2.0 * PI / len as f64;
        for s in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let (c, si) = ((w * k as f64).cos(), (w * k as f64).sin());
                let (a, b) = (s + k, s + k + len / 2);
                let tr = re[b] * c - im[b] * si;
                let ti = re[b] * si + im[b] * c;
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
            }
        }
        len <<= 1;
    }
}

const N_FFT: usize = 65_536;

/// Amplitude spectrum (bins 0..=N/2, rectangular window: use bin-exact tones).
fn spectrum(x: &[f32]) -> Vec<f64> {
    let n = x.len();
    let mut re: Vec<f64> = x.iter().map(|&v| v as f64).collect();
    let mut im = vec![0.0; n];
    fft(&mut re, &mut im);
    (0..=n / 2)
        .map(|k| 2.0 * re[k].hypot(im[k]) / n as f64)
        .collect()
}

/// A bin-exact tone (bin `k0` of an `N_FFT` FFT) through `m` (0.5 s settling), left spectrum.
fn tone_spectrum(m: &mut dyn FxModel, k0: usize, amp: f64) -> Vec<f64> {
    let f0 = k0 as f64 * FS / N_FFT as f64;
    let warm = 24_000;
    let mut l = sine(f0, amp, warm + N_FFT);
    let mut r = l.clone();
    render(m, &mut l, &mut r);
    assert!(l.iter().chain(&r).all(|v| v.is_finite()));
    spectrum(&l[warm..])
}

/// Worst non-harmonic component in 1..20 kHz (bins), relative to the fundamental (dBc), and where.
/// With an odd `k0` every harmonic and every alias `n f0 mod fs` lands on its own bin.
fn worst_alias_dbc(spec: &[f64], k0: usize) -> (f64, f64) {
    let fund = spec[k0];
    let top = (20_000.0 / FS * N_FFT as f64) as usize;
    let mut worst: f64 = 0.0;
    let mut at = 0;
    for (b, &v) in spec.iter().enumerate().take(top + 1).skip(2) {
        if b % k0 == 0 {
            continue;
        }
        if v > worst {
            worst = v;
            at = b;
        }
    }
    (lin_db(worst / fund), at as f64 * FS / N_FFT as f64)
}

/// Level of harmonic `h` relative to the fundamental (dBc).
fn harmonic_dbc(spec: &[f64], k0: usize, h: usize) -> f64 {
    lin_db(spec[h * k0] / spec[k0])
}

/// Bin 6827 of 65536 at 48 kHz: 5000.24 Hz (odd bin).
const K_5K: usize = 6827;

// ---- aliasing ------------------------------------------------------------------------------------

#[test]
fn amp_aliasing_below_minus_80_dbc_at_5khz_full_drive() {
    let mut fails = Vec::new();
    for cab in [1.0, 0.0] {
        for (pre, drive) in [(10.0, 10.0), (10.0, 5.0), (5.0, 10.0)] {
            let mut m = build(
                "AMP",
                &[
                    (guitar::pos::PREAMP, pre),
                    (guitar::pos::DRIVE, drive),
                    (guitar::pos::CABINET, cab),
                ],
            );
            let spec = tone_spectrum(m.as_mut(), K_5K, 0.5);
            let (dbc, at) = worst_alias_dbc(&spec, K_5K);
            let h3 = harmonic_dbc(&spec, K_5K, 3);
            eprintln!("AMP cab {cab} pre {pre} drive {drive}: worst alias {dbc:.1} dBc at {at:.0} Hz, H3 {h3:.1} dBc");
            if dbc >= -80.0 {
                fails.push((cab, pre, drive, dbc, at));
            }
        }
    }
    assert!(fails.is_empty(), "{fails:?}");
}

#[test]
fn drv_aliasing_below_minus_80_dbc_at_5khz_full_drive() {
    use tube::pos::*;
    let mut fails = Vec::new();
    for (even, odd) in [(50.0, 50.0), (0.0, 50.0), (50.0, 0.0), (0.0, 0.0)] {
        let mut m = build(
            "DRV",
            &[
                (DRIVE, 100.0),
                (EVEN, even),
                (ODD, odd),
                (GAIN, 0.0),
                (HI_CUT, 20_000.0),
            ],
        );
        let spec = tone_spectrum(m.as_mut(), K_5K, 0.5);
        let (dbc, at) = worst_alias_dbc(&spec, K_5K);
        let (h2, h3) = (harmonic_dbc(&spec, K_5K, 2), harmonic_dbc(&spec, K_5K, 3));
        eprintln!("DRV even {even} odd {odd}: worst alias {dbc:.1} dBc at {at:.0} Hz, H2 {h2:.1}, H3 {h3:.1} dBc");
        if dbc >= -80.0 {
            fails.push((even, odd, dbc, at));
        }
    }
    assert!(fails.is_empty(), "{fails:?}");
}

// ---- DRV even / odd ------------------------------------------------------------------------------

/// Bin 1365: 999.76 Hz.
const K_1K: usize = 1365;

fn drv_spec(drive: f32, even: f32, odd: f32) -> Vec<f64> {
    use tube::pos::*;
    let mut m = build(
        "DRV",
        &[(DRIVE, drive), (EVEN, even), (ODD, odd), (GAIN, 0.0)],
    );
    tone_spectrum(m.as_mut(), K_1K, 0.25)
}

#[test]
fn drv_even_and_odd_control_harmonic_parity() {
    let even_db = |s: &[f64]| harmonic_dbc(s, K_1K, 2).max(harmonic_dbc(s, K_1K, 4));
    let odd_db = |s: &[f64]| harmonic_dbc(s, K_1K, 3).max(harmonic_dbc(s, K_1K, 5));
    let report = |name: &str, s: &[f64]| {
        eprintln!(
            "{name}: H2 {:.1} H3 {:.1} H4 {:.1} H5 {:.1} dBc",
            harmonic_dbc(s, K_1K, 2),
            harmonic_dbc(s, K_1K, 3),
            harmonic_dbc(s, K_1K, 4),
            harmonic_dbc(s, K_1K, 5)
        );
    };
    // Even = 0: no even harmonics at all, whatever Odd and Drive do
    for (drive, odd) in [(60.0, 0.0), (60.0, 50.0), (100.0, 25.0)] {
        let s = drv_spec(drive, 0.0, odd);
        report(&format!("drive {drive} even 0 odd {odd}"), &s);
        assert!(even_db(&s) < -100.0, "even harmonics with Even = 0");
        assert!(odd_db(&s) > -80.0, "the stage must still distort");
    }
    // Even raises the even harmonics monotonically, Odd the odd ones
    let mut last = f64::NEG_INFINITY;
    for even in [0.0, 10.0, 25.0, 50.0] {
        let s = drv_spec(60.0, even, 20.0);
        report(&format!("drive 60 even {even} odd 20"), &s);
        let e = harmonic_dbc(&s, K_1K, 2);
        assert!(e > last + 3.0, "H2 must rise with Even: {last} -> {e}");
        last = e;
    }
    assert!(last > -40.0, "Even 50 %: H2 {last} dBc");
    let mut last = f64::NEG_INFINITY;
    for odd in [0.0, 10.0, 25.0, 50.0] {
        let s = drv_spec(60.0, 0.0, odd);
        let o = harmonic_dbc(&s, K_1K, 3);
        assert!(o > last + 2.0, "H3 must rise with Odd: {last} -> {o}");
        last = o;
    }
    // balance: even-heavy vs odd-heavy settings swap which family dominates
    let e_heavy = drv_spec(60.0, 50.0, 0.0);
    let o_heavy = drv_spec(60.0, 0.0, 50.0);
    assert!(even_db(&e_heavy) > odd_db(&e_heavy) + 6.0);
    assert!(odd_db(&o_heavy) > even_db(&o_heavy) + 60.0);
}

#[test]
fn drive_increases_distortion() {
    let thd = |s: &[f64], k0: usize| {
        let h: f64 = (2..=9).map(|h| s[h * k0].powi(2)).sum();
        10.0 * (h / s[k0].powi(2)).log10()
    };
    let (lo, hi) = (drv_spec(0.0, 20.0, 28.0), drv_spec(100.0, 20.0, 28.0));
    let (t_lo, t_hi) = (thd(&lo, K_1K), thd(&hi, K_1K));
    eprintln!("DRV THD drive 0 {t_lo:.1} dB, drive 100 {t_hi:.1} dB");
    assert!(t_hi > t_lo + 10.0);
    let amp_thd = |pre: f32| {
        let mut m = build(
            "AMP",
            &[
                (guitar::pos::PREAMP, pre),
                (guitar::pos::DRIVE, 0.0),
                (guitar::pos::CABINET, 0.0),
            ],
        );
        thd(&tone_spectrum(m.as_mut(), 301, 0.1), 301)
    };
    let (a_lo, a_hi) = (amp_thd(0.0), amp_thd(10.0));
    eprintln!("AMP THD preamp 0 {a_lo:.1} dB, preamp 10 {a_hi:.1} dB");
    assert!(a_hi > a_lo + 10.0);
}

// ---- gain staging and level ----------------------------------------------------------------------

/// Output / input RMS (dB) of `x` (both channels) through `m`, skipping the first 0.25 s.
fn level_db(m: &mut dyn FxModel, x: &[f32]) -> f64 {
    let mut l = x.to_vec();
    let mut r = x.to_vec();
    render(m, &mut l, &mut r);
    let s = 12_000;
    lin_db(rms(&l[s..]) / rms(&x[s..]))
}

#[test]
fn drv_defaults_are_unity_for_small_signals() {
    let x = sine(1_000.0, 10f64.powf(-30.0 / 20.0), 48_000);
    let g = level_db(build("DRV", &[]).as_mut(), &x);
    eprintln!("DRV defaults, 1 kHz -30 dBFS: {g:.2} dB");
    assert!(g.abs() < 0.5, "{g}");
    // and with Drive 0, Gain 0, flat shelves, at any Odd / Even setting
    for (even, odd) in [(0.0, 0.0), (50.0, 50.0)] {
        use tube::pos::*;
        let mut m = build(
            "DRV",
            &[(DRIVE, 0.0), (GAIN, 0.0), (EVEN, even), (ODD, odd)],
        );
        let g = level_db(m.as_mut(), &x);
        assert!(g.abs() < 0.3, "even {even} odd {odd}: {g}");
    }
}

#[test]
fn amp_defaults_stay_near_the_input_level() {
    let mut n = Noise::new(7);
    // guitar-like: band-limited noise at about -20 dBFS RMS
    let mut x = vec![0.0f32; 48_000];
    n.fill(&mut x, 0.17);
    let mut lp = 0.0f32;
    for v in &mut x {
        lp += 0.2 * (*v - lp);
        *v = lp * 2.0;
    }
    let in_db = lin_db(rms(&x));
    let g = level_db(build("AMP", &[]).as_mut(), &x);
    eprintln!("AMP defaults: input {in_db:.1} dBFS RMS, gain {g:.1} dB");
    assert!(g.abs() < 6.0, "{g}");
    let s = sine(440.0, 0.1, 48_000);
    let g = level_db(build("AMP", &[]).as_mut(), &s);
    eprintln!("AMP defaults, 440 Hz -20 dBFS: {g:.1} dB");
    assert!(g.abs() < 6.0, "{g}");
}

#[test]
fn level_and_gain_are_monotonic() {
    let x = sine(440.0, 0.1, 24_000);
    let mut last = f64::NEG_INFINITY;
    for lv in 0..=10 {
        let g = level_db(
            build("AMP", &[(guitar::pos::LEVEL, lv as f32)]).as_mut(),
            &x,
        );
        assert!(g > last + 0.5, "AMP Level {lv}: {last} -> {g}");
        last = g;
        if lv == 0 {
            assert!(g < -200.0, "Level 0 mutes: {g}");
        }
    }
    let x = sine(1_000.0, 0.01, 24_000);
    let mut gains = Vec::new();
    for gdb in [-12.0, -6.0, 0.0, 6.0, 12.0] {
        gains.push(level_db(
            build("DRV", &[(tube::pos::GAIN, gdb)]).as_mut(),
            &x,
        ));
    }
    for w in gains.windows(2) {
        assert!((w[1] - w[0] - 6.0).abs() < 0.2, "{gains:?}");
    }
}

#[test]
fn drv_shelves_and_cuts_shape_the_response() {
    use tube::pos::*;
    let small = |f: f64, set: &[(u16, f32)]| {
        let mut all = vec![(DRIVE, 0.0), (GAIN, 0.0), (EVEN, 0.0), (ODD, 0.0)];
        all.extend_from_slice(set);
        let x = sine(f, 0.01, 24_000);
        level_db(build("DRV", &all).as_mut(), &x)
    };
    // shelves: +-12 dB well inside their band
    assert!((small(30.0, &[(LO_CUT, 20.0), (LO_GAIN, 12.0), (LO_FREQ, 400.0)]) - 12.0).abs() < 1.5);
    assert!((small(9_000.0, &[(HI_GAIN, -12.0), (HI_FREQ, 1_000.0)]) + 12.0).abs() < 1.0);
    // cuts: -3 dB at the corner, steep below / above
    assert!((small(200.0, &[(LO_CUT, 200.0)]) + 3.0).abs() < 0.5);
    assert!(small(50.0, &[(LO_CUT, 200.0)]) < -20.0);
    assert!((small(4_000.0, &[(HI_CUT, 4_000.0)]) + 3.0).abs() < 0.5);
    assert!(small(16_000.0, &[(HI_CUT, 4_000.0)]) < -15.0);
}

// ---- cabinet -------------------------------------------------------------------------------------

/// Cabinet magnitude (dB) at `f`.
fn cab_db(f: f64) -> f64 {
    cab_coeffs(FS).iter().map(|c| c.magnitude_db(FS, f)).sum()
}

#[test]
fn cabinet_band_limits_about_80_hz_to_5_khz() {
    // reference: the passband peak
    let peak = (1..400)
        .map(|i| cab_db(50.0 * 1.02f64.powi(i)))
        .fold(f64::NEG_INFINITY, f64::max);
    let edge = |lo: f64, hi: f64, rising: bool| {
        // the -6 dB-below-peak crossing between lo and hi (log scan)
        let mut f = lo;
        while f < hi {
            let a = cab_db(f) - peak;
            let b = cab_db(f * 1.01) - peak;
            if (rising && a < -6.0 && b >= -6.0) || (!rising && a >= -6.0 && b < -6.0) {
                return f;
            }
            f *= 1.01;
        }
        panic!("no edge in {lo}..{hi}");
    };
    let (lo, hi) = (edge(20.0, 500.0, true), edge(1_000.0, 15_000.0, false));
    eprintln!("cabinet: peak {peak:.1} dB, -6 dB edges {lo:.0} Hz .. {hi:.0} Hz");
    assert!((55.0..=120.0).contains(&lo), "{lo}");
    assert!((3_500.0..=7_000.0).contains(&hi), "{hi}");
    assert!(cab_db(12_000.0) - peak < -25.0);
    assert!(cab_db(30.0) - peak < -12.0);
}

#[test]
fn cabinet_on_removes_fizz_and_cross_fades() {
    let noise = |n: usize| {
        let mut x = vec![0.0f32; n];
        Noise::new(3).fill(&mut x, 0.2);
        x
    };
    // energy above 8 kHz relative to 0.5..2 kHz (single-pole crude bands via FFT)
    let hf_share = |y: &[f32]| {
        let s = spectrum(&y[y.len() - N_FFT..]);
        let band = |a: f64, b: f64| -> f64 {
            let (ka, kb) = (
                (a / FS * N_FFT as f64) as usize,
                (b / FS * N_FFT as f64) as usize,
            );
            s[ka..kb].iter().map(|v| v * v).sum()
        };
        10.0 * (band(8_000.0, 20_000.0) / band(500.0, 2_000.0)).log10()
    };
    let run = |cab: f32| {
        let mut m = build(
            "AMP",
            &[(guitar::pos::PREAMP, 8.0), (guitar::pos::CABINET, cab)],
        );
        let x = noise(N_FFT + 12_000);
        let mut l = x.clone();
        let mut r = x;
        render(m.as_mut(), &mut l, &mut r);
        hf_share(&l)
    };
    let (on, off) = (run(1.0), run(0.0));
    eprintln!("HF share: cab on {on:.1} dB, off {off:.1} dB");
    assert!(on < off - 20.0);

    // switching the cabinet mid-stream cross-fades: no sample-to-sample step beyond the signal's own
    let mut m = build("AMP", &[(guitar::pos::PREAMP, 3.0)]);
    let x = sine(220.0, 0.2, 48_000);
    let (mut l, mut r) = (x.clone(), x.clone());
    let half = 24_000;
    render(m.as_mut(), &mut l[..half], &mut r[..half]);
    m.set_param(guitar::pos::CABINET, 0.0);
    m.commit();
    render(m.as_mut(), &mut l[half..], &mut r[half..]);
    let step = |a: &[f32]| {
        a.windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max)
    };
    let steady = step(&l[half - 4_000..half]).max(step(&l[l.len() - 4_000..]));
    let sw = step(&l[half - 64..half + 2_000]);
    assert!(
        sw <= steady * 1.1 + 1e-4,
        "switch step {sw} vs steady {steady}"
    );
}

// ---- latency -------------------------------------------------------------------------------------

#[test]
fn latency_from_the_registry_matches_the_impulse_delay() {
    // the impulse peaks at the latency plus the (minimum-phase) group delay of the band limits
    for (token, slack, set) in [
        (
            "AMP",
            6,
            &[
                (guitar::pos::PREAMP, 0.0),
                (guitar::pos::DRIVE, 0.0),
                (guitar::pos::CABINET, 0.0),
            ][..],
        ),
        (
            "DRV",
            1,
            &[
                (tube::pos::DRIVE, 0.0),
                (tube::pos::EVEN, 0.0),
                (tube::pos::ODD, 0.0),
            ][..],
        ),
    ] {
        let lat = Registry::max_latency(number(token), FS, 64);
        let mut m = build(token, set);
        assert_eq!(m.latency(), lat);
        let n = 512;
        let mut l = vec![0.0f32; n];
        l[0] = 0.01;
        let mut r = l.clone();
        render(m.as_mut(), &mut l, &mut r);
        let peak = l
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .unwrap()
            .0;
        eprintln!("{token}: registry latency {lat}, impulse peak at {peak}");
        assert!(
            (lat..=lat + slack).contains(&peak),
            "{token}: {peak} vs {lat}"
        );
    }
}

// ---- dual halves -----------------------------------------------------------------------------------

#[test]
fn dual_halves_equal_the_stereo_model_per_channel() {
    for (stereo, dual, n, set) in [
        (
            "AMP",
            "AMP2",
            9u16,
            &[(guitar::pos::PREAMP, 7.0), (guitar::pos::HIGH, 8.0)][..],
        ),
        (
            "DRV",
            "DRV2",
            10u16,
            &[(tube::pos::DRIVE, 70.0), (tube::pos::EVEN, 35.0)][..],
        ),
    ] {
        let spec = TypeSpec::by_token(stereo).unwrap();
        let mut all: Vec<(u16, f32)> = (0..n).map(|p| (p, spec.default(p))).collect();
        all.extend_from_slice(set);
        let mut s = build(stereo, &all);
        // both halves with the stereo type's settings
        let both: Vec<(u16, f32)> = all
            .iter()
            .flat_map(|&(p, v)| [(p, v), (p + n, v)])
            .collect();
        let mut d = build(dual, &both);
        let mut half = Registry::build_half(number(dual), FS, 64);
        for &(p, v) in &all {
            half.set_param(p, v);
        }
        half.commit();
        half.reset();
        let mut x = vec![0.0f32; 9_600];
        Noise::new(11).fill(&mut x, 0.3);
        let y = sine(330.0, 0.3, x.len());
        let (mut sl, mut sr) = (x.clone(), y.clone());
        let (mut dl, mut dr) = (x.clone(), y.clone());
        let mut hm = x.clone();
        render(s.as_mut(), &mut sl, &mut sr);
        render(d.as_mut(), &mut dl, &mut dr);
        for c in hm.chunks_mut(64) {
            half.process_mono(c);
        }
        assert_eq!(sl, dl, "{dual} A");
        assert_eq!(sr, dr, "{dual} B");
        assert_eq!(sl, hm, "{dual} half process_mono");
    }
}
