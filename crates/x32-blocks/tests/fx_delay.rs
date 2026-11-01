//! Delay family (X041d): the generic harness per type and the models.md section 9 F4 checks:
//! tap times = TIME x FACTOR (+ offset) to the sample, feedback decay per repeat, ST / X / M
//! routing, X-Feed / Mono / Dry of the tap delays, feedback filter corners, click- and
//! pitch-free time changes, O(1) reset.

use x32_blocks::fx::harness::{check_type, count_allocs, CountingAlloc, TypeCase, BLOCK, FS};
use x32_blocks::fx::FxModel;
use x32_blocks::models::delay::{
    dly, ms_to_samples, StereoDelay, TapDelay, LAYOUT_3TAP, LAYOUT_4TAP, XFADE_S,
};

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

// factor enum indices
const F_1_4: f32 = 0.0;
const F_3_8: f32 = 1.0;
const F_1_2: f32 = 2.0;
const F_2_3: f32 = 3.0;
const F_1: f32 = 4.0;
const F_4_3: f32 = 5.0;
const F_3_2: f32 = 6.0;
const F_2: f32 = 7.0;
const F_3: f32 = 8.0;

// ---------------------------------------------------------------------------------------------
// generic harness
// ---------------------------------------------------------------------------------------------

#[test]
fn dly_passes_the_generic_harness() {
    // Mix 0 % is bit-exact dry
    check_type(&TypeCase::new("DLY").neutral(&[(dly::MIX, 0.0)]));
}

#[test]
fn three_tap_passes_the_generic_harness() {
    // Dry ON with every tap gain at 0 is bit-exact dry
    check_type(&TypeCase::new("3TAP").neutral(&[(14, 1.0), (1, 0.0), (7, 0.0), (10, 0.0)]));
}

#[test]
fn four_tap_passes_the_generic_harness() {
    check_type(&TypeCase::new("4TAP").neutral(&[
        (14, 1.0),
        (1, 0.0),
        (7, 0.0),
        (9, 0.0),
        (11, 0.0),
    ]));
}

// ---------------------------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------------------------

fn set(m: &mut dyn FxModel, ps: &[(u16, f32)]) {
    for &(p, v) in ps {
        m.set_param(p, v);
    }
    m.commit();
    m.reset();
}

/// Run `n` samples of `(l(i), r(i))` through `m` in harness blocks; returns the outputs.
fn render(
    m: &mut dyn FxModel,
    n: usize,
    l_in: impl Fn(usize) -> f32,
    r_in: impl Fn(usize) -> f32,
) -> (Vec<f32>, Vec<f32>) {
    let (mut yl, mut yr) = (Vec::with_capacity(n), Vec::with_capacity(n));
    let mut i0 = 0;
    while i0 < n {
        let len = BLOCK.min(n - i0);
        let mut l: Vec<f32> = (i0..i0 + len).map(&l_in).collect();
        let mut r: Vec<f32> = (i0..i0 + len).map(&r_in).collect();
        m.process(&mut l, &mut r);
        yl.extend_from_slice(&l);
        yr.extend_from_slice(&r);
        i0 += len;
    }
    (yl, yr)
}

fn imp(i: usize) -> f32 {
    (i == 0) as u8 as f32
}

fn zero(_: usize) -> f32 {
    0.0
}

/// Indices and values of the non-zero samples.
fn spikes(y: &[f32]) -> Vec<(usize, f32)> {
    y.iter()
        .enumerate()
        .filter(|(_, v)| v.abs() > 1e-9)
        .map(|(i, &v)| (i, v))
        .collect()
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-5
}

/// `y`'s spikes are exactly at `want`'s positions with `want`'s values (to 1e-5).
fn expect(y: &[f32], want: &[(usize, f32)]) {
    let s = spikes(y);
    assert_eq!(s.len(), want.len(), "{s:?} vs {want:?}");
    for (&(i, v), &(wi, wv)) in s.iter().zip(want) {
        assert!(i == wi && close(v, wv), "{s:?} vs {want:?}");
    }
}

/// A DLY with output and feedback filters bypassed, Mix 100 %, no feedback, offset 0.
fn clean_dly(extra: &[(u16, f32)]) -> StereoDelay {
    let mut d = StereoDelay::new(FS);
    set(
        &mut d,
        &[
            (dly::MIX, 100.0),
            (dly::OFFSET, 0.0),
            (dly::LC, 10.0),
            (dly::HC, 20_000.0),
            (dly::FEED_LC, 10.0),
            (dly::FEED_HC, 20_000.0),
            (dly::FEED_L, 0.0),
            (dly::FEED_R, 0.0),
            (dly::MODE, 0.0),
        ],
    );
    set(&mut d, extra);
    d
}

/// 3TAP / 4TAP with filters bypassed, no feedback, Dry OFF.
fn clean_taps(layout_4: bool, extra: &[(u16, f32)]) -> TapDelay {
    let (mut t, lay) = if layout_4 {
        (TapDelay::four(FS), &LAYOUT_4TAP)
    } else {
        (TapDelay::three(FS), &LAYOUT_3TAP)
    };
    set(
        &mut t,
        &[
            (lay.lc, 10.0),
            (lay.hc, 20_000.0),
            (lay.feedback, 0.0),
            (lay.dry, 0.0),
            (lay.mono, 0.0),
            (lay.xfeed, 0.0),
        ],
    );
    set(&mut t, extra);
    t
}

fn smp(ms: f64) -> usize {
    ms_to_samples(ms, FS)
}

/// |DFT| of `y` at `f` Hz.
fn dft_mag(y: &[f32], f: f64) -> f64 {
    let w = 2.0 * std::f64::consts::PI * f / FS;
    let (mut re, mut im) = (0.0, 0.0);
    for (i, &v) in y.iter().enumerate() {
        re += v as f64 * (w * i as f64).cos();
        im -= v as f64 * (w * i as f64).sin();
    }
    (re * re + im * im).sqrt()
}

// ---------------------------------------------------------------------------------------------
// DLY
// ---------------------------------------------------------------------------------------------

#[test]
fn dly_tap_times_are_time_times_factor_to_the_sample() {
    let cases: &[(f32, f32, f32, f32)] = &[
        // time ms, factor L, factor R, offset ms
        (100.0, F_1_2, F_3, 0.0),
        (223.0, F_2_3, F_4_3, 0.0),
        (500.0, F_1_4, F_3_8, 0.0),
        (60.0, F_1, F_2, 0.0),
        (300.0, F_3_2, F_1, 13.0),
        (300.0, F_1, F_1, -40.0),
        (1.0, F_1_4, F_3, 100.0),
    ];
    let fac = [0.25, 0.375, 0.5, 2.0 / 3.0, 1.0, 4.0 / 3.0, 1.5, 2.0, 3.0];
    for &(t, fl, fr, off) in cases {
        let mut d = clean_dly(&[
            (dly::TIME, t),
            (dly::FACTOR_L, fl),
            (dly::FACTOR_R, fr),
            (dly::OFFSET, off),
        ]);
        let el = t as f64 * fac[fl as usize] + (-off as f64).max(0.0);
        let er = t as f64 * fac[fr as usize] + (off as f64).max(0.0);
        let n = smp(el.max(er)) + 100;
        let (yl, yr) = render(&mut d, n, imp, imp);
        assert_eq!(
            spikes(&yl),
            vec![(smp(el), 1.0)],
            "L, case {t} {fl} {fr} {off}"
        );
        assert_eq!(
            spikes(&yr),
            vec![(smp(er), 1.0)],
            "R, case {t} {fl} {fr} {off}"
        );
        assert_eq!(d.delay_samples(), (smp(el), smp(er)));
    }
    // the longest: 3000 ms x 3 + 100 ms offset
    let d = clean_dly(&[
        (dly::TIME, 3000.0),
        (dly::FACTOR_R, F_3),
        (dly::OFFSET, 100.0),
    ]);
    assert_eq!(d.delay_samples(), (smp(3000.0), smp(9100.0)));
}

#[test]
fn dly_feedback_decays_by_feed_per_repeat() {
    for feed in [30.0f32, 50.0, 90.0] {
        let mut d = clean_dly(&[
            (dly::TIME, 50.0),
            (dly::FEED_L, feed),
            (dly::FEED_R, feed / 2.0),
        ]);
        let t = smp(50.0);
        let (yl, yr) = render(&mut d, t * 6 + 10, imp, imp);
        for (y, g) in [(&yl, feed / 100.0), (&yr, feed / 200.0)] {
            let s = spikes(y);
            assert_eq!(s.len(), 6, "feed {feed}: {s:?}");
            for (n, &(i, v)) in s.iter().enumerate() {
                assert_eq!(i, t * (n + 1));
                assert!(close(v, g.powi(n as i32)), "feed {feed} repeat {n}: {v}");
            }
        }
    }
}

#[test]
fn dly_modes_route_stereo_cross_and_mono() {
    let t = smp(40.0);
    let base = [(dly::TIME, 40.0), (dly::FEED_L, 50.0), (dly::FEED_R, 50.0)];
    // ST: an impulse on L stays on L
    let mut d = clean_dly(&base);
    let (yl, yr) = render(&mut d, t * 4 + 10, imp, zero);
    assert_eq!(spikes(&yl).len(), 4);
    assert!(spikes(&yr).is_empty());
    // X: ping-pong, L at T, R at 2T, L at 3T ...
    let mut d = clean_dly(&base);
    set(&mut d, &[(dly::MODE, 1.0)]);
    let (yl, yr) = render(&mut d, t * 4 + 10, imp, zero);
    assert_eq!(spikes(&yl), vec![(t, 1.0), (3 * t, 0.25)]);
    assert_eq!(spikes(&yr), vec![(2 * t, 0.5), (4 * t, 0.125)]);
    // M: the input sum (L+R)/2 reaches both lines
    let mut d = clean_dly(&[(dly::TIME, 40.0), (dly::MODE, 2.0), (dly::FACTOR_R, F_2)]);
    let (yl, yr) = render(&mut d, 2 * t + 10, imp, zero);
    assert_eq!(spikes(&yl), vec![(t, 0.5)]);
    assert_eq!(spikes(&yr), vec![(2 * t, 0.5)]);
}

#[test]
fn dly_mix_is_a_linear_dry_wet_crossfade() {
    let t = smp(10.0);
    let mut d = clean_dly(&[(dly::TIME, 10.0), (dly::MIX, 50.0)]);
    let (yl, _) = render(&mut d, t + 10, imp, imp);
    assert_eq!(spikes(&yl), vec![(0, 0.5), (t, 0.5)]);
    let mut d = clean_dly(&[(dly::TIME, 10.0), (dly::MIX, 0.0)]);
    let (yl, _) = render(&mut d, t + 10, imp, imp);
    assert_eq!(spikes(&yl), vec![(0, 1.0)]);
}

#[test]
fn dly_feedback_filter_corners() {
    // second repeat / first repeat = FEED x HP1(FeedLC) x LP1(FeedHC): -3.01 dB at each corner
    let t = smp(100.0);
    let ratio_db = |flc: f32, fhc: f32, f: f64| {
        let mut d = clean_dly(&[
            (dly::TIME, 100.0),
            (dly::FEED_L, 100.0),
            (dly::FEED_LC, flc),
            (dly::FEED_HC, fhc),
        ]);
        let (yl, _) = render(&mut d, 3 * t, imp, zero);
        let e1 = dft_mag(&yl[t - 10..2 * t - 10], f);
        let e2 = dft_mag(&yl[2 * t - 10..3 * t - 10], f);
        20.0 * (e2 / e1 / 0.99).log10()
    };
    let hc = ratio_db(10.0, 2000.0, 2000.0);
    assert!((hc + 3.01).abs() < 0.1, "FeedHC corner {hc}");
    assert!(ratio_db(10.0, 2000.0, 100.0).abs() < 0.1, "FeedHC passband");
    let lc = ratio_db(200.0, 20_000.0, 200.0);
    assert!((lc + 3.01).abs() < 0.1, "FeedLC corner {lc}");
    assert!(
        ratio_db(200.0, 20_000.0, 5000.0).abs() < 0.1,
        "FeedLC passband"
    );
}

#[test]
fn dly_output_cuts_are_12_db_per_octave_butterworth() {
    let t = smp(20.0);
    let gain_db = |lc: f32, hc: f32, f: f64| {
        let mut d = clean_dly(&[(dly::TIME, 20.0), (dly::LC, lc), (dly::HC, hc)]);
        let (yl, _) = render(&mut d, t + 4000, imp, zero);
        20.0 * dft_mag(&yl[t..], f).log10()
    };
    assert!((gain_db(10.0, 2000.0, 2000.0) + 3.01).abs() < 0.05);
    assert!(
        (gain_db(10.0, 2000.0, 4000.0) + 12.3).abs() < 0.5,
        "2nd order"
    );
    assert!((gain_db(100.0, 20_000.0, 100.0) + 3.01).abs() < 0.05);
    assert!(gain_db(100.0, 20_000.0, 1000.0).abs() < 0.05);
}

/// Largest sample-to-sample step of `y[a..b]`.
fn max_step(y: &[f32], a: usize, b: usize) -> f32 {
    y[a..b]
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn dly_time_change_crossfades_without_clicks_or_pitch() {
    let f = 440.0;
    let sine = move |i: usize| 0.5 * (2.0 * std::f32::consts::PI * f * i as f32 / FS as f32).sin();
    let mut d = clean_dly(&[(dly::TIME, 300.0)]);
    // long enough that the line holds signal at the later, longer time
    let (mut yl, _) = render(&mut d, smp(1500.0), sine, sine);
    let steady = max_step(&yl, smp(320.0), yl.len());
    // jump 300 -> 1000 ms (a glide would sweep the pitch), then 1000 -> 37 ms
    let mut at = Vec::new();
    for t in [1000.0f32, 37.0] {
        d.set_param(dly::TIME, t);
        d.commit();
        at.push(yl.len());
        let off = yl.len();
        let (y, _) = render(&mut d, smp(1200.0), |i| sine(i + off), |i| sine(i + off));
        yl.extend_from_slice(&y);
    }
    for &a in &at {
        let fade = (XFADE_S * FS) as usize;
        let step = max_step(&yl, a - 1, a + fade + 2);
        assert!(step <= steady * 1.01, "click: {step} > {steady}");
        // after the fade, a pure 440 Hz again (no pitch residue): the sine's own step
        let after = max_step(&yl, a + fade + 2, a + fade + 2000);
        assert!(
            (after - steady).abs() < steady * 0.01,
            "{after} vs {steady}"
        );
    }
    // the new times are exact
    let (dl, _) = d.delay_samples();
    assert_eq!(dl, smp(37.0));
}

#[test]
fn dly_time_changes_during_a_fade_queue() {
    let mut d = clean_dly(&[(dly::TIME, 100.0)]);
    render(&mut d, 10, imp, imp);
    for t in [200.0, 300.0, 400.0] {
        d.set_param(dly::TIME, t);
        d.commit();
        render(&mut d, 64, zero, zero);
    }
    // two fades later the head sits at the last target
    render(&mut d, 2 * (XFADE_S * FS) as usize + 64, zero, zero);
    let mut probe = clean_dly(&[(dly::TIME, 400.0)]);
    assert_eq!(d.delay_samples(), probe.delay_samples());
    // and a fresh impulse comes back at 400 ms
    d.reset();
    probe.reset();
    let (a, _) = render(&mut d, smp(400.0) + 10, imp, imp);
    assert_eq!(spikes(&a), vec![(smp(400.0), 1.0)]);
}

#[test]
fn reset_is_constant_time_and_silent() {
    let mut d = StereoDelay::new(FS);
    let noise = |i: usize| ((i * 7919 % 1000) as f32 / 500.0) - 1.0;
    render(&mut d, 3 * 48_000, noise, noise);
    assert_eq!(count_allocs(|| d.reset()), 0);
    // best of 5 batches of 200 (preemption under machine load only adds time, X064): 200 full
    // clears of two 2 MB lines would take far longer than this
    let best = (0..5)
        .map(|_| {
            let t0 = std::time::Instant::now();
            for _ in 0..200 {
                d.reset();
            }
            t0.elapsed()
        })
        .min()
        .unwrap();
    assert!(best.as_millis() < 10, "{best:?}");
    let (yl, yr) = render(&mut d, 10 * 48_000, zero, zero);
    assert!(yl.iter().chain(&yr).all(|&v| v == 0.0));
}

// ---------------------------------------------------------------------------------------------
// 3TAP / 4TAP
// ---------------------------------------------------------------------------------------------

#[test]
fn three_tap_times_gains_and_pans() {
    // base 120 ms 100 % centre; A 4/3 50 % hard left; B 3/2 60 % hard right (the defaults' layout)
    let mut t = clean_taps(
        false,
        &[
            (0, 120.0),
            (1, 100.0),
            (2, 0.0),
            (6, F_4_3),
            (7, 50.0),
            (8, -100.0),
            (9, F_3_2),
            (10, 60.0),
            (11, 100.0),
        ],
    );
    let (b, a, c) = (smp(120.0), smp(160.0), smp(180.0));
    assert_eq!(t.delay_samples(), &[b, a, c]);
    let (yl, yr) = render(&mut t, c + 10, imp, imp);
    expect(&yl, &[(b, 1.0), (a, 0.5)]);
    expect(&yr, &[(b, 1.0), (c, 0.6)]);
    // pan +50 %: left at -6 dB (balance), right at 0 dB
    let mut t = clean_taps(false, &[(0, 50.0), (2, 50.0), (7, 0.0), (10, 0.0)]);
    let (yl, yr) = render(&mut t, smp(50.0) + 10, imp, imp);
    assert_eq!(spikes(&yl), vec![(smp(50.0), 0.5)]);
    assert_eq!(spikes(&yr), vec![(smp(50.0), 1.0)]);
}

#[test]
fn three_tap_feedback_xfeed_mono_and_dry() {
    let only_base = [(0u16, 30.0f32), (7, 0.0), (10, 0.0), (3, 50.0)];
    let p = smp(30.0);
    // feedback from the base tap: repeats every TIME, x0.5 each
    let mut t = clean_taps(false, &only_base);
    let (yl, yr) = render(&mut t, 4 * p + 10, imp, zero);
    assert_eq!(
        spikes(&yl),
        vec![(p, 1.0), (2 * p, 0.5), (3 * p, 0.25), (4 * p, 0.125)]
    );
    assert!(spikes(&yr).is_empty());
    // X-Feed: repeats alternate sides
    let mut t = clean_taps(false, &only_base);
    set(&mut t, &[(12, 1.0)]);
    let (yl, yr) = render(&mut t, 4 * p + 10, imp, zero);
    assert_eq!(spikes(&yl), vec![(p, 1.0), (3 * p, 0.25)]);
    assert_eq!(spikes(&yr), vec![(2 * p, 0.5), (4 * p, 0.125)]);
    // Mono: (L+R)/2 into both lines
    let mut t = clean_taps(false, &[(0, 30.0), (7, 0.0), (10, 0.0), (13, 1.0)]);
    let (yl, yr) = render(&mut t, p + 10, imp, zero);
    assert_eq!(spikes(&yl), vec![(p, 0.5)]);
    assert_eq!(spikes(&yr), vec![(p, 0.5)]);
    // Dry ON adds the input
    let mut t = clean_taps(false, &[(0, 30.0), (7, 0.0), (10, 0.0), (14, 1.0)]);
    let (yl, _) = render(&mut t, p + 10, imp, zero);
    assert_eq!(spikes(&yl), vec![(0, 1.0), (p, 1.0)]);
}

#[test]
fn four_tap_rhythm_times_and_spread() {
    // 200 ms: base, A 1/4, B 3/8, C 3 (a rhythm around the base); Spread 6 = full width
    let mut t = clean_taps(
        true,
        &[
            (0, 200.0),
            (1, 100.0),
            (5, 6.0),
            (6, F_1_4),
            (7, 80.0),
            (8, F_3_8),
            (9, 60.0),
            (10, F_3),
            (11, 40.0),
        ],
    );
    let (b, a, bb, c) = (smp(200.0), smp(50.0), smp(75.0), smp(600.0));
    assert_eq!(t.delay_samples(), &[b, a, bb, c]);
    // pans -1, -1/3, +1/3, +1
    let (yl, yr) = render(&mut t, c + 10, imp, imp);
    let r3 = 2.0 / 3.0;
    let want_l = [(a, 0.8), (bb, 0.6 * r3), (b, 1.0)];
    let want_r = [(a, 0.8 * r3), (bb, 0.6), (c, 0.4)];
    let (sl, sr) = (spikes(&yl), spikes(&yr));
    assert_eq!(sl.len(), want_l.len(), "{sl:?}");
    assert_eq!(sr.len(), want_r.len(), "{sr:?}");
    for ((i, v), (wi, wv)) in sl.iter().zip(want_l).chain(sr.iter().zip(want_r)) {
        assert_eq!(*i, wi);
        assert!(close(*v, wv), "{v} vs {wv} at {i}");
    }
    // Spread 0: every tap centred, both sides equal
    let mut t = clean_taps(true, &[(0, 100.0), (5, 0.0)]);
    let (yl, yr) = render(&mut t, smp(160.0), imp, imp);
    assert_eq!(yl, yr);
    assert_eq!(spikes(&yl).len(), 3, "defaults: A 4/3, B 1 (= base), C 3/2");
}

#[test]
fn four_tap_feedback_repeats_the_whole_pattern() {
    // base 100 ms feeding back 50 %: the A tap (x 4/3) repeats 100 ms later at half level
    let mut t = clean_taps(
        true,
        &[
            (0, 100.0),
            (1, 0.0),
            (2, 50.0),
            (5, 0.0),
            (6, F_4_3),
            (7, 100.0),
            (9, 0.0),
            (11, 0.0),
        ],
    );
    let (yl, _) = render(&mut t, smp(340.0), imp, imp);
    let a = smp(400.0 / 3.0);
    assert_eq!(
        spikes(&yl),
        vec![(a, 1.0), (a + smp(100.0), 0.5), (a + smp(200.0), 0.25)]
    );
}

#[test]
fn tap_time_change_is_click_free() {
    let f = 300.0;
    let sine = move |i: usize| 0.5 * (2.0 * std::f32::consts::PI * f * i as f32 / FS as f32).sin();
    let mut t = clean_taps(false, &[(0, 200.0), (7, 0.0), (10, 0.0)]);
    let (mut yl, _) = render(&mut t, smp(400.0), sine, sine);
    let steady = max_step(&yl, smp(220.0), yl.len());
    t.set_param(0, 900.0);
    t.set_param(6, F_2);
    t.commit();
    let at = yl.len();
    let (y, _) = render(&mut t, smp(100.0), |i| sine(i + at), |i| sine(i + at));
    yl.extend_from_slice(&y);
    let step = max_step(&yl, at - 1, yl.len());
    assert!(step <= steady * 1.01, "click: {step} > {steady}");
}

#[test]
fn tap_lc_hc_darken_each_repeat() {
    // HC 1 kHz in the line: repeat n is low-passed n times (-3 dB per pass at the corner)
    let p = smp(100.0);
    let mut t = clean_taps(
        false,
        &[(0, 100.0), (7, 0.0), (10, 0.0), (3, 100.0), (5, 1000.0)],
    );
    let (yl, _) = render(&mut t, 3 * p, imp, zero);
    let e1 = dft_mag(&yl[p - 10..2 * p - 10], 1000.0);
    let e2 = dft_mag(&yl[2 * p - 10..3 * p - 10], 1000.0);
    let lo1 = dft_mag(&yl[p - 10..2 * p - 10], 50.0);
    assert!((20.0 * e1.log10() + 3.01).abs() < 0.05, "first pass");
    assert!(
        (20.0 * (e2 / e1 / 0.99).log10() + 3.01).abs() < 0.1,
        "second pass"
    );
    assert!((20.0 * lo1.log10()).abs() < 0.05);
}
