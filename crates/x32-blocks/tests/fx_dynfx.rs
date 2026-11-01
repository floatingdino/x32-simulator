//! Family F8 (X041h) dynamics FX: the generic harness for DES, DES2, WAVD, LIM, CMB, CMB2 and the
//! type-specific acceptance tests of models.md 9 (limiter ceiling incl. inter-sample, de-esser band
//! behaviour, transient designer attack / sustain, combinator flat split and per-band dynamics).

use std::f64::consts::PI;

use x32_blocks::fx::harness::{build, check_type, CountingAlloc, Noise, TypeCase, BLOCK, FS};
use x32_blocks::fx::{FxModel, Registry, TypeSpec};
use x32_blocks::models::dynfx::combinator::{self, Combinator};
use x32_blocks::models::dynfx::deesser::{self, DeEsser};
use x32_blocks::models::dynfx::limiter::{self, Limiter};
use x32_blocks::models::dynfx::wave;
use x32_dsp::loudness::TruePeakMeter;

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

#[test]
fn des_generic() {
    check_type(&TypeCase::new("DES").neutral(&[]));
}

#[test]
fn des2_generic() {
    check_type(&TypeCase::new("DES2").neutral(&[]));
}

#[test]
fn wavd_generic() {
    check_type(&TypeCase::new("WAVD").neutral(&[]));
}

#[test]
fn lim_generic() {
    // look-ahead delay: no bit-exact dry setting
    check_type(&TypeCase::new("LIM"));
}

#[test]
fn cmb_generic() {
    check_type(&TypeCase::new("CMB").neutral(&[(0, 0.0)]));
}

#[test]
fn cmb2_generic() {
    check_type(&TypeCase::new("CMB2").neutral(&[(0, 0.0), (29, 0.0)]));
}

// ---- helpers ---------------------------------------------------------------------------------------

fn sine(f: f64, amp: f64, n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| (amp * (2.0 * PI * f * i as f64 / FS).sin()) as f32)
        .collect()
}

fn db(x: f64) -> f64 {
    20.0 * x.max(1e-30).log10()
}

fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|&v| (v as f64) * (v as f64)).sum::<f64>() / x.len().max(1) as f64).sqrt()
}

fn peak(x: &[f32]) -> f64 {
    x.iter().fold(0.0f64, |m, &v| m.max(v.abs() as f64))
}

/// Run `m` over stereo `(l, r)` in harness blocks, in place.
fn run(m: &mut dyn FxModel, l: &mut [f32], r: &mut [f32]) {
    for (cl, cr) in l.chunks_mut(BLOCK).zip(r.chunks_mut(BLOCK)) {
        m.process(cl, cr);
    }
}

fn set(m: &mut dyn FxModel, settings: &[(u16, f32)]) {
    for &(p, v) in settings {
        m.set_param(p, v);
    }
    m.commit();
}

fn tok(t: &str) -> u16 {
    TypeSpec::by_token(t).unwrap().number
}

// ---- LIM -------------------------------------------------------------------------------------------

/// Programme-like test signal: sines, band-limited noise and bursts, full scale.
fn programme(n: usize, seed: u64) -> (Vec<f32>, Vec<f32>) {
    let mut rng = Noise::new(seed);
    let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
    // one-pole smoothed noise (mostly below ~5 kHz) plus tones and bursts
    let (mut a, mut b) = (0.0f32, 0.0f32);
    for i in 0..n {
        a = 0.5 * a + 0.5 * rng.unit();
        b = 0.5 * b + 0.5 * rng.unit();
        let t = i as f64 / FS;
        let burst = if (i / 4800) % 3 == 0 { 1.0 } else { 0.25 };
        l[i] = (0.6 * (2.0 * PI * 997.0 * t).sin() as f32 + 0.6 * a) * burst;
        r[i] = (0.5 * (2.0 * PI * 3011.0 * t).sin() as f32 + 0.7 * b) * burst;
    }
    (l, r)
}

#[test]
fn lim_ceiling_never_exceeded_on_samples() {
    let n = 48_000;
    let (xl, xr) = programme(n, 1);
    for &(gin, gout, knee, att, link, auto) in &[
        (18.0f32, -1.0f32, 0.0f32, 0.05f32, 1.0f32, 1.0f32),
        (12.0, -6.0, 10.0, 1.0, 0.0, 1.0),
        (6.0, -1.0, 3.0, 0.07, 1.0, 1.0), // Rivers.scn
        (18.0, -0.5, 5.0, 0.3, 0.0, 0.0),
    ] {
        let mut m = Limiter::new(FS);
        set(
            &mut m,
            &[
                (limiter::pos::IN_GAIN, gin),
                (limiter::pos::OUT_GAIN, gout),
                (limiter::pos::KNEE, knee),
                (limiter::pos::ATTACK, att),
                (limiter::pos::RELEASE, 50.0),
                (limiter::pos::SQUEEZE, 60.0),
                (limiter::pos::ST_LINK, link),
                (limiter::pos::AUTO_GAIN, auto),
            ],
        );
        m.reset();
        let ceil = m.ceiling() as f32;
        let (mut l, mut r) = (xl.clone(), xr.clone());
        for (k, (cl, cr)) in l.chunks_mut(BLOCK).zip(r.chunks_mut(BLOCK)).enumerate() {
            // automate attack and link mid-stream: the brickwall must hold across changes
            if k % 50 == 25 {
                m.set_param(limiter::pos::ATTACK, [0.05, 1.0, 0.2][(k / 50) % 3]);
                m.set_param(limiter::pos::ST_LINK, ((k / 50) % 2) as f32);
                m.commit();
            }
            m.process(cl, cr);
        }
        let pk = peak(&l).max(peak(&r)) as f32;
        assert!(
            pk <= ceil * (1.0 + 1e-6),
            "gin {gin} gout {gout}: peak {pk} > ceiling {ceil}"
        );
        assert!(
            pk > ceil * 0.8,
            "limiter should be working near the ceiling"
        );
    }
}

#[test]
fn lim_true_peak_within_0_1_db() {
    let n = 96_000;
    let mut white = Noise::new(9);
    let (mut wl, mut wr) = (vec![0.0f32; n], vec![0.0f32; n]);
    white.fill(&mut wl, 1.0);
    white.fill(&mut wr, 1.0);
    // a sine at fs/4 + a bit sampled near its zero crossings: sample peaks ~3 dB under the true peak
    let hf: Vec<f32> = (0..n)
        .map(|i| (0.9 * (2.0 * PI * 11_997.0 * i as f64 / FS + PI / 4.0).sin()) as f32)
        .collect();
    let cases = [programme(n, 2), (wl, wr), (hf.clone(), hf)];
    for (k, (xl, xr)) in cases.into_iter().enumerate() {
        for att in [0.05f32, 1.0] {
            let mut m = Limiter::new(FS);
            set(
                &mut m,
                &[
                    (limiter::pos::IN_GAIN, 12.0),
                    (limiter::pos::OUT_GAIN, -1.0),
                    (limiter::pos::KNEE, 0.0),
                    (limiter::pos::ATTACK, att),
                    (limiter::pos::AUTO_GAIN, 1.0),
                ],
            );
            m.reset();
            let (mut l, mut r) = (xl.clone(), xr.clone());
            run(&mut m, &mut l, &mut r);
            // feed the meter from the start (a cold meter rings on its first samples)
            let mut tp = TruePeakMeter::new(2);
            tp.push_planar(&[&l[..4800], &r[..4800]]);
            tp.reset_peak();
            tp.push_planar(&[&l[4800..], &r[4800..]]);
            let over = tp.peak_dbtp() - (-1.0);
            assert!(
                over <= 0.1,
                "case {k} attack {att}: true peak {:.3} dBTP, {over:.3} dB over",
                tp.peak_dbtp()
            );
        }
    }
}

#[test]
fn lim_latency_from_the_registry() {
    let la = Registry::max_latency(tok("LIM"), FS, BLOCK);
    let mut m = build(tok("LIM"));
    m.reset();
    // after the warm-up, a small impulse comes out exactly `la` samples later
    let n = 4096;
    let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
    l[2000] = 0.01;
    run(&mut *m, &mut l, &mut r);
    let at = l.iter().position(|&v| v != 0.0).unwrap();
    assert_eq!(at, 2000 + la);
    assert_eq!(m.latency(), la);
}

#[test]
fn lim_attack_is_the_look_ahead_ramp() {
    for (att, want) in [(0.05f32, 2usize), (1.0, 48)] {
        let mut m = Limiter::new(FS);
        set(
            &mut m,
            &[
                (limiter::pos::OUT_GAIN, -6.0),
                (limiter::pos::ATTACK, att),
                (limiter::pos::KNEE, 0.0),
            ],
        );
        m.reset();
        assert_eq!(m.attack_samples(), want);
        let n = 4096;
        let mut l: Vec<f32> = (0..n).map(|i| if i < 2000 { 0.1 } else { 1.0 }).collect();
        let mut r = l.clone();
        run(&mut m, &mut l, &mut r);
        let la = m.latency();
        let step = 2000 + la;
        // gain starts falling at most A + 1 samples before the step reaches the output
        let first = (0..step).find(|&i| i > la + 300 && l[i] < 0.0999).unwrap();
        assert!(
            step - first <= want + 1 && step - first >= want.saturating_sub(1),
            "attack {att}: reduction begins {} samples early",
            step - first
        );
        assert!(l[step] <= 0.5012);
    }
}

#[test]
fn lim_release_time_constant() {
    let rel_ms = 100.0f32;
    let mut m = Limiter::new(FS);
    set(
        &mut m,
        &[
            (limiter::pos::OUT_GAIN, -12.0),
            (limiter::pos::RELEASE, rel_ms),
            (limiter::pos::SQUEEZE, 0.0),
            (limiter::pos::KNEE, 0.0),
        ],
    );
    m.reset();
    // 200 ms at 0 dBFS (12 dB reduction), then quiet: the linear gain deficit decays with tau = release
    let blocks = 1500;
    let mut def = Vec::new();
    for k in 0..blocks {
        let amp = if k < 150 { 1.0 } else { 0.01 };
        let mut l = sine(1000.0, amp, BLOCK);
        let mut r = l.clone();
        m.process(&mut l, &mut r);
        def.push(1.0 - x32_dsp::gain::db_to_lin_f64(-m.gain_reduction_db() as f64));
    }
    let d0 = def[152];
    let k = (152..blocks)
        .find(|&k| def[k] < d0 / std::f64::consts::E)
        .unwrap();
    let tau_ms = (k - 152) as f64 * BLOCK as f64 / FS * 1000.0;
    assert!(
        (tau_ms - rel_ms as f64).abs() < 0.15 * rel_ms as f64,
        "release tau {tau_ms:.1} ms vs {rel_ms} ms"
    );
}

#[test]
fn lim_auto_gain_and_link() {
    // AutoGain ON: InGain raises a quiet signal; OFF: unity below the threshold
    for (auto, want_db) in [(1.0f32, 6.0f64), (0.0, 0.0)] {
        let mut m = Limiter::new(FS);
        set(
            &mut m,
            &[
                (limiter::pos::IN_GAIN, 6.0),
                (limiter::pos::AUTO_GAIN, auto),
            ],
        );
        m.reset();
        let x = sine(1000.0, 0.1, 9600);
        let (mut l, mut r) = (x.clone(), x.clone());
        run(&mut m, &mut l, &mut r);
        let g = db(rms(&l[4800..]) / rms(&x[4800..]));
        assert!((g - want_db).abs() < 0.05, "auto {auto}: {g:.3} dB");
    }
    // a loud left and quiet right channel: linked reduces both, unlinked only the left
    for (link, right_gr) in [(1.0f32, true), (0.0, false)] {
        let mut m = Limiter::new(FS);
        set(
            &mut m,
            &[
                (limiter::pos::OUT_GAIN, -12.0),
                (limiter::pos::ST_LINK, link),
            ],
        );
        m.reset();
        let mut l = sine(1000.0, 1.0, 9600);
        let x = sine(500.0, 0.05, 9600);
        let mut r = x.clone();
        run(&mut m, &mut l, &mut r);
        let g = db(rms(&r[4800..]) / rms(&x[4800..]));
        assert_eq!(g < -6.0, right_gr, "link {link}: right gain {g:.2} dB");
        assert!(m.gain_reduction()[0] > 10.0);
    }
}

// ---- DES / DES2 ------------------------------------------------------------------------------------

/// Gain (dB) of a steady tone through `m` (last half of 200 ms).
fn tone_gain(m: &mut dyn FxModel, f: f64, amp: f64) -> f64 {
    m.reset();
    let x = sine(f, amp, 9600);
    let (mut l, mut r) = (x.clone(), x.clone());
    run(m, &mut l, &mut r);
    db(rms(&l[4800..]) / rms(&x[4800..]))
}

#[test]
fn des_reduces_sibilance_not_low_tones() {
    let mut d = DeEsser::stereo(FS);
    set(
        &mut d,
        &[(deesser::pos::LOW, 50.0), (deesser::pos::HIGH, 50.0)],
    );
    // a 7 kHz burst (FEM LOW band 6.5 kHz) is cut hard
    let g = tone_gain(&mut d, 7000.0, 0.3);
    assert!(g < -6.0, "7 kHz: {g:.2} dB");
    assert!(d.gain_reduction_db() > 6.0);
    let mut w = [0.0f32; 14];
    d.meter_words(&mut w);
    assert!(w[0] < 0.5, "LOW band gain word {}", w[0]);
    // a 500 Hz tone passes untouched (bit-exact)
    d.reset();
    let x = sine(500.0, 0.3, 9600);
    let (mut l, mut r) = (x.clone(), x.clone());
    run(&mut d, &mut l, &mut r);
    assert_eq!(l, x);
    assert_eq!(d.gain_reduction_db(), 0.0);
    // level independent (no threshold): -40 dBFS sibilance is reduced like -10 dBFS
    let quiet = tone_gain(&mut d, 7000.0, 0.01);
    assert!((quiet - g).abs() < 0.5, "{quiet:.2} vs {g:.2}");
    // the amount caps the reduction
    set(
        &mut d,
        &[(deesser::pos::LOW, 10.0), (deesser::pos::HIGH, 0.0)],
    );
    let g10 = tone_gain(&mut d, 7000.0, 0.3);
    assert!(g10 > g + 3.0 && g10 < -1.0, "amount 10: {g10:.2} dB");
}

#[test]
fn des_voice_selects_the_bands() {
    let mut d = DeEsser::stereo(FS);
    let at = |d: &mut DeEsser, male: f32, f: f64| {
        set(
            d,
            &[
                (deesser::pos::LOW, 50.0),
                (deesser::pos::HIGH, 50.0),
                (deesser::pos::MALE, male),
            ],
        );
        tone_gain(d, f, 0.3)
    };
    // 5 kHz is MALE's LOW centre, 11 kHz FEM's HIGH centre
    let (m5, f5) = (at(&mut d, 1.0, 5000.0), at(&mut d, 0.0, 5000.0));
    assert!(m5 < f5 - 2.0, "5 kHz: MALE {m5:.2} vs FEM {f5:.2}");
    let (m11, f11) = (at(&mut d, 1.0, 11_000.0), at(&mut d, 0.0, 11_000.0));
    assert!(f11 < m11 - 2.0, "11 kHz: FEM {f11:.2} vs MALE {m11:.2}");
    assert_eq!(d.freqs(), deesser::FREQS[0]);
}

#[test]
fn des_mid_side_uses_the_side_amounts() {
    // sibilance in the side only (L = -R)
    let side = |low_s: f32| {
        let mut d = DeEsser::stereo(FS);
        set(
            &mut d,
            &[
                (deesser::pos::LOW, 50.0),
                (deesser::pos::HIGH, 50.0),
                (deesser::pos::LOW_S, low_s),
                (deesser::pos::MS, 1.0),
            ],
        );
        d.reset();
        let x = sine(7000.0, 0.3, 9600);
        let mut l = x.clone();
        let mut r: Vec<f32> = x.iter().map(|v| -v).collect();
        run(&mut d, &mut l, &mut r);
        db(rms(&l[4800..]) / rms(&x[4800..]))
    };
    assert!(
        side(0.0).abs() < 0.05,
        "mid amounts must not touch the side"
    );
    assert!(side(50.0) < -6.0);
}

#[test]
fn des2_halves_are_independent_de_essers() {
    let mut m = build(tok("DES2"));
    // A: LowA 50 (FEM); B: untouched
    set(&mut *m, &[(0, 50.0)]);
    m.reset();
    let x = sine(7000.0, 0.3, 9600);
    let (mut l, mut r) = (x.clone(), x.clone());
    run(&mut *m, &mut l, &mut r);
    assert!(db(rms(&l[4800..]) / rms(&x[4800..])) < -6.0);
    assert_eq!(r, x);
}

// ---- WAVD ------------------------------------------------------------------------------------------

/// Drum-like hits: a 180 Hz tone with an instant onset and a 60 ms decay, every 250 ms.
fn hits(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| {
            let k = i % 12_000;
            let t = k as f64 / FS;
            (0.5 * (-t / 0.06).exp() * (2.0 * PI * 180.0 * t).sin()) as f32
        })
        .collect()
}

fn wavd(att: f32, sust: f32, x: &[f32]) -> Vec<f32> {
    let mut m = build(tok("WAVD"));
    set(&mut *m, &[(0, att), (1, sust)]);
    m.reset();
    let (mut l, mut r) = (x.to_vec(), x.to_vec());
    run(&mut *m, &mut l, &mut r);
    l
}

#[test]
fn wavd_attack_raises_the_crest_factor() {
    let x = hits(96_000);
    let crest = |y: &[f32]| db(peak(&y[48_000..]) / rms(&y[48_000..]));
    let (c0, cp, cm) = (
        crest(&wavd(0.0, 0.0, &x)),
        crest(&wavd(100.0, 0.0, &x)),
        crest(&wavd(-100.0, 0.0, &x)),
    );
    assert!(cp > c0 + 2.0, "attack +100: crest {cp:.2} vs {c0:.2}");
    assert!(cm < c0 - 0.5, "attack -100: crest {cm:.2} vs {c0:.2}");
    // onset (first 5 ms of each hit) against the body (30..80 ms), relative to dry
    let onset_body = |y: &[f32]| {
        let (mut on, mut body) = (0.0, 0.0);
        for h in 4..8 {
            on += rms(&y[h * 12_000..h * 12_000 + 240]);
            body += rms(&y[h * 12_000 + 1440..h * 12_000 + 3840]);
        }
        db(on / body)
    };
    let d0 = onset_body(&x);
    let up = onset_body(&wavd(100.0, 0.0, &x)) - d0;
    let down = onset_body(&wavd(-100.0, 0.0, &x)) - d0;
    assert!(up > 4.0, "attack +100 onset/body {up:.2} dB");
    assert!(down < -4.0, "attack -100 onset/body {down:.2} dB");
}

#[test]
fn wavd_sustain_shapes_the_decay() {
    let x = hits(96_000);
    // energy of the tails (60..200 ms after each hit) relative to the dry tails
    let tail = |y: &[f32]| {
        let e: f64 = (4..8)
            .map(|h| rms(&y[h * 12_000 + 2880..h * 12_000 + 9600]))
            .sum();
        e
    };
    let dry = tail(&x);
    let short = db(tail(&wavd(0.0, -100.0, &x)) / dry);
    let long = db(tail(&wavd(0.0, 100.0, &x)) / dry);
    assert!(short < -6.0, "sustain -100 tail {short:.2} dB");
    assert!(long > 6.0, "sustain +100 tail {long:.2} dB");
}

#[test]
fn wavd_steady_tone_passes_and_out_gain() {
    let x = sine(1000.0, 0.3, 48_000);
    let y = wavd(100.0, 100.0, &x);
    let g = db(rms(&y[24_000..]) / rms(&x[24_000..]));
    assert!(g.abs() < 0.5, "steady tone: {g:.2} dB");
    let mut m = build(tok("WAVD"));
    set(&mut *m, &[(2, 6.0)]);
    m.reset();
    let (mut l, mut r) = (x.clone(), x.clone());
    run(&mut *m, &mut l, &mut r);
    assert!((db(rms(&l[24_000..]) / rms(&x[24_000..])) - 6.0).abs() < 0.01);
    assert_eq!(r, x, "B untouched");
    assert_eq!(wave::ATTACK_DB, 15.0);
}

// ---- CMB / CMB2 ------------------------------------------------------------------------------------

fn cmb(settings: &[(u16, f32)]) -> Combinator {
    let mut m = Combinator::new(FS, 2);
    set(&mut m, settings);
    m.reset();
    m
}

#[test]
fn cmb_split_sums_flat_at_neutral() {
    use combinator::pos;
    for slope in [12.0f32, 48.0] {
        for xo in [-50.0f32, 0.0, 50.0] {
            // compressor idle (threshold 0 dB, -60 dBFS impulse), all band gains 0, mix 100 %
            let mut m = cmb(&[(pos::SLOPE, slope), (pos::XO_SPC, xo)]);
            let n = 16_384;
            let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
            l[0] = 1e-3;
            r[0] = 1e-3;
            run(&mut m, &mut l, &mut r);
            assert!(m.band_gr_db().iter().all(|&g| g == 0.0));
            let h: Vec<f64> = l.iter().map(|&v| v as f64 * 1e3).collect();
            for f in [20.0, 60.0, 150.0, 400.0, 1000.0, 3000.0, 8000.0, 16_000.0] {
                let mag = x32_dsp::dtft(&h, 2.0 * PI * f / FS).db();
                assert!(
                    mag.abs() < 0.05,
                    "slope {slope} xo {xo} {f} Hz: {mag:.3} dB"
                );
            }
        }
    }
}

/// Band-2 centre at XOSpc 0 (between 79.6 and 317 Hz).
const BAND2_HZ: f64 = 159.0;

#[test]
fn cmb_per_band_gain_reduction_and_static_curve() {
    use combinator::pos;
    for (ratio_idx, ratio) in [(5.0f32, 2.0f64), (9.0, 4.0), (13.0, 100.0)] {
        for (thr, amp) in [(-30.0f32, 0.5f64), (-20.0, 0.1)] {
            let mut m = cmb(&[
                (pos::THRESH, thr),
                (pos::RATIO, ratio_idx),
                (pos::SBC_ON, 0.0),
                (pos::AUTO_REL, 0.0),
            ]);
            let x = sine(BAND2_HZ, amp, 48_000);
            let (mut l, mut r) = (x.clone(), x.clone());
            run(&mut m, &mut l, &mut r);
            let gr = m.band_gr_db();
            let want = (db(amp) - thr as f64) * (1.0 - 1.0 / ratio);
            assert!(
                (gr[1] as f64 - want).abs() < 1.0,
                "ratio {ratio} thr {thr}: band 2 GR {:.2} vs {want:.2}",
                gr[1]
            );
            for b in [0, 2, 3, 4] {
                // neighbours see the tone 24 dB down (LR8 one octave out): at most a trace
                assert!(gr[b] < 1.5, "band {} GR {:.2}", b + 1, gr[b]);
            }
            // the output follows: down by about the GR
            let g = db(rms(&l[24_000..]) / rms(&x[24_000..]));
            assert!((g + gr[1] as f64).abs() < 1.0, "output {g:.2} dB");
            let mut w = [0.0f32; 14];
            m.meter_words(&mut w);
            assert!(
                (db(w[5] as f64) + gr[1] as f64).abs() < 0.01,
                "band 2 GR word"
            );
        }
    }
}

#[test]
fn cmb_band_solo() {
    use combinator::pos;
    let x = sine(BAND2_HZ, 0.01, 24_000);
    let solo_gain = |b: f32| {
        let mut m = cmb(&[(pos::SOLO, b)]);
        let (mut l, mut r) = (x.clone(), x.clone());
        run(&mut m, &mut l, &mut r);
        db(rms(&l[12_000..]) / rms(&x[12_000..]))
    };
    assert!(solo_gain(2.0).abs() < 0.2, "solo band 2 passes its tone");
    assert!(solo_gain(4.0) < -40.0, "solo band 4 rejects it");
}

#[test]
fn cmb_sbc_moves_bands_toward_balance_and_lock() {
    use combinator::pos;
    // band 2 loud (heavy GR), band 4 quiet (none): SBC pulls band 2 toward the mean
    let mut x = sine(BAND2_HZ, 0.5, 96_000);
    for (v, y) in x.iter_mut().zip(sine(2500.0, 0.003, 96_000)) {
        *v += y;
    }
    let gr2 = |sbc: f32, lock: f32| {
        let mut m = cmb(&[
            (pos::THRESH, -30.0),
            (pos::RATIO, 9.0),
            (pos::SBC_ON, sbc),
            (pos::SBC, 10.0),
            (pos::lock(1), lock),
        ]);
        let (mut l, mut r) = (x.clone(), x.clone());
        run(&mut m, &mut l, &mut r);
        (m.band_gr_db()[1], m.band_sbc_db()[1])
    };
    let (off, _) = gr2(0.0, 0.0);
    let (on, corr) = gr2(1.0, 0.0);
    let (locked, lcorr) = gr2(1.0, 1.0);
    assert!(off > 15.0);
    // deviation from the mean (GR/5 * 4 of the 5 bands ...) is halved
    assert!(on < off - 4.0, "SBC on {on:.2} vs off {off:.2}");
    assert!(corr > 4.0);
    assert!(
        (locked - off).abs() < 0.1 && lcorr == 0.0,
        "locked band keeps its GR"
    );
}

#[test]
fn cmb_off_is_dry_and_cmb2_halves_independent() {
    use combinator::pos;
    let mut m = cmb(&[(pos::ON, 0.0), (pos::THRESH, -40.0)]);
    let x = sine(BAND2_HZ, 0.5, 4800);
    let (mut l, mut r) = (x.clone(), x.clone());
    run(&mut m, &mut l, &mut r);
    assert_eq!(l, x);
    let mut d = build(tok("CMB2"));
    // A heavily compressed, B off
    set(&mut *d, &[(11, -40.0), (29, 0.0)]);
    d.reset();
    let (mut l, mut r) = (x.clone(), x.clone());
    run(&mut *d, &mut l, &mut r);
    assert!(db(rms(&l[2400..]) / rms(&x[2400..])) < -6.0);
    assert_eq!(r, x);
    assert!(d.gain_reduction_db() > 6.0);
}

// ---- user scenes (fixtures/Rivers.scn, rivers-reaper.scn, riversxsam.scn) ----------------------------

#[test]
fn scene_settings_lim_and_des2() {
    // /fx/8 LIM `6.0 -1.0|-0.5 20 3 0.07 458 ON ON` (split stereo insert on buses 13/14)
    for gout in [-1.0f32, -0.5] {
        let mut m = build(tok("LIM"));
        set(
            &mut *m,
            &[
                (0, 6.0),
                (1, gout),
                (2, 20.0),
                (3, 3.0),
                (4, 0.07),
                (5, 458.0),
                (6, 1.0),
                (7, 1.0),
            ],
        );
        m.reset();
        let (mut l, mut r) = programme(96_000, 4);
        run(&mut *m, &mut l, &mut r);
        let ceil = x32_dsp::gain::db_to_lin(gout);
        assert!(peak(&l).max(peak(&r)) as f32 <= ceil * (1.0 + 1e-6));
        let mut tp = TruePeakMeter::new(2);
        tp.push_planar(&[&l, &r]);
        assert!(
            tp.peak_dbtp() <= gout as f64 + 0.1,
            "{:.3} dBTP",
            tp.peak_dbtp()
        );
        assert!(m.gain_reduction_db() > 0.0);
    }
    // /fx/4 DES2 `4.0 21.0 14.0 27.0 MALE MALE`: both halves (MALE bands 5 / 8.5 kHz) cut sibilance
    let mut d = build(tok("DES2"));
    set(
        &mut *d,
        &[
            (0, 4.0),
            (1, 21.0),
            (2, 14.0),
            (3, 27.0),
            (4, 1.0),
            (5, 1.0),
        ],
    );
    d.reset();
    let x = sine(8500.0, 0.2, 9600);
    let (mut l, mut r) = (x.clone(), x.clone());
    run(&mut *d, &mut l, &mut r);
    let (gl, gr) = (
        db(rms(&l[4800..]) / rms(&x[4800..])),
        db(rms(&r[4800..]) / rms(&x[4800..])),
    );
    assert!(
        gl < -3.0 && gr < gl,
        "A {gl:.2} dB, B {gr:.2} dB (B has more HIGH)"
    );
    // a vocal-range tone passes untouched once its (broadband) onset has gone by
    d.reset();
    let x = sine(300.0, 0.2, 24_000);
    let (mut l, mut r) = (x.clone(), x.clone());
    run(&mut *d, &mut l, &mut r);
    assert_eq!((&l[19_200..], &r[19_200..]), (&x[19_200..], &x[19_200..]));
    assert_eq!(d.gain_reduction_db(), 0.0);
}
