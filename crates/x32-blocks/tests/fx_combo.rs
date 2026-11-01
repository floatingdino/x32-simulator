//! FX family F7 (X041g): D/RV, CR/R, FL/R, D/CR, D/FL, MODD. The generic harness per type, then the
//! type-specific acceptance tests of docs/research/models.md section 9: each component behaves like
//! its standalone model at equivalent settings (delay section == DLY, chorus / flanger == CRS / FLNG,
//! chamber T60 within 15 % of Decay like CHAM), exact delay times for every Pattern / Factor, the X
//! patterns cross-feed, BALANCE extremes = pure first / second effect and the balance / mix laws,
//! X-FEED routes the delay into effect 2, MODD PAR vs SER and the AMB / CLUB / HALL decay ordering,
//! and the per-slot shared arena (memory per slot, clean start after a rack switch).

use x32_blocks::fx::harness::{check_type, light_rack, CountingAlloc, TypeCase};
use x32_blocks::fx::{FxModel, Registry, SlotArena, TypeSpec};
use x32_blocks::models::combo::{self, modd, pos, Combo, Kind, MODD_FACTORS, MODD_ROOMS, PATTERNS};
use x32_blocks::models::delay::{dly, StereoDelay};
use x32_blocks::models::modulation::{crs, flng, ModDelayFx};
use x32_blocks::models::reverb::{self, cham, Reverb};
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
fn drv_generic() {
    check_type(&TypeCase::new("D/RV").neutral(&[(pos::MIX, 0.0)]));
}
#[test]
fn crr_generic() {
    check_type(&TypeCase::new("CR/R").neutral(&[(pos::MIX, 0.0)]));
}
#[test]
fn flr_generic() {
    check_type(&TypeCase::new("FL/R").neutral(&[(pos::MIX, 0.0)]));
}
#[test]
fn dcr_generic() {
    check_type(&TypeCase::new("D/CR").neutral(&[(pos::MIX, 0.0)]));
}
#[test]
fn dfl_generic() {
    check_type(&TypeCase::new("D/FL").neutral(&[(pos::MIX, 0.0)]));
}
#[test]
fn modd_generic() {
    check_type(&TypeCase::new("MODD").neutral(&[(modd::MIX, 0.0)]));
}

#[test]
fn all_six_are_registered_stereo_types_of_fx1_4_without_latency() {
    for tok in combo::TOKENS {
        let s = TypeSpec::by_token(tok).unwrap();
        let m = Registry::build_stereo(s.number, FS, BLOCK);
        assert!(!m.is_stub(), "{tok} registered");
        assert_eq!(Registry::max_latency(s.number, FS, BLOCK), 0, "{tok}");
        assert!(
            (1..=4).all(|k| s.allowed_in(k)) && !s.allowed_in(5),
            "{tok}"
        );
    }
}

// ---- helpers ------------------------------------------------------------------------------------

fn set(m: &mut dyn FxModel, ps: &[(u16, f32)]) {
    for &(p, v) in ps {
        m.set_param(p, v);
    }
    m.commit();
}

fn with(kind: Kind, ps: &[(u16, f32)]) -> Combo {
    let mut m = Combo::new(kind, FS);
    set(&mut m, ps);
    m.reset();
    m
}

/// Process `l` / `r` in place in engine blocks.
fn run(m: &mut dyn FxModel, l: &mut [f32], r: &mut [f32]) {
    for (a, b) in l.chunks_mut(BLOCK).zip(r.chunks_mut(BLOCK)) {
        m.process(a, b);
    }
}

/// Output for `(xl, xr)` from a clean state, after a silent pre-roll that completes the input
/// fade-in after the reset ([`combo::INPUT_ONSET_S`]; every model under test gets the same).
fn render(m: &mut dyn FxModel, xl: &[f32], xr: &[f32]) -> (Vec<f32>, Vec<f32>) {
    m.reset();
    let pre = 2 * (combo::INPUT_ONSET_S * FS) as usize;
    let (mut a, mut b) = (vec![0.0f32; pre], vec![0.0f32; pre]);
    run(m, &mut a, &mut b);
    let (mut l, mut r) = (xl.to_vec(), xr.to_vec());
    run(m, &mut l, &mut r);
    (l, r)
}

fn impulse(n: usize) -> Vec<f32> {
    let mut x = vec![0.0f32; n];
    x[0] = 1.0;
    x
}

fn noise(n: usize, seed: u32) -> Vec<f32> {
    let mut s = seed;
    (0..n)
        .map(|_| {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((s >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0) * 0.5
        })
        .collect()
}

fn max_diff(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).fold(0f32, |m, (x, y)| m.max((x - y).abs()))
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0f32, |a, v| a.max(v.abs()))
}

fn argmax(x: &[f32]) -> usize {
    (0..x.len())
        .max_by(|&i, &j| x[i].abs().total_cmp(&x[j].abs()))
        .unwrap()
}

fn first_above(x: &[f32], th: f32) -> Option<usize> {
    x.iter().position(|v| v.abs() > th)
}

fn ms(v: f64) -> usize {
    (v * 1e-3 * FS).round() as usize
}

/// T60 in the octave band around `f0` from the Schroeder energy decay curve (linear fit -5..-35 dB;
/// as tests/fx_reverb.rs).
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

/// Mean of the 500 Hz / 1 kHz / 2 kHz octave T60s of both sides of an impulse response.
fn mid_t60(m: &mut dyn FxModel, secs: f64) -> f64 {
    let n = (secs * FS) as usize;
    let x = impulse(n);
    let (l, r) = render(m, &x, &x);
    let mut s = 0.0;
    for f in [500.0, 1000.0, 2000.0] {
        s += t60(&l, f) + t60(&r, f);
    }
    s / 6.0
}

// ---- delay section ------------------------------------------------------------------------------

/// D types at "delay only" (balance -100, mix 100) with no feedback filter.
fn delay_only(kind: Kind, time: f32, pattern: f32, feed: f32, fhc: f32) -> Combo {
    with(
        kind,
        &[
            (pos::TIME, time),
            (pos::PATTERN, pattern),
            (pos::FEEDBACK, feed),
            (pos::FEED_HC, fhc),
            (pos::XFEED, 0.0),
            (pos::BALANCE, -100.0),
            (pos::MIX, 100.0),
        ],
    )
}

#[test]
fn delay_section_is_dly_at_equivalent_settings() {
    // Pattern 1/2 (3) = DLY FactorL 1 (4) / FactorR 1/2 (2); 1/2X (10) = the same in Mode X
    let x = noise(48_000, 7);
    let y = noise(48_000, 8);
    for kind in [Kind::DelayReverb, Kind::DelayChorus, Kind::DelayFlanger] {
        for (pattern, mode) in [(3.0, 0.0), (10.0, 1.0)] {
            let mut c = delay_only(kind, 123.0, pattern, 60.0, 4000.0);
            let mut d = StereoDelay::new(FS);
            set(
                &mut d,
                &[
                    (dly::MIX, 100.0),
                    (dly::TIME, 123.0),
                    (dly::MODE, mode),
                    (dly::FACTOR_L, 4.0),
                    (dly::FACTOR_R, 2.0),
                    (dly::OFFSET, 0.0),
                    (dly::LC, 10.0),
                    (dly::HC, 20_000.0),
                    (dly::FEED_LC, 10.0),
                    (dly::FEED_L, 60.0),
                    (dly::FEED_R, 60.0),
                    (dly::FEED_HC, 4000.0),
                ],
            );
            let (cl, cr) = render(&mut c, &x, &y);
            let (dl, dr) = render(&mut d, &x, &y);
            let e = max_diff(&cl, &dl).max(max_diff(&cr, &dr));
            assert!(e <= 1e-6, "{kind:?} pattern {pattern}: {e}");
            assert!(peak(&cl[ms(123.0)..]) > 0.1);
        }
    }
}

#[test]
fn delay_times_are_exact_for_every_pattern() {
    let n = ms(1300.0);
    let x = impulse(n);
    for p in 0..14 {
        let mut m = delay_only(Kind::DelayReverb, 1000.0, p as f32, 0.0, 20_000.0);
        let ratio = PATTERNS[p % 7];
        let (l, r) = render(&mut m, &x, &x);
        let (tl, tr) = (ms(1000.0), (1000.0 * ratio * 1e-3 * FS).round() as usize);
        assert_eq!(m.delay_samples(), Some((tl, tr)), "pattern {p}");
        assert_eq!(argmax(&l), tl, "pattern {p} L");
        assert_eq!(argmax(&r), tr, "pattern {p} R");
        assert_eq!(l[tl], 1.0);
        assert_eq!(r[tr], 1.0);
        assert_eq!(m.cross_feedback(), p >= 7);
    }
}

#[test]
fn x_patterns_cross_the_feedback() {
    // impulse into L only; pattern 1 vs 1X at 50 % feedback
    let t = ms(100.0);
    let n = 4 * t;
    let (xl, xr) = (impulse(n), vec![0.0f32; n]);
    let mut st = delay_only(Kind::DelayReverb, 100.0, 6.0, 50.0, 20_000.0);
    let (l, r) = render(&mut st, &xl, &xr);
    assert_eq!(peak(&r), 0.0, "no crossing");
    assert!(
        (l[2 * t] - 0.5).abs() < 1e-6,
        "L repeats on L: {}",
        l[2 * t]
    );
    let mut x = delay_only(Kind::DelayReverb, 100.0, 13.0, 50.0, 20_000.0);
    let (l, r) = render(&mut x, &xl, &xr);
    assert_eq!(l[t], 1.0);
    assert!(
        (r[2 * t] - 0.5).abs() < 1e-6,
        "L echo feeds R: {}",
        r[2 * t]
    );
    assert!(l[2 * t].abs() < 1e-6);
    assert!((l[3 * t] - 0.25).abs() < 1e-6, "and back to L");
}

#[test]
fn feedback_decay_per_repeat_and_feed_hc() {
    let t = ms(50.0);
    let x = impulse(5 * t + 10);
    let mut m = delay_only(Kind::DelayChorus, 50.0, 6.0, 40.0, 20_000.0);
    let (l, _) = render(&mut m, &x, &x);
    for k in 1..=4 {
        let want = 0.4f32.powi(k - 1);
        assert!((l[k as usize * t] - want).abs() < 1e-5, "repeat {k}");
    }
    // a dark loop: the second repeat is smeared (1-pole LP), the first is not
    let mut m = delay_only(Kind::DelayChorus, 50.0, 6.0, 40.0, 1000.0);
    let (l, _) = render(&mut m, &x, &x);
    assert_eq!(l[t], 1.0);
    assert!(l[2 * t] < 0.4 * 0.5, "{}", l[2 * t]);
}

#[test]
fn modd_echoes_land_on_time_times_factor() {
    let x = impulse(ms(800.0));
    for (f, &ratio) in MODD_FACTORS.iter().enumerate() {
        let mut m = with(
            Kind::ModDelay,
            &[
                (modd::TIME, 300.0),
                (modd::FACTOR, f as f32),
                (modd::FEEDBACK, 0.0),
                (modd::DEPTH, 0.0),
                (modd::BALANCE, -100.0),
                (modd::MIX, 100.0),
            ],
        );
        let d = (300.0 * ratio * 1e-3 * FS).round() as usize;
        assert_eq!(m.delay_samples(), Some((d, d)));
        let (l, r) = render(&mut m, &x, &x);
        assert_eq!(argmax(&l), d, "factor {ratio}");
        assert_eq!(argmax(&r), d, "factor {ratio}");
        // the chorus's 10 Hz / 0.45 fs wet filters spread the click over a few samples
        assert!(l[d] > 0.5, "{}", l[d]);
    }
    // feedback repeats every Time x Factor (not Time x Factor - chorus delay)
    let mut m = with(
        Kind::ModDelay,
        &[
            (modd::TIME, 100.0),
            (modd::FEEDBACK, 50.0),
            (modd::FEED_LC, 10.0),
            (modd::FEED_HC, 20_000.0),
            (modd::DEPTH, 0.0),
            (modd::BALANCE, -100.0),
        ],
    );
    let t = ms(100.0);
    let (l, _) = render(&mut m, &impulse(4 * t), &impulse(4 * t));
    assert_eq!(argmax(&l[t + t / 2..]) + t + t / 2, 2 * t);
    assert!((l[2 * t] / l[t] - 0.5).abs() < 0.01, "{}", l[2 * t] / l[t]);
}

#[test]
fn modd_modulation_follows_depth_and_speed() {
    let mut m = with(Kind::ModDelay, &[(modd::DEPTH, 100.0), (modd::SPEED, 2.0)]);
    assert!((m.mod_core().lfo_rate_hz() - 2.0).abs() < 1e-6);
    let base = (combo::MODD_CHORUS_MS as f64 * 1e-3 * FS) as f32;
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    let (mut l, mut r) = (vec![0.0f32; 16], vec![0.0f32; 16]);
    for _ in 0..(FS as usize / 16) {
        m.process(&mut l, &mut r);
        let (a, _) = m.mod_core().current_delays();
        lo = lo.min(a);
        hi = hi.max(a);
    }
    // chorus swing +/- 50 % of the centre at depth 100
    assert!(
        (lo - 0.5 * base).abs() < 2.0 && (hi - 1.5 * base).abs() < 2.0,
        "{lo} {hi}"
    );
}

// ---- chamber ------------------------------------------------------------------------------------

/// The chamber alone: balance +100, X-Feed 0 (D/RV), mix 100, chorus / flanger still.
fn chamber_only(kind: Kind, decay: f32) -> Combo {
    let mut ps = vec![
        (pos::BALANCE, 100.0),
        (pos::MIX, 100.0),
        (pos::DECAY, decay),
        (pos::PRE_DELAY, 0.0),
        (pos::LO_CUT, 10.0),
        (pos::DAMP, 20_000.0),
    ];
    match kind {
        Kind::DelayReverb => ps.push((pos::XFEED, 0.0)),
        _ => ps.extend([(pos::MOD_DEPTH, 0.0), (pos::MOD_WAVE_FEED, 0.0)]),
    }
    with(kind, &ps)
}

#[test]
fn chamber_t60_tracks_decay_like_cham() {
    for decay in [0.5f32, 1.5, 4.0] {
        let secs = decay as f64 * 1.3 + 0.4;
        let mut c = Reverb::<8>::new(&cham::SPEC, FS);
        set(
            &mut c,
            &[
                (1, decay.max(0.3)),
                (0, 0.0),
                (6, 10.0),
                (7, 20_000.0),
                (3, 20_000.0),
            ],
        );
        let cham = mid_t60(&mut c, secs);
        for kind in [Kind::DelayReverb, Kind::ChorusReverb, Kind::FlangerReverb] {
            let mut m = chamber_only(kind, decay);
            let got = mid_t60(&mut m, secs);
            let err = got / decay as f64 - 1.0;
            eprintln!(
                "{kind:?} Decay {decay}: T60 {got:.3} s ({:+.1} %), CHAM {cham:.3} s",
                err * 100.0
            );
            assert!(err.abs() <= 0.15, "{kind:?} {decay}: {got}");
            assert!((got / cham - 1.0).abs() <= 0.15, "{kind:?} vs CHAM");
        }
    }
}

#[test]
fn chamber_size_damp_and_pre_delay() {
    // PreDelay delays the wet onset; Damp shortens the HF T60
    let x = impulse(ms(400.0));
    let mut m = chamber_only(Kind::DelayReverb, 1.0);
    set(&mut m, &[(pos::PRE_DELAY, 100.0)]);
    let (l, _) = render(&mut m, &x, &x);
    let on = first_above(&l, 1e-4).unwrap();
    assert!(on >= ms(100.0), "onset {on}");
    let mut m = chamber_only(Kind::DelayReverb, 2.0);
    let (l, _) = render(&mut m, &impulse(ms(3000.0)), &impulse(ms(3000.0)));
    let bright = t60(&l, 8000.0);
    set(&mut m, &[(pos::DAMP, 1000.0)]);
    let (l, _) = render(&mut m, &impulse(ms(3000.0)), &impulse(ms(3000.0)));
    let dark = t60(&l, 8000.0);
    assert!(dark < 0.6 * bright, "{dark} vs {bright}");
    // Size scales the chamber
    let small = with(Kind::DelayReverb, &[(pos::SIZE, 2.0)])
        .reverb_params()
        .scale;
    let big = with(Kind::DelayReverb, &[(pos::SIZE, 100.0)])
        .reverb_params()
        .scale;
    assert!((small - 0.25).abs() < 1e-6 && (big - 1.2).abs() < 1e-6);
}

// ---- chorus / flanger ---------------------------------------------------------------------------

#[test]
fn chorus_and_flanger_are_crs_and_flng_at_equivalent_settings() {
    let x = noise(24_000, 3);
    let y = noise(24_000, 4);
    let (speed, depth, delay, phase, wave, feed) = (1.3f32, 60.0f32, 12.0f32, 90.0f32, 40.0, -50.0);
    for kind in [
        Kind::ChorusReverb,
        Kind::DelayChorus,
        Kind::FlangerReverb,
        Kind::DelayFlanger,
    ] {
        let flanger = matches!(kind, Kind::FlangerReverb | Kind::DelayFlanger);
        let delay = if flanger { 4.0 } else { delay };
        let first = matches!(kind, Kind::ChorusReverb | Kind::FlangerReverb);
        let b = if first { 0u16 } else { pos::DMOD_SPEED };
        let wf = if flanger { feed } else { wave };
        let mut ps = vec![
            (b, speed),
            (b + 1, depth),
            (b + 2, delay),
            (b + 3, phase),
            (b + 4, wf),
            (pos::MIX, 100.0),
        ];
        if first {
            ps.push((pos::BALANCE, -100.0));
        } else {
            ps.extend([(pos::BALANCE, 100.0), (pos::XFEED, 0.0)]);
        }
        let mut m = with(kind, &ps);
        assert!(
            (m.mod_core().lfo_rate_hz() - speed as f64).abs() < 1e-6,
            "{kind:?}"
        );
        let mut s = if flanger {
            let mut f = ModDelayFx::flanger(FS);
            set(
                &mut f,
                &[
                    (flng::FEED, feed),
                    (flng::FEED_LC, 10.0),
                    (flng::FEED_HC, 20_000.0),
                ],
            );
            f
        } else {
            let mut c = ModDelayFx::chorus(FS);
            set(&mut c, &[(crs::WAVE, wave), (crs::SPREAD, 100.0)]);
            c
        };
        set(
            &mut s,
            &[
                (crs::SPEED, speed),
                (crs::WIDTH_L, depth),
                (crs::WIDTH_R, depth),
                (crs::DELAY_L, delay),
                (crs::DELAY_R, delay),
                (crs::MIX, 100.0),
                (crs::LO_CUT, 10.0),
                (crs::HI_CUT, 20_000.0),
                (crs::PHASE, phase),
            ],
        );
        let (al, ar) = render(&mut m, &x, &y);
        let (bl, br) = render(&mut s, &x, &y);
        let e = max_diff(&al, &bl).max(max_diff(&ar, &br));
        eprintln!("{kind:?} vs standalone: max diff {e:e}");
        assert!(e <= 1e-5, "{kind:?}: {e}");
    }
}

// ---- balance, mix, X-Feed -----------------------------------------------------------------------

fn bal_mix(kind: Kind) -> (u16, u16) {
    if kind == Kind::ModDelay {
        (modd::BALANCE, modd::MIX)
    } else {
        (pos::BALANCE, pos::MIX)
    }
}

const KINDS: [Kind; 6] = [
    Kind::DelayReverb,
    Kind::ChorusReverb,
    Kind::FlangerReverb,
    Kind::DelayChorus,
    Kind::DelayFlanger,
    Kind::ModDelay,
];

#[test]
fn balance_extremes_are_one_effect_and_the_law_is_linear() {
    let x = noise(24_000, 11);
    let y = noise(24_000, 12);
    for kind in KINDS {
        let (bp, mp) = bal_mix(kind);
        let out = |b: f32| {
            let mut m = with(kind, &[(bp, b), (mp, 100.0)]);
            (m.balance_gains(), render(&mut m, &x, &y))
        };
        let ((ga, gb), (al, ar)) = out(-100.0);
        assert_eq!((ga, gb), (1.0, 0.0));
        let ((ga, gb), (bl, br)) = out(100.0);
        assert_eq!((ga, gb), (0.0, 1.0));
        let (g, (cl, cr)) = out(0.0);
        assert_eq!(g, (1.0, 1.0), "centre: both at 0 dB");
        let (g, (dl, dr)) = out(-50.0);
        assert_eq!(g, (1.0, 0.5));
        let tol = 1e-4 * peak(&al).max(peak(&bl)).max(1.0);
        for i in 0..x.len() {
            assert!((cl[i] - (al[i] + bl[i])).abs() <= tol, "{kind:?} L {i}");
            assert!((cr[i] - (ar[i] + br[i])).abs() <= tol, "{kind:?} R {i}");
            assert!((dl[i] - (al[i] + 0.5 * bl[i])).abs() <= tol, "{kind:?} {i}");
            assert!((dr[i] - (ar[i] + 0.5 * br[i])).abs() <= tol, "{kind:?} {i}");
        }
        assert!(
            peak(&al[ms(400.0)..]) > 1e-3 && peak(&bl[ms(400.0)..]) > 1e-3,
            "{kind:?}"
        );
    }
}

#[test]
fn mix_is_a_linear_dry_wet_crossfade() {
    let x = noise(12_000, 21);
    let y = noise(12_000, 22);
    for kind in KINDS {
        let (_, mp) = bal_mix(kind);
        let (wl, wr) = render(&mut with(kind, &[(mp, 100.0)]), &x, &y);
        let (hl, hr) = render(&mut with(kind, &[(mp, 50.0)]), &x, &y);
        let (zl, zr) = render(&mut with(kind, &[(mp, 0.0)]), &x, &y);
        assert_eq!((zl.as_slice(), zr.as_slice()), (x.as_slice(), y.as_slice()));
        for i in 0..x.len() {
            assert!((hl[i] - 0.5 * (x[i] + wl[i])).abs() < 1e-5, "{kind:?} {i}");
            assert!((hr[i] - 0.5 * (y[i] + wr[i])).abs() < 1e-5, "{kind:?} {i}");
        }
    }
}

#[test]
fn x_feed_routes_the_delay_into_the_second_effect() {
    // B alone (balance +100); impulse: with X-Feed 0 B hears the input, with 100 only the delay
    let t = ms(300.0);
    let x = impulse(2 * t);
    for kind in [Kind::DelayReverb, Kind::DelayChorus, Kind::DelayFlanger] {
        let out = |xf: f32| {
            let mut m = with(
                kind,
                &[
                    (pos::TIME, 300.0),
                    (pos::PATTERN, 6.0),
                    (pos::FEEDBACK, 0.0),
                    (pos::BALANCE, 100.0),
                    (pos::XFEED, xf),
                    (pos::MIX, 100.0),
                ],
            );
            assert_eq!(m.xfeed(), xf / 100.0);
            render(&mut m, &x, &x).0
        };
        let par = out(0.0);
        let ser = out(100.0);
        let half = out(50.0);
        let on_par = first_above(&par, 1e-5).unwrap();
        let on_ser = first_above(&ser, 1e-5).unwrap();
        eprintln!("{kind:?}: B onset {on_par} (X-Feed 0) / {on_ser} (100)");
        assert!(on_par < ms(150.0), "{kind:?} {on_par}");
        assert!(on_ser >= t, "{kind:?} {on_ser}");
        // linear in X-Feed: 50 % = half of each
        for i in 0..x.len() {
            assert!(
                (half[i] - 0.5 * (par[i] + ser[i])).abs() < 1e-5,
                "{kind:?} {i}"
            );
        }
    }
}

#[test]
fn chorus_and_flanger_reverbs_run_in_series() {
    // the chamber hears the chorus output: a longer chorus delay moves the chamber's onset
    let x = impulse(ms(200.0));
    for kind in [Kind::ChorusReverb, Kind::FlangerReverb] {
        let onset = |d: f32| {
            let mut m = chamber_only(kind, 1.0);
            set(&mut m, &[(pos::MOD_DELAY, d)]);
            let (l, _) = render(&mut m, &x, &x);
            first_above(&l, 1e-5).unwrap()
        };
        let (a, b) = (onset(0.5), onset(15.0));
        assert!(b > a + ms(10.0), "{kind:?}: {a} -> {b}");
        assert_eq!(with(kind, &[]).xfeed(), 1.0);
    }
}

#[test]
fn modd_serial_feeds_the_reverb_from_the_delay_parallel_from_the_input() {
    let t = ms(400.0);
    let x = impulse(2 * t);
    let out = |serial: f32| {
        let mut m = with(
            Kind::ModDelay,
            &[
                (modd::TIME, 400.0),
                (modd::SERIAL, serial),
                (modd::BALANCE, 100.0),
                (modd::MIX, 100.0),
                (modd::RTYPE, 1.0),
            ],
        );
        render(&mut m, &x, &x).0
    };
    let (par, ser) = (out(0.0), out(1.0));
    let early = |y: &[f32]| peak(&y[..t - ms(5.0)]);
    assert!(early(&par) > 1e-3, "PAR: reverb of the input");
    assert!(
        early(&ser) < 1e-6,
        "SER: reverb only after the echo, {}",
        early(&ser)
    );
    assert!(peak(&ser[t..]) > 1e-3);
}

#[test]
fn modd_reverb_types_order_their_decay() {
    let mut got = [0.0; 3];
    for (k, room) in MODD_ROOMS.iter().enumerate() {
        let mut m = with(
            Kind::ModDelay,
            &[
                (modd::SERIAL, 0.0),
                (modd::RTYPE, k as f32),
                (modd::DECAY, 5.0),
                (modd::DAMP, 20_000.0),
                (modd::BALANCE, 100.0),
                (modd::MIX, 100.0),
            ],
        );
        let want = room.t60_per_unit as f64 * 5.0;
        got[k] = mid_t60(&mut m, want * 1.3 + 0.4);
        eprintln!("MODD rtype {k}: T60 {:.3} s (want {want:.3})", got[k]);
        assert!((got[k] / want - 1.0).abs() <= 0.15, "rtype {k}");
    }
    assert!(got[0] < got[1] && got[1] < got[2], "{got:?}");
}

// ---- arena --------------------------------------------------------------------------------------

#[test]
fn combos_share_the_slot_arena_and_report_memory_per_slot() {
    let mut max_other = 0;
    for s in TypeSpec::all().iter().filter(|s| s.allowed_in(1)) {
        if Registry::topology(s.number) != x32_blocks::fx::registry::Topology::Stereo {
            continue;
        }
        let n = Registry::build_stereo(s.number, FS, BLOCK).arena_len();
        if combo::TOKENS.contains(&s.token) {
            let mem = n as f64 * 4.0 / 1e6;
            eprintln!("{}: {n} samples ({mem:.2} MB) of arena at 48 kHz", s.token);
            assert!(n > 0 && mem < 2.5, "{}", s.token);
        } else {
            max_other = max_other.max(n);
        }
    }
    let combo_max = combo::TOKENS
        .iter()
        .map(|t| {
            Registry::build_stereo(TypeSpec::by_token(t).unwrap().number, FS, BLOCK).arena_len()
        })
        .max()
        .unwrap();
    eprintln!(
        "FX 1-4 slot arena: {:.2} MB (other types alone: {:.2} MB)",
        combo_max.max(max_other) as f64 * 4.0 / 1e6,
        max_other as f64 * 4.0 / 1e6
    );
}

#[test]
fn parts_in_one_arena_start_clean_after_another_type_used_it() {
    // D/RV (lines + chamber) and HALL share an arena; HALL fills it, D/RV must then be silent on silence
    let mut d = Combo::new(Kind::DelayReverb, FS);
    let mut h = Reverb::<16>::new(&reverb::hall::SPEC, FS);
    let arena = SlotArena::new(d.arena_len().max(h.arena_len()));
    // SAFETY: one model runs at a time in this test.
    unsafe {
        d.attach_arena(arena.clone());
        h.attach_arena(arena);
    }
    let x = noise(ms(500.0), 5);
    let (mut l, mut r) = (x.clone(), x.clone());
    run(&mut d, &mut l, &mut r);
    let (mut l, mut r) = (x.clone(), x.clone());
    run(&mut h, &mut l, &mut r);
    // D/RV again, without a reset: it notices the arena changed hands
    let (mut l, mut r) = (vec![0.0f32; 4096], vec![0.0f32; 4096]);
    run(&mut d, &mut l, &mut r);
    assert_eq!(peak(&l).max(peak(&r)), 0.0);
    // and it still works afterwards
    let (mut l, mut r) = (impulse(ms(300.0)), impulse(ms(300.0)));
    run(&mut d, &mut l, &mut r);
    assert!(peak(&l) > 0.1);
}

#[test]
fn rack_switch_between_a_reverb_and_a_combo_starts_clean() {
    let spec = |t: &str| TypeSpec::by_token(t).unwrap();
    let (hall, drv) = (spec("HALL").number, spec("D/RV").number);
    let rack = light_rack(hall, drv);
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
    for (from, to) in [(hall, drv), (drv, hall)] {
        select(from);
        let mut y = Vec::new();
        for _ in 0..200 {
            block(1.0, &mut y);
        }
        assert!(peak(&y[100 * BLOCK..]) > 0.01, "{from} runs");
        select(to);
        let mut y = Vec::new();
        for _ in 0..40 {
            block(0.0, &mut y);
        }
        assert_eq!(rack.current_type(0), Some(to));
        assert!(
            y[30 * BLOCK..].iter().all(|&v| v == 0.0),
            "{to} must start from silence: {}",
            peak(&y[30 * BLOCK..])
        );
    }
}

#[test]
fn a_reset_onto_a_running_signal_echoes_no_step() {
    // a type switch starts the model on a running signal (here a 100 Hz sine at its peak): the
    // echo, 500 ms later, must not repeat that step (the input fades in after a reset)
    let t = ms(500.0);
    let sig: Vec<f32> = (0..2 * t)
        .map(|i| 0.25 * (2.0 * std::f32::consts::PI * 100.0 * i as f32 / FS as f32).cos())
        .collect();
    for kind in [Kind::DelayReverb, Kind::DelayChorus, Kind::DelayFlanger] {
        let mut m = delay_only(kind, 500.0, 6.0, 0.0, 20_000.0);
        m.reset();
        let (mut l, mut r) = (sig.clone(), sig.clone());
        run(&mut m, &mut l, &mut r);
        let step = (t - 4..t + 8)
            .map(|i| (l[i] - l[i - 1]).abs())
            .fold(0f32, f32::max);
        let slope = 0.25 * 2.0 * std::f32::consts::PI * 100.0 / FS as f32;
        assert!(
            step <= 2.0 * slope,
            "{kind:?}: echo step {step} (sine slope {slope})"
        );
        assert!(peak(&l[t + ms(20.0)..]) > 0.2, "{kind:?}: echo");
    }
}
