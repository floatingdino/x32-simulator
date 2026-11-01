//! Family F11 (X041k) enhancers and stereo tools through the registry: the generic FX harness for
//! ENH, ENH2, EXC, EXC2, IMG, EDI and SON, plus the type-specific checks of models.md 9: SOLO
//! outputs only the added signal; enhancer band gains (phase-exact against the dry path); exciter
//! harmonics above TUNE only, TIMBRE -50 / +50 = odd / even harmonics, no aliasing; imager M/S
//! balance, pans, side shelf and mono compatibility; Edison spread / LMF spread / centre
//! distance, ST <-> M/S modes invertible; Sound Maxer contours and low-band delay through the
//! audio path; latency from the registry.

use x32_blocks::fx::harness::{check_type, CountingAlloc, Noise, TypeCase};
use x32_blocks::fx::{FxModel, Registry, TypeSpec};
use x32_blocks::models::enhance::{self, enhancer, maxer, OS_LATENCY};
use x32_dsp::biquad::Coeffs;

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

const FS: f64 = 48_000.0;
const PI2: f64 = 2.0 * core::f64::consts::PI;

// ---- generic harness ---------------------------------------------------------------------------

#[test]
fn enh_generic() {
    check_type(&TypeCase::new("ENH").neutral(&[(2, 0.0), (4, 0.0), (6, 0.0)]));
}

#[test]
fn enh2_generic() {
    check_type(&TypeCase::new("ENH2").neutral(&[
        (1, 0.0),
        (3, 0.0),
        (5, 0.0),
        (9, 0.0),
        (11, 0.0),
        (13, 0.0),
    ]));
}

#[test]
fn exc_generic() {
    check_type(&TypeCase::new("EXC").neutral(&[(5, 0.0)]));
}

#[test]
fn exc2_generic() {
    check_type(&TypeCase::new("EXC2").neutral(&[(5, 0.0), (12, 0.0)]));
}

#[test]
fn img_generic() {
    check_type(&TypeCase::new("IMG").neutral(&[]));
}

#[test]
fn edi_generic() {
    check_type(&TypeCase::new("EDI").neutral(&[(0, 0.0)]));
}

#[test]
fn son_generic() {
    check_type(&TypeCase::new("SON").neutral(&[(0, 0.0), (4, 0.0)]));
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
        .map(|i| (amp * (PI2 * f * i as f64 / FS).sin()) as f32)
        .collect()
}

/// Complex single-bin DFT of the last whole periods of `y` at `f` (amplitude units).
fn bin(y: &[f32], f: f64) -> (f64, f64) {
    // whole periods of the second half (filter transients have decayed)
    let per = FS / f;
    let n = ((y.len() as f64 / 2.0 / per).floor() * per).round() as usize;
    let off = y.len() - n;
    let (mut re, mut im) = (0.0, 0.0);
    for (i, &v) in y[off..].iter().enumerate() {
        let w = PI2 * f * (i + off) as f64 / FS;
        re += v as f64 * w.cos();
        im += v as f64 * w.sin();
    }
    (2.0 * re / n as f64, 2.0 * im / n as f64)
}

fn amp(y: &[f32], f: f64) -> f64 {
    let (re, im) = bin(y, f);
    re.hypot(im)
}

fn db(x: f64) -> f64 {
    20.0 * x.max(1e-30).log10()
}

/// Amplitude spectrum line at DFT bin `k` of `y` (length N, rectangular window).
fn line(y: &[f32], k: usize) -> f64 {
    let n = y.len();
    let (mut re, mut im) = (0.0, 0.0);
    for (i, &v) in y.iter().enumerate() {
        let w = PI2 * (k * i % n) as f64 / n as f64;
        re += v as f64 * w.cos();
        im += v as f64 * w.sin();
    }
    2.0 * re.hypot(im) / n as f64
}

fn stereo_noise(n: usize, seed: u64) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
    let mut rng = Noise::new(seed);
    rng.fill(&mut l, 0.4);
    rng.fill(&mut r, 0.4);
    (l, r)
}

// ---- latency ---------------------------------------------------------------------------------------

#[test]
fn latency_comes_from_the_registry_and_bypass_is_zero_latency() {
    for tok in ["ENH", "ENH2", "EXC", "EXC2"] {
        let t = TypeSpec::by_token(tok).unwrap().number;
        let lat = Registry::max_latency(t, FS, 64);
        assert_eq!(lat, OS_LATENCY, "{tok}");
        // the dry signal of a running processor is delayed by exactly `latency()`
        let m = &mut *build(tok, &[]);
        assert_eq!(m.latency(), lat, "{tok}");
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        l[10] = 1.0;
        r[10] = 1.0;
        render(m, &mut l, &mut r);
        let peak = (0..256)
            .max_by(|&a, &b| l[a].abs().total_cmp(&l[b].abs()))
            .unwrap();
        assert_eq!(peak, 10 + lat, "{tok}");
    }
    for tok in ["IMG", "EDI", "SON"] {
        let t = TypeSpec::by_token(tok).unwrap().number;
        assert_eq!(Registry::max_latency(t, FS, 64), 0, "{tok}");
    }
    let m = build("EXC", &[(5, 0.0)]);
    assert_eq!(m.latency(), 0, "bypassed exciter");
}

// ---- ENH / ENH2 ------------------------------------------------------------------------------

/// Small-signal gain of an `ENH` setting at `f` (left channel, identical stereo input).
fn enh_gain(set: &[(u16, f32)], f: f64) -> (f64, f64) {
    let mut m = build("ENH", set);
    let x = sine(f, 0.01, 24_000);
    let (mut l, mut r) = (x.clone(), x.clone());
    render(&mut *m, &mut l, &mut r);
    let (yr, yi) = bin(&l, f);
    // phase relative to the input delayed by the reported latency
    let w = PI2 * f * OS_LATENCY as f64 / FS;
    let (xr, xi) = bin(&x, f);
    let (dr, di) = (xr * w.cos() + xi * w.sin(), xi * w.cos() - xr * w.sin());
    let den = dr * dr + di * di;
    ((yr * dr + yi * di) / den, (yi * dr - yr * di) / den)
}

#[test]
fn enhancer_band_gains_sum_phase_exactly_with_the_dry_path() {
    let fs4 = 4.0 * FS;
    let (fb, q, fh) = enhancer::band_map(20.0, 25.0, 30.0);
    let zero = [(2u16, 0.0f32), (4, 0.0), (6, 0.0)];
    let cases: [(u16, Coeffs, usize, [f64; 3]); 3] = [
        (
            2,
            Coeffs::lowpass(fs4, fb, enhance::Q_BW),
            0,
            [fb * 0.5, fb, fb * 2.0],
        ),
        (
            4,
            Coeffs::bandpass(fs4, enhancer::MID_HZ, q),
            1,
            [500.0, 1000.0, 2000.0],
        ),
        (
            6,
            Coeffs::highpass(fs4, fh, enhance::Q_BW),
            2,
            [fh * 0.5, fh, fh * 1.5],
        ),
    ];
    for (p, band, k, freqs) in cases {
        for g in [50.0f32, 100.0] {
            let mut set = zero.to_vec();
            set.extend([(3, 20.0), (5, 25.0), (7, 30.0), (p, g)]);
            for f in freqs {
                let h = band.response(fs4, f);
                let s = g as f64 * 0.01 * enhancer::ENH_LIN[k];
                let want = (1.0 + s * h.re).hypot(s * h.im);
                let (gr, gi) = enh_gain(&set, f);
                let got = gr.hypot(gi);
                assert!(
                    (db(got) - db(want)).abs() < 0.05,
                    "band {k} gain {g} at {f:.0} Hz: {:.3} dB, want {:.3} dB",
                    db(got),
                    db(want)
                );
            }
        }
    }
}

#[test]
fn enhancer_solo_outputs_only_the_added_signal() {
    for (tok, solo) in [("ENH", 8u16), ("ENH2", 7)] {
        let (x, xr) = stereo_noise(4096, 3);
        let mut a = build(tok, &[]);
        let mut b = build(tok, &[(solo, 1.0)]);
        let (mut l1, mut r1) = (x.clone(), xr.clone());
        let (mut l2, mut r2) = (x.clone(), xr.clone());
        render(&mut *a, &mut l1, &mut r1);
        render(&mut *b, &mut l2, &mut r2);
        for i in 1024..4096 {
            let added = l1[i] - x[i - OS_LATENCY];
            assert!(
                (l2[i] - added).abs() < 1e-5,
                "{tok} at {i}: {} vs {added}",
                l2[i]
            );
        }
        assert!(
            l2.iter().map(|v| v * v).sum::<f32>() > 0.01,
            "{tok} adds something"
        );
    }
}

#[test]
fn enhancer_spread_scales_the_side_of_the_enhancement() {
    let side = |spread: f32| {
        let (mut l, mut r) = stereo_noise(8192, 5);
        let mut m = build("ENH", &[(1, spread), (8, 1.0)]);
        render(&mut *m, &mut l, &mut r);
        let s: f64 = l
            .iter()
            .zip(&r)
            .map(|(a, b)| ((a - b) as f64 * 0.5).powi(2))
            .sum();
        let mid: f64 = l
            .iter()
            .zip(&r)
            .map(|(a, b)| ((a + b) as f64 * 0.5).powi(2))
            .sum();
        (s.sqrt(), mid.sqrt())
    };
    let (s0, m0) = side(0.0);
    let (s1, m1) = side(100.0);
    assert!((s1 / s0 - 2.0).abs() < 1e-3, "{}", s1 / s0);
    assert!((m1 / m0 - 1.0).abs() < 1e-4);
    // a mono source stays mono
    let mut m = build("ENH", &[(1, 100.0), (2, 100.0), (6, 100.0)]);
    let x = sine(3000.0, 0.5, 4096);
    let (mut l, mut r) = (x.clone(), x.clone());
    render(&mut *m, &mut l, &mut r);
    assert_eq!(l, r);
}

#[test]
fn enhancer_turns_on_without_a_click() {
    let mut m = build("ENH", &[(2, 0.0), (4, 0.0), (6, 0.0)]);
    let x = sine(100.0, 0.5, 48_000);
    let (mut l, mut r) = (x.clone(), x.clone());
    let steady = x
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max);
    for (k, (a, b)) in l.chunks_mut(64).zip(r.chunks_mut(64)).enumerate() {
        if k == 100 {
            m.set_param(2, 60.0);
            m.commit();
        }
        if k == 400 {
            m.set_param(2, 0.0);
            m.commit();
        }
        m.process(a, b);
    }
    let step = |y: &[f32]| {
        y.windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max)
    };
    // the steady enhanced signal (blocks 200..399) has its own, larger slope
    let steady = steady.max(step(&l[200 * 64..400 * 64]));
    let worst = step(&l);
    assert!(worst < 1.5 * steady, "{worst} vs {steady}");
    assert_eq!(m.latency(), 0, "faded back to the bypass");
}

// ---- EXC / EXC2 ----------------------------------------------------------------------------------

const EXC_SOLO_WET: [(u16, f32); 4] = [(2, 0.0), (5, 100.0), (6, 1.0), (4, 50.0)];

#[test]
fn exciter_harmonics_live_above_the_tune_frequency() {
    let tune = 3000.0f32;
    // a tone two octaves below TUNE barely reaches the output
    let mut set = EXC_SOLO_WET.to_vec();
    set.extend([(0, tune), (3, 0.0)]);
    let mut m = build("EXC", &set);
    let x = sine(750.0, 0.5, 16_384);
    let (mut l, mut r) = (x.clone(), x.clone());
    render(&mut *m, &mut l, &mut r);
    let rms = |y: &[f32]| (y[4096..].iter().map(|v| (v * v) as f64).sum::<f64>() / 12_288.0).sqrt();
    assert!(
        db(rms(&l) / rms(&x)) < -35.0,
        "{:.1} dB",
        db(rms(&l) / rms(&x))
    );
    // a tone above TUNE: harmonics at multiples, nothing below TUNE (even timbre: DC removed)
    for timbre in [-50.0f32, 0.0, 50.0] {
        let mut set = EXC_SOLO_WET.to_vec();
        set.extend([(0, tune), (3, timbre)]);
        let mut m = build("EXC", &set);
        let n = 4096;
        let k0 = 341; // 3996 Hz
        let f0 = k0 as f64 * FS / n as f64;
        let x = sine(f0, 0.5, n * 4);
        let (mut l, mut r) = (x.clone(), x.clone());
        render(&mut *m, &mut l, &mut r);
        let y = &l[3 * n..];
        let fund = line(y, k0);
        let harm = line(y, 2 * k0).max(line(y, 3 * k0));
        assert!(
            db(harm / fund) > -40.0,
            "timbre {timbre}: harmonics {:.1} dBc",
            db(harm / fund)
        );
        let below = (1..(tune as f64 * n as f64 / FS) as usize)
            .map(|k| line(y, k))
            .fold(0.0, f64::max);
        assert!(
            db(below / fund) < -70.0,
            "timbre {timbre}: {:.1} dBc below TUNE",
            db(below / fund)
        );
    }
}

/// Odd (H3 + H5) and even (H2 + H4) harmonic amplitudes relative to the fundamental.
fn odd_even(timbre: f32) -> (f64, f64) {
    let mut set = EXC_SOLO_WET.to_vec();
    set.extend([(0, 1000.0), (3, timbre)]);
    let mut m = build("EXC", &set);
    let n = 4096;
    let k0 = 128; // 1500 Hz
    let x = sine(k0 as f64 * FS / n as f64, 0.5, n * 4);
    let (mut l, mut r) = (x.clone(), x.clone());
    render(&mut *m, &mut l, &mut r);
    let y = &l[3 * n..];
    let h = |k: usize| line(y, k * k0);
    let fund = h(1);
    ((h(3).hypot(h(5))) / fund, (h(2).hypot(h(4))) / fund)
}

#[test]
fn exciter_timbre_moves_from_odd_to_even_harmonics() {
    let (odd, even) = odd_even(-50.0);
    assert!(
        db(odd) > -40.0 && db(even) < db(odd) - 40.0,
        "-50: odd {:.1} even {:.1}",
        db(odd),
        db(even)
    );
    let (odd, even) = odd_even(50.0);
    assert!(
        db(even) > -40.0 && db(odd) < db(even) - 40.0,
        "+50: odd {:.1} even {:.1}",
        db(odd),
        db(even)
    );
    let (odd, even) = odd_even(0.0);
    assert!(
        db(odd) > -50.0 && db(even) > -50.0,
        "0: odd {:.1} even {:.1}",
        db(odd),
        db(even)
    );
}

#[test]
fn exciter_does_not_alias() {
    // a 7 kHz carrier at the defaults, 100 % wet: every line that is not a harmonic is far down
    let n = 4096;
    let k0 = 597; // 6996 Hz
    let mut m = build("EXC", &[(5, 100.0), (6, 1.0), (4, 60.0)]);
    let x = sine(k0 as f64 * FS / n as f64, 0.8, n * 4);
    let (mut l, mut r) = (x.clone(), x.clone());
    render(&mut *m, &mut l, &mut r);
    let y = &l[3 * n..];
    let fund = line(y, k0);
    let harmonic = |k: usize| (1..4).any(|h| h * k0 == k);
    let worst = (1..n / 2)
        .filter(|&k| !harmonic(k))
        .map(|k| (line(y, k), k))
        .fold((0.0, 0), |a, b| if b.0 > a.0 { b } else { a });
    assert!(
        db(worst.0 / fund) < -70.0,
        "alias {:.1} dBc at {:.0} Hz",
        db(worst.0 / fund),
        worst.1 as f64 * FS / n as f64
    );
}

#[test]
fn exciter_solo_outputs_only_the_added_signal_and_mix_scales_it() {
    for (tok, mix, solo) in [("EXC", 5u16, 6u16), ("EXC2", 5, 6)] {
        let (x, xr) = stereo_noise(4096, 9);
        let run = |set: &[(u16, f32)]| {
            let mut m = build(tok, set);
            let (mut l, mut r) = (x.clone(), xr.clone());
            render(&mut *m, &mut l, &mut r);
            l
        };
        let full = run(&[(mix, 100.0)]);
        let solo_y = run(&[(mix, 100.0), (solo, 1.0)]);
        let half = run(&[(mix, 50.0), (solo, 1.0)]);
        for i in 1024..4096 {
            let added = full[i] - x[i - OS_LATENCY];
            assert!((solo_y[i] - added).abs() < 1e-5, "{tok} solo at {i}");
            assert!((half[i] - 0.5 * added).abs() < 1e-5, "{tok} mix 50 at {i}");
        }
    }
}

// ---- IMG -------------------------------------------------------------------------------------

fn ms(l: &[f32], r: &[f32]) -> (Vec<f32>, Vec<f32>) {
    (
        l.iter().zip(r).map(|(a, b)| 0.5 * (a + b)).collect(),
        l.iter().zip(r).map(|(a, b)| 0.5 * (a - b)).collect(),
    )
}

#[test]
fn imager_balance_trades_mid_against_side() {
    let (x, xr) = stereo_noise(4096, 11);
    let run = |set: &[(u16, f32)]| {
        let mut m = build("IMG", set);
        let (mut l, mut r) = (x.clone(), xr.clone());
        render(&mut *m, &mut l, &mut r);
        (l, r)
    };
    let (l, r) = run(&[(0, -100.0)]);
    assert!(
        l.iter().zip(&r).all(|(a, b)| (a - b).abs() < 1e-6),
        "-100 %: mono content only"
    );
    let (l, r) = run(&[(0, 100.0)]);
    assert!(
        l.iter().zip(&r).all(|(a, b)| (a + b).abs() < 1e-6),
        "+100 %: side content only"
    );
    let (l, r) = run(&[(0, 50.0)]);
    let (m, s) = ms(&l, &r);
    let (m0, s0) = ms(&x, &xr);
    for i in 0..4096 {
        assert!((m[i] - 0.5 * m0[i]).abs() < 1e-6 && (s[i] - s0[i]).abs() < 1e-6);
    }
}

#[test]
fn imager_pans_place_mid_and_side() {
    let (x, xr) = stereo_noise(2048, 12);
    let mut m = build("IMG", &[(1, 100.0), (2, -100.0)]);
    let (mut l, mut r) = (x.clone(), xr.clone());
    render(&mut *m, &mut l, &mut r);
    let (m0, s0) = ms(&x, &xr);
    for i in 0..2048 {
        // mid fully right, side fully left
        assert!((l[i] - s0[i]).abs() < 1e-6 && (r[i] - m0[i]).abs() < 1e-6);
    }
}

#[test]
fn imager_side_shelf_widens_the_lows_and_stays_mono_compatible() {
    let set = [(3u16, 12.0f32), (4, 200.0), (5, 1.0), (6, -3.0)];
    for f in [40.0, 10_000.0] {
        let mut m = build("IMG", &set);
        let x = sine(f, 0.3, 24_000);
        let (mut l, mut r) = (x.clone(), x.iter().map(|v| -v).collect::<Vec<_>>());
        render(&mut *m, &mut l, &mut r);
        let g = db(amp(&l, f) / 0.3);
        let want = Coeffs::low_shelf(FS, 200.0, 1.0, 12.0).magnitude_db(FS, f) - 3.0;
        assert!((g - want).abs() < 0.05, "{f} Hz: {g:.2} dB, want {want:.2}");
    }
    // whatever the side does, L + R = out gain * (Lin + Rin)
    let (x, xr) = stereo_noise(8192, 13);
    let mut m = build("IMG", &set);
    let (mut l, mut r) = (x.clone(), xr.clone());
    render(&mut *m, &mut l, &mut r);
    let g = 10f32.powf(-3.0 / 20.0);
    for i in 0..8192 {
        assert!(((l[i] + r[i]) - g * (x[i] + xr[i])).abs() < 1e-5, "at {i}");
    }
    // a mono source stays mono
    let mut m = build("IMG", &set);
    let (mut l, mut r) = (x.clone(), x.clone());
    render(&mut *m, &mut l, &mut r);
    assert_eq!(l, r);
}

// ---- EDI -------------------------------------------------------------------------------------

fn edi(set: &[(u16, f32)], l: &[f32], r: &[f32]) -> (Vec<f32>, Vec<f32>) {
    let mut m = build("EDI", set);
    let (mut a, mut b) = (l.to_vec(), r.to_vec());
    render(&mut *m, &mut a, &mut b);
    (a, b)
}

#[test]
fn edison_mono_stays_mono_and_spread_sets_the_side_ratio() {
    let x = sine(5000.0, 0.3, 24_000);
    let (l, r) = edi(&[(3, 50.0), (4, 50.0), (6, 20.0)], &x, &x);
    assert_eq!(l, r, "mono in, mono out");
    // side-only 5 kHz input: S scales by 1 + StSpread/50
    let neg: Vec<f32> = x.iter().map(|v| -v).collect();
    for (sp, want) in [(-50.0f32, 0.0f64), (-25.0, 0.5), (25.0, 1.5), (50.0, 2.0)] {
        let (l, r) = edi(&[(3, sp)], &x, &neg);
        let (_, s) = ms(&l, &r);
        let g = amp(&s, 5000.0) / 0.3;
        assert!((g - want).abs() < 0.01, "spread {sp}: {g}");
    }
    // StSpread -50 collapses a stereo source to mono
    let (a, b) = stereo_noise(4096, 14);
    let (l, r) = edi(&[(3, -50.0)], &a, &b);
    assert!(l.iter().zip(&r).all(|(p, q)| (p - q).abs() < 1e-6));
}

#[test]
fn edison_lmf_spread_acts_on_the_low_mids_and_centre_distance_on_the_mid() {
    let side = |f: f64, set: &[(u16, f32)]| {
        let x = sine(f, 0.3, 24_000);
        let neg: Vec<f32> = x.iter().map(|v| -v).collect();
        let (l, r) = edi(set, &x, &neg);
        amp(&ms(&l, &r).1, f) / 0.3
    };
    assert!((side(enhance::edison::LMF_HZ, &[(4, 50.0)]) - 2.0).abs() < 0.02);
    assert!((side(enhance::edison::LMF_HZ, &[(4, -50.0)])).abs() < 0.02);
    assert!((side(10_000.0, &[(4, 50.0)]) - 1.0).abs() < 0.1);
    let x = sine(1000.0, 0.3, 24_000);
    for (cd, want_db) in [(50.0f32, -6.0f64), (-50.0, 6.0), (25.0, -3.0)] {
        let (l, _) = edi(&[(6, cd)], &x, &x);
        let g = db(amp(&l, 1000.0) / 0.3);
        assert!(
            (g - want_db).abs() < 0.02,
            "centre distance {cd}: {g:.2} dB"
        );
    }
    // balance +50 mutes the left output
    let (l, r) = edi(&[(5, 50.0)], &x, &x);
    assert!(l.iter().all(|v| *v == 0.0) && amp(&r, 1000.0) > 0.29);
}

#[test]
fn edison_st_ms_modes_are_invertible() {
    let (a, b) = stereo_noise(4096, 15);
    // ST in, M/S out = encoder
    let (m, s) = edi(&[(2, 1.0)], &a, &b);
    let (m0, s0) = ms(&a, &b);
    for i in 0..4096 {
        assert!((m[i] - m0[i]).abs() < 1e-6 && (s[i] - s0[i]).abs() < 1e-6);
    }
    // M/S in, ST out = decoder: back to the source
    let (l, r) = edi(&[(1, 1.0)], &m, &s);
    for i in 0..4096 {
        assert!(
            (l[i] - a[i]).abs() < 1e-6 && (r[i] - b[i]).abs() < 1e-6,
            "at {i}"
        );
    }
    // a mode change while running dips smoothly (no step)
    let mut e = build("EDI", &[]);
    let x = sine(100.0, 0.5, 9600);
    let (mut l, mut r) = (x.clone(), x.iter().map(|v| 0.5 * v).collect::<Vec<_>>());
    let steady = x
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max);
    for (k, (p, q)) in l.chunks_mut(64).zip(r.chunks_mut(64)).enumerate() {
        if k == 40 {
            e.set_param(2, 1.0);
            e.commit();
        }
        e.process(p, q);
    }
    let worst = l
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max);
    assert!(worst < 2.0 * steady, "{worst} vs {steady}");
}

// ---- SON -------------------------------------------------------------------------------------

#[test]
fn sound_maxer_path_realises_the_section_and_delays_the_lows() {
    for (lo, pr) in [(0.0f32, 0.0f32), (10.0, 0.0), (0.0, 10.0), (5.0, 7.0)] {
        let c = maxer::coeffs(FS, lo as f64, pr as f64);
        for f in [40.0, 250.0, 2000.0, 12_000.0] {
            // A on the left, B (different settings) on the right
            let mut m = build("SON", &[(1, lo), (2, pr), (5, 3.0), (6, 3.0)]);
            let x = sine(f, 0.1, 24_000);
            let (mut l, mut r) = (x.clone(), x.clone());
            render(&mut *m, &mut l, &mut r);
            let (yr, yi) = bin(&l, f);
            let (xr, xi) = bin(&x, f);
            let h = c.response(FS, f);
            // `bin` returns the conjugate of the usual DFT: conj(X H) = conj(X) conj(H)
            let (wr, wi) = (xr * h.re + xi * h.im, xi * h.re - xr * h.im);
            assert!(
                (yr - wr).hypot(yi - wi) < 1e-3 * wr.hypot(wi),
                "lo {lo} proc {pr} at {f} Hz: got {yr} {yi} want {wr} {wi}"
            );
        }
    }
    // neutral contours: flat magnitude, the low band arrives later than the highs
    let c = maxer::coeffs(FS, 0.0, 0.0);
    let lo = maxer::group_delay_s(&c, FS, 80.0);
    let mid = maxer::group_delay_s(&c, FS, 1000.0);
    let hi = maxer::group_delay_s(&c, FS, 8000.0);
    assert!(lo > mid && mid > hi, "{lo} {mid} {hi}");
    assert!(
        lo - hi > 2e-4,
        "relative low-band delay {} ms",
        (lo - hi) * 1e3
    );
}

#[test]
fn sound_maxer_contours_raise_their_bands_monotonically() {
    let mut last = (f64::MIN, f64::MIN);
    for k in 0..=10 {
        let v = k as f64;
        let lo = maxer::coeffs(FS, v, 0.0).magnitude_db(FS, 40.0);
        let hi = maxer::coeffs(FS, 0.0, v).magnitude_db(FS, 12_000.0);
        assert!(lo > last.0 && hi > last.1, "step {k}");
        last = (lo, hi);
    }
    assert!(last.0 > 10.0 && last.1 > 6.0, "{last:?}");
}
