//! Modulation family (X041e): the generic harness per type and the models.md section 9 F5
//! checks: LFO rate = Speed (spectral peak of the modulated delay / break frequency), depth =
//! Width, L/R phase offset = Phase, flanger delay bounds and feedback polarity (comb peaks at
//! `k/d` vs `(k+1/2)/d`), phaser notch count `Stages/2` at the closed-form positions and its
//! envelope modulation, DIMC button table (15 combinations), M/ST input and mono-sum cancellation.

use std::f64::consts::PI;

use x32_blocks::fx::harness::{check_type, CountingAlloc, TypeCase, BLOCK, FS};
use x32_blocks::fx::FxModel;
use x32_blocks::models::modulation::{
    crs, dim_modulation, dimc, flng, phas, phaser_base_hz, DimensionChorus, ModDelayCore,
    ModDelayFx, ModDelaySettings, ModKind, Phaser, CHORUS_SWING, DIM_BASE_MS, DIM_BUTTONS,
    FLANGE_SWING,
};

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

// ---------------------------------------------------------------------------------------------
// generic harness
// ---------------------------------------------------------------------------------------------

#[test]
fn crs_passes_the_generic_harness() {
    check_type(&TypeCase::new("CRS").neutral(&[(crs::MIX, 0.0)]));
}

#[test]
fn flng_passes_the_generic_harness() {
    check_type(&TypeCase::new("FLNG").neutral(&[(flng::MIX, 0.0)]));
}

#[test]
fn phas_passes_the_generic_harness() {
    check_type(&TypeCase::new("PHAS").neutral(&[(phas::MIX, 0.0)]));
}

#[test]
fn dimc_passes_the_generic_harness() {
    // On = OFF bypasses bit-exact
    check_type(&TypeCase::new("DIMC").neutral(&[(dimc::ON, 0.0)]));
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

/// Run `n` samples of `(l(i), r(i))` through `m` in blocks of `blk`, calling `probe` after each
/// block; returns the outputs.
fn render<M: FxModel + ?Sized>(
    m: &mut M,
    n: usize,
    blk: usize,
    l_in: impl Fn(usize) -> f32,
    r_in: impl Fn(usize) -> f32,
    mut probe: impl FnMut(&M),
) -> (Vec<f32>, Vec<f32>) {
    let (mut yl, mut yr) = (Vec::with_capacity(n), Vec::with_capacity(n));
    let mut i0 = 0;
    while i0 < n {
        let len = blk.min(n - i0);
        let mut l: Vec<f32> = (i0..i0 + len).map(&l_in).collect();
        let mut r: Vec<f32> = (i0..i0 + len).map(&r_in).collect();
        m.process(&mut l, &mut r);
        probe(m);
        yl.extend_from_slice(&l);
        yr.extend_from_slice(&r);
        i0 += len;
    }
    (yl, yr)
}

/// Complex DFT of `y` (sampled at `rate` Hz, mean removed) at `f` Hz.
fn dft(y: &[f64], rate: f64, f: f64) -> (f64, f64) {
    let mean = y.iter().sum::<f64>() / y.len() as f64;
    let w = 2.0 * PI * f / rate;
    let (mut re, mut im) = (0.0, 0.0);
    for (i, &v) in y.iter().enumerate() {
        let (s, c) = (w * i as f64).sin_cos();
        re += (v - mean) * c;
        im -= (v - mean) * s;
    }
    (re, im)
}

fn dft_mag(y: &[f64], rate: f64, f: f64) -> f64 {
    let (re, im) = dft(y, rate, f);
    (re * re + im * im).sqrt()
}

/// Frequency (Hz) of the spectral peak of `y` in `lo..hi`: coarse log scan, then fine refinement.
fn peak_freq(y: &[f64], rate: f64, lo: f64, hi: f64) -> f64 {
    let n = 400;
    let mut best = (lo, 0.0);
    for i in 0..=n {
        let f = lo * (hi / lo).powf(i as f64 / n as f64);
        let m = dft_mag(y, rate, f);
        if m > best.1 {
            best = (f, m);
        }
    }
    let (mut a, mut b) = (best.0 / 1.03, best.0 * 1.03);
    for _ in 0..4 {
        let step = (b - a) / 40.0;
        let mut fb = (a, 0.0);
        for i in 0..=40 {
            let f = a + step * i as f64;
            let m = dft_mag(y, rate, f);
            if m > fb.1 {
                fb = (f, m);
            }
        }
        a = fb.0 - step;
        b = fb.0 + step;
    }
    0.5 * (a + b)
}

/// Phase (degrees, -180..180) of `b` relative to `a` at `f`.
fn phase_deg(a: &[f64], b: &[f64], rate: f64, f: f64) -> f64 {
    let (ar, ai) = dft(a, rate, f);
    let (br, bi) = dft(b, rate, f);
    let d = bi.atan2(br) - ai.atan2(ar);
    let d = d.to_degrees();
    (d + 540.0).rem_euclid(360.0) - 180.0
}

fn rms(y: &[f32]) -> f64 {
    (y.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / y.len() as f64).sqrt()
}

/// Steady gain of `m` (left channel) for a sine at `f` Hz.
fn sine_gain(m: &mut dyn FxModel, f: f64) -> f64 {
    m.reset();
    let n = (FS * 0.8) as usize;
    let x = |i: usize| (0.25 * (2.0 * PI * f * i as f64 / FS).sin()) as f32;
    let (yl, _) = render(m, n, BLOCK, x, x, |_| {});
    let xin: Vec<f32> = (n / 2..n).map(x).collect();
    rms(&yl[n / 2..]) / rms(&xin)
}

/// Per-probe delay traces (L, R) of a CRS / FLNG model over `secs` at a probe every 16 samples.
fn delay_trace(m: &mut ModDelayFx, secs: f64) -> (Vec<f64>, Vec<f64>) {
    let (mut dl, mut dr) = (Vec::new(), Vec::new());
    let n = (secs * FS) as usize;
    render(
        m,
        n,
        16,
        |_| 0.0,
        |_| 0.0,
        |m: &ModDelayFx| {
            let (a, b) = m.core().current_delays();
            dl.push(a as f64);
            dr.push(b as f64);
        },
    );
    (dl, dr)
}

const PROBE_RATE: f64 = FS / 16.0;

fn bounds(y: &[f64]) -> (f64, f64) {
    y.iter()
        .fold((f64::MAX, f64::MIN), |(a, b), &v| (a.min(v), b.max(v)))
}

// ---------------------------------------------------------------------------------------------
// CRS / FLNG: LFO rate, depth, phase
// ---------------------------------------------------------------------------------------------

#[test]
fn chorus_and_flanger_lfo_rate_depth_and_phase_follow_the_knobs() {
    // (speed Hz, width %, delay ms, phase deg, wave %)
    let cases: &[(f32, f32, f32, f32, f32)] = &[
        (0.2, 40.0, 10.0, 90.0, 0.0),
        (1.0, 100.0, 20.0, 180.0, 100.0),
        (4.6, 60.0, 5.0, 45.0, 50.0),
    ];
    for kind in [ModKind::Chorus, ModKind::Flanger] {
        for &(speed, width, delay, phase, wave) in cases {
            let delay = delay.min(kind.max_delay_ms());
            let mut m = match kind {
                ModKind::Chorus => ModDelayFx::chorus(FS),
                ModKind::Flanger => ModDelayFx::flanger(FS),
            };
            let mut ps = vec![
                (crs::SPEED, speed),
                (crs::WIDTH_L, width),
                (crs::WIDTH_R, width),
                (crs::DELAY_L, delay),
                (crs::DELAY_R, delay),
                (crs::PHASE, phase),
            ];
            if kind == ModKind::Chorus {
                ps.push((crs::WAVE, wave));
            }
            set(&mut m, &ps);
            let secs = (12.0 / speed as f64).clamp(6.0, 40.0);
            let (dl, dr) = delay_trace(&mut m, secs);
            let f = peak_freq(&dl, PROBE_RATE, 0.05, 20.0);
            assert!(
                (f / speed as f64 - 1.0).abs() < 0.01,
                "{kind:?}: LFO peak {f:.4} Hz for Speed {speed}"
            );
            let base = delay as f64 * FS / 1000.0;
            let (lo, hi) = bounds(&dl);
            let swing = (hi - lo) / (2.0 * base);
            let want = kind.swing() as f64 * width as f64 / 100.0;
            assert!(
                (swing - want).abs() < 0.01 * want.max(0.1),
                "{kind:?}: swing {swing:.4} for width {width} (want {want:.4})"
            );
            assert!(
                ((hi + lo) / 2.0 - base).abs() < 0.01 * base,
                "{kind:?}: centre {} vs delay {base}",
                (hi + lo) / 2.0
            );
            let ph = phase_deg(&dl, &dr, PROBE_RATE, speed as f64);
            let err = (ph - phase as f64 + 540.0).rem_euclid(360.0) - 180.0;
            assert!(
                err.abs() < 2.0,
                "{kind:?}: L/R phase {ph:.2} deg for Phase {phase}"
            );
        }
    }
}

#[test]
fn chorus_wave_morphs_triangle_to_sine() {
    // third harmonic of the delay modulation: triangle 1/9 of the fundamental, sine ~0
    let h3 = |wave: f32| {
        let mut m = ModDelayFx::chorus(FS);
        set(
            &mut m,
            &[(crs::SPEED, 1.0), (crs::WIDTH_L, 100.0), (crs::WAVE, wave)],
        );
        let (dl, _) = delay_trace(&mut m, 8.0);
        dft_mag(&dl, PROBE_RATE, 3.0) / dft_mag(&dl, PROBE_RATE, 1.0)
    };
    let (tri, sine) = (h3(0.0), h3(100.0));
    assert!((tri - 1.0 / 9.0).abs() < 0.01, "triangle h3/h1 {tri}");
    assert!(sine < 0.005, "sine h3/h1 {sine}");
}

#[test]
fn chorus_spread_zero_makes_the_wet_mono() {
    let mut m = ModDelayFx::chorus(FS);
    set(
        &mut m,
        &[(crs::SPREAD, 0.0), (crs::MIX, 100.0), (crs::PHASE, 180.0)],
    );
    let (yl, yr) = render(
        &mut m,
        20_000,
        BLOCK,
        |i| (i as f32 * 0.05).sin(),
        |i| (i as f32 * 0.031).sin(),
        |_| {},
    );
    let d: f64 = yl.iter().zip(&yr).map(|(a, b)| (a - b).abs() as f64).sum();
    assert!(d < 1e-3, "spread 0 not mono: {d}");
    let mut m = ModDelayFx::chorus(FS);
    set(&mut m, &[(crs::SPREAD, 100.0), (crs::MIX, 100.0)]);
    let (yl, yr) = render(
        &mut m,
        20_000,
        BLOCK,
        |i| (i as f32 * 0.05).sin(),
        |_| 0.0,
        |_| {},
    );
    assert!(rms(&yl) > 0.3 && rms(&yr) < 1e-6, "spread 100 crosstalk");
}

#[test]
fn flanger_delay_sweeps_between_its_bounds() {
    // DELAY bounds: base * (1 -/+ 0.9 width); the first comb notch (mix 50, no feedback) at
    // 1/(2d) moves between 1/(2 d_max) and 1/(2 d_min)
    let mut m = ModDelayFx::flanger(FS);
    set(
        &mut m,
        &[
            (flng::SPEED, 2.0),
            (flng::WIDTH_L, 100.0),
            (flng::WIDTH_R, 50.0),
            (flng::DELAY_L, 10.0),
            (flng::DELAY_R, 10.0),
        ],
    );
    let (dl, dr) = delay_trace(&mut m, 3.0);
    let base = 10.0 * FS / 1000.0;
    for (tr, w) in [(&dl, 1.0), (&dr, 0.5)] {
        let (lo, hi) = bounds(tr);
        let (elo, ehi) = (
            base * (1.0 - FLANGE_SWING as f64 * w),
            base * (1.0 + 0.9 * w),
        );
        assert!(
            (lo - elo).abs() < 0.01 * base && (hi - ehi).abs() < 0.01 * base,
            "width {w}: [{lo:.1}, {hi:.1}] vs [{elo:.1}, {ehi:.1}]"
        );
    }
}

#[test]
fn flanger_feedback_sign_moves_the_comb_peaks() {
    // static 2 ms delay (96 samples), wet only, loop filters open: g > 0 peaks at k/d (500 Hz),
    // g < 0 at (k + 1/2)/d (750 Hz)
    let gain = |feed: f32, f: f64| {
        let mut m = ModDelayFx::flanger(FS);
        set(
            &mut m,
            &[
                (flng::WIDTH_L, 0.0),
                (flng::WIDTH_R, 0.0),
                (flng::DELAY_L, 2.0),
                (flng::DELAY_R, 2.0),
                (flng::MIX, 100.0),
                (flng::LO_CUT, 10.0),
                (flng::HI_CUT, 20_000.0),
                (flng::FEED_LC, 10.0),
                (flng::FEED_HC, 20_000.0),
                (flng::FEED, feed),
            ],
        );
        sine_gain(&mut m, f)
    };
    for feed in [70.0f32, -70.0] {
        let (g_k, g_half) = (gain(feed, 500.0), gain(feed, 750.0));
        let g = feed as f64 / 100.0;
        // |1 / (1 - g e^{-jwd})|: 1/(1-g) at k/d, 1/(1+g) at (k+1/2)/d
        let (e_k, e_half) = (1.0 / (1.0 - g), 1.0 / (1.0 + g));
        assert!(
            (g_k / e_k - 1.0).abs() < 0.05 && (g_half / e_half - 1.0).abs() < 0.05,
            "feed {feed}: {g_k:.3} @500, {g_half:.3} @750 (want {e_k:.3}, {e_half:.3})"
        );
    }
    // and at mix 50 without feedback: notch at 1/(2d) = 250 Hz, peak at 1/d = 500 Hz
    let mut m = ModDelayFx::flanger(FS);
    set(
        &mut m,
        &[
            (flng::WIDTH_L, 0.0),
            (flng::DELAY_L, 2.0),
            (flng::MIX, 50.0),
            (flng::LO_CUT, 10.0),
            (flng::HI_CUT, 20_000.0),
            (flng::FEED, 0.0),
        ],
    );
    assert!(sine_gain(&mut m, 250.0) < 0.05);
    assert!((sine_gain(&mut m, 500.0) - 1.0).abs() < 0.02);
}

#[test]
fn mod_delay_core_is_usable_on_its_own() {
    // X041g builds combos on the core: same output as the CRS model for the same settings
    let mut m = ModDelayFx::chorus(FS);
    set(
        &mut m,
        &[(crs::WIDTH_L, 55.0), (crs::WIDTH_R, 30.0), (crs::MIX, 60.0)],
    );
    let s = *m.core().settings();
    assert_eq!((s.width_pct, s.mix_pct), ([55.0, 30.0], 60.0));
    let d = ModDelaySettings::chorus();
    assert!((s.delay_ms[0] - d.delay_ms[0]).abs() < 0.05 && (s.speed_hz - d.speed_hz).abs() < 0.01);
    let mut core = ModDelayCore::new(ModKind::Chorus, FS, &s);
    core.reset();
    let x = |i: usize| (i as f32 * 0.013).sin() * 0.5;
    let (a, _) = render(&mut m, 4096, BLOCK, x, x, |_| {});
    let mut b: Vec<f32> = (0..4096).map(x).collect();
    let mut br = b.clone();
    for (l, r) in b.chunks_mut(BLOCK).zip(br.chunks_mut(BLOCK)) {
        core.process(l, r);
    }
    assert_eq!(a, b);
    assert_eq!(core.settings().width_pct, [55.0, 30.0]);
    assert!((core.lfo_rate_hz() - s.speed_hz as f64).abs() < 1e-6);
    assert_eq!(CHORUS_SWING, ModKind::Chorus.swing());
}

// ---------------------------------------------------------------------------------------------
// PHAS
// ---------------------------------------------------------------------------------------------

/// |H(f)| of the left channel from a 16k-sample impulse response.
fn phaser_ir(ps: &[(u16, f32)]) -> Vec<f64> {
    let mut m = Phaser::new(FS);
    set(&mut m, ps);
    let n = 16_384;
    let (yl, _) = render(
        &mut m,
        n,
        BLOCK,
        |i| if i == 0 { 1.0 } else { 0.0 },
        |_| 0.0,
        |_| {},
    );
    yl.iter().map(|&v| v as f64).collect()
}

fn ir_mag(h: &[f64], f: f64) -> f64 {
    // no mean removal for an impulse response
    let w = 2.0 * PI * f / FS;
    let (mut re, mut im) = (0.0, 0.0);
    for (i, &v) in h.iter().enumerate() {
        let (s, c) = (w * i as f64).sin_cos();
        re += v * c;
        im -= v * s;
    }
    (re * re + im * im).sqrt()
}

#[test]
fn phaser_has_stages_over_two_notches_at_the_closed_form_positions() {
    let base = 10.0f32;
    let fb = phaser_base_hz(base) as f64;
    let t = (PI * fb / FS).tan();
    for stages in 2..=12usize {
        let h = phaser_ir(&[
            (phas::DEPTH, 0.0),
            (phas::RESO, 0.0),
            (phas::ENV_MOD, 0.0),
            (phas::MIX, 50.0),
            (phas::BASE, base),
            (phas::STAGES, stages as f32),
        ]);
        // predicted notches: chain phase -(2k+1) pi
        let mut want = Vec::new();
        for k in (0..stages).take_while(|k| 2 * k + 1 < stages) {
            let th = (2 * k + 1) as f64 * PI / (2.0 * stages as f64);
            want.push(FS / PI * (t * th.tan()).atan());
        }
        assert_eq!(want.len(), stages / 2);
        for &f in &want {
            let g = ir_mag(&h, f);
            assert!(g < 0.01, "{stages} stages: |H({f:.1})| = {g}");
        }
        // count the notches (local minima under -6 dB) on a log grid
        let grid: Vec<f64> = (0..=1500)
            .map(|i| 2.0 * (12_000.0f64 / 2.0).powf(i as f64 / 1500.0))
            .collect();
        let mags: Vec<f64> = grid.iter().map(|&f| ir_mag(&h, f)).collect();
        // dips under -6 dB bounded by >= -6 dB on both sides (an odd count's last notch sits
        // at Nyquist and is not one of the Stages/2)
        let mut minima = 0;
        assert!(mags[0] > 0.9);
        let mut above = true;
        let mut dip = false;
        for &g in &mags {
            if g < 0.5 && above {
                dip = true;
                above = false;
            } else if g >= 0.5 && !above {
                above = true;
                if dip {
                    minima += 1;
                }
            }
        }
        assert_eq!(minima, stages / 2, "{stages} stages: {minima} notches");
    }
}

#[test]
fn phaser_lfo_rate_and_sweep_follow_speed_depth_base_phase() {
    for &(speed, depth, base, phase) in &[
        (0.3f32, 100.0f32, 0.0f32, 90.0f32),
        (3.1, 40.0, 30.0, 180.0),
    ] {
        let mut m = Phaser::new(FS);
        set(
            &mut m,
            &[
                (phas::SPEED, speed),
                (phas::DEPTH, depth),
                (phas::BASE, base),
                (phas::PHASE, phase),
                (phas::WAVE, 0.0),
                (phas::ENV_MOD, 0.0),
            ],
        );
        let (mut fl, mut fr) = (Vec::new(), Vec::new());
        let secs = (12.0 / speed as f64).clamp(6.0, 40.0);
        render(
            &mut m,
            (secs * FS) as usize,
            16,
            |_| 0.0,
            |_| 0.0,
            |m: &Phaser| {
                let (a, b) = m.current_freqs();
                fl.push((a as f64).log2());
                fr.push((b as f64).log2());
            },
        );
        let f = peak_freq(&fl, PROBE_RATE, 0.05, 20.0);
        assert!(
            (f / speed as f64 - 1.0).abs() < 0.01,
            "peak {f} for {speed}"
        );
        let (lo, hi) = bounds(&fl);
        let fb = (phaser_base_hz(base) as f64).log2();
        assert!((lo - fb).abs() < 0.02, "sweep bottom {lo} vs base {fb}");
        let oct = hi - lo;
        assert!(
            (oct - 5.0 * depth as f64 / 100.0).abs() < 0.03,
            "sweep {oct} oct at depth {depth}"
        );
        let ph = phase_deg(&fl, &fr, PROBE_RATE, speed as f64);
        let err = (ph - phase as f64 + 540.0).rem_euclid(360.0) - 180.0;
        assert!(err.abs() < 2.0, "phase {ph} for {phase}");
    }
}

#[test]
fn phaser_envelope_moves_the_sweep_with_the_signal() {
    let run = |emod: f32, base: f32| {
        let mut m = Phaser::new(FS);
        set(
            &mut m,
            &[
                (phas::DEPTH, 0.0),
                (phas::BASE, base),
                (phas::ENV_MOD, emod),
                (phas::ATTACK, 10.0),
                (phas::HOLD, 1.0),
                (phas::RELEASE, 50.0),
            ],
        );
        let mut trace = Vec::new();
        // 0.5 s of a full-scale tone, then 1 s of silence
        let x = |i: usize| {
            if i < 24_000 {
                (2.0 * PI * 220.0 * i as f64 / FS).sin() as f32
            } else {
                0.0
            }
        };
        render(&mut m, 72_000, BLOCK, x, x, |m: &Phaser| {
            trace.push((m.current_freqs().0, m.envelope()))
        });
        trace
    };
    let fb = phaser_base_hz(10.0);
    let up = run(100.0, 10.0);
    let (f_loud, env) = up[24_000 / BLOCK - 1];
    assert!(env > 0.95, "envelope {env} on a full-scale tone");
    assert!(
        (f_loud / (fb * 32.0) - 1.0).abs() < 0.1,
        "EnvMod +100: {f_loud} Hz vs {}",
        fb * 32.0
    );
    let (f_after, _) = *up.last().unwrap();
    assert!((f_after / fb - 1.0).abs() < 0.01, "released to {f_after}");
    let fb = phaser_base_hz(40.0);
    let down = run(-100.0, 40.0);
    let (f_loud, _) = down[24_000 / BLOCK - 1];
    assert!(
        (f_loud / (fb / 32.0) - 1.0).abs() < 0.1,
        "EnvMod -100: {f_loud} Hz vs {}",
        fb / 32.0
    );
    let none = run(0.0, 40.0);
    assert!(none.iter().all(|&(f, _)| (f / fb - 1.0).abs() < 1e-4));
}

#[test]
fn phaser_resonance_sharpens_the_response() {
    // feedback around the chain raises the peaks between notches
    let peak = |reso: f32| {
        let h = phaser_ir(&[
            (phas::DEPTH, 0.0),
            (phas::RESO, reso),
            (phas::MIX, 50.0),
            (phas::BASE, 20.0),
            (phas::STAGES, 4.0),
        ]);
        (0..400)
            .map(|i| ir_mag(&h, 30.0 * (400.0f64).powf(i as f64 / 400.0)))
            .fold(0.0, f64::max)
    };
    let (p0, p80) = (peak(0.0), peak(80.0));
    assert!(p0 < 1.01, "no reso peak {p0}");
    assert!(p80 > 2.0 * p0, "reso 80 peak {p80}");
}

// ---------------------------------------------------------------------------------------------
// DIMC
// ---------------------------------------------------------------------------------------------

fn dimc_with(sw: [bool; 4], extra: &[(u16, f32)]) -> DimensionChorus {
    let mut m = DimensionChorus::new(FS);
    let b = |x: bool| if x { 1.0 } else { 0.0 };
    let mut ps = vec![
        (dimc::SW1, b(sw[0])),
        (dimc::SW2, b(sw[1])),
        (dimc::SW3, b(sw[2])),
        (dimc::SW4, b(sw[3])),
    ];
    ps.extend_from_slice(extra);
    set(&mut m, &ps);
    m
}

#[test]
fn dimc_buttons_and_combinations_match_the_table() {
    let base = DIM_BASE_MS as f64 * FS / 1000.0;
    let mut seen = Vec::new();
    for mask in 1u32..16 {
        let sw = [mask & 1 != 0, mask & 2 != 0, mask & 4 != 0, mask & 8 != 0];
        // the table: fastest rate, summed swing capped at 2.5 ms
        let rate = (0..4)
            .filter(|&k| sw[k])
            .map(|k| DIM_BUTTONS[k].0)
            .fold(0.0, f32::max);
        let swing = (0..4)
            .filter(|&k| sw[k])
            .map(|k| DIM_BUTTONS[k].1)
            .sum::<f32>()
            .min(2.5);
        assert_eq!(dim_modulation(sw), Some((rate, swing)));
        let mut m = dimc_with(sw, &[]);
        assert_eq!(m.modulation(), Some((rate, swing)));
        let (mut da, mut db) = (Vec::new(), Vec::new());
        render(
            &mut m,
            (40.0 * FS) as usize,
            16,
            |_| 0.0,
            |_| 0.0,
            |m: &DimensionChorus| {
                let (a, b) = m.current_delays();
                da.push(a as f64);
                db.push(b as f64);
            },
        );
        let dec: Vec<f64> = da.iter().step_by(16).copied().collect();
        let f = peak_freq(&dec, PROBE_RATE / 16.0, 0.1, 2.0);
        assert!((f / rate as f64 - 1.0).abs() < 0.01, "{sw:?}: {f} Hz");
        let (lo, hi) = bounds(&da);
        let sw_ms = (hi - lo) / 2.0 / FS * 1000.0;
        assert!(
            (sw_ms - swing as f64).abs() < 0.01,
            "{sw:?}: swing {sw_ms} ms"
        );
        assert!(((hi + lo) / 2.0 - base).abs() < 0.5);
        // antiphase BBDs
        let decb: Vec<f64> = db.iter().step_by(16).copied().collect();
        let ph = phase_deg(&dec, &decb, PROBE_RATE / 16.0, rate as f64).abs();
        assert!((ph - 180.0).abs() < 1.0, "{sw:?}: A/B phase {ph}");
        seen.push((rate.to_bits(), swing.to_bits()));
    }
    // the four single buttons are four distinct modes
    let singles: Vec<_> = (0..4)
        .map(|k| {
            let mut sw = [false; 4];
            sw[k] = true;
            dim_modulation(sw).unwrap()
        })
        .collect();
    for i in 0..4 {
        for j in i + 1..4 {
            assert_ne!(singles[i], singles[j]);
        }
    }
    assert_eq!(dim_modulation([false; 4]), None);
}

#[test]
fn dimc_no_button_or_off_is_dry_and_wet_cancels_in_mono() {
    let x = |i: usize| (i as f32 * 0.037).sin() * 0.7;
    let xr = |i: usize| (i as f32 * 0.021).cos() * 0.5;
    for (sw, extra) in [
        ([false; 4], vec![(dimc::DRY, 0.0)]),
        ([true, false, true, false], vec![(dimc::ON, 0.0)]),
    ] {
        let mut m = dimc_with(sw, &extra);
        let (yl, yr) = render(&mut m, 8192, BLOCK, x, xr, |_| {});
        assert!(yl.iter().enumerate().all(|(i, &v)| v == x(i)));
        assert!(yr.iter().enumerate().all(|(i, &v)| v == xr(i)));
    }
    // active: L + R = dry sum (the wet cancels), Dry OFF: L = -R and audible
    let mut m = dimc_with([false, true, false, true], &[]);
    let (yl, yr) = render(&mut m, 48_000, BLOCK, x, xr, |_| {});
    for i in 0..48_000 {
        assert!((yl[i] + yr[i] - x(i) - xr(i)).abs() < 1e-5);
    }
    let mut m = dimc_with([true, false, false, false], &[(dimc::DRY, 0.0)]);
    let (yl, yr) = render(&mut m, 48_000, BLOCK, x, xr, |_| {});
    assert!(yl.iter().zip(&yr).all(|(a, b)| *a == -*b));
    assert!(rms(&yl[4800..]) > 0.05, "wet {}", rms(&yl[4800..]));
}

#[test]
fn dimc_mode_m_sums_the_input() {
    // M with (x, y) == ST with ((x+y)/2, (x+y)/2) once the dry path is off
    let x = |i: usize| (i as f32 * 0.037).sin() * 0.7;
    let y = |i: usize| (i as f32 * 0.011).sin() * 0.4;
    let mid = |i: usize| 0.5 * (x(i) + y(i));
    let sw = [true, true, false, false];
    let mut mono = dimc_with(sw, &[(dimc::MODE, 0.0), (dimc::DRY, 0.0)]);
    let mut st = dimc_with(sw, &[(dimc::MODE, 1.0), (dimc::DRY, 0.0)]);
    let (ml, _) = render(&mut mono, 24_000, BLOCK, x, y, |_| {});
    let (sl, _) = render(&mut st, 24_000, BLOCK, mid, mid, |_| {});
    assert_eq!(ml, sl);
    // ST with identical inputs: A and B carry the same signal, so the wet is pure modulation
    // difference; with different inputs it differs from M
    let (sl2, _) = render(
        &mut dimc_with(sw, &[(dimc::MODE, 1.0), (dimc::DRY, 0.0)]),
        24_000,
        BLOCK,
        x,
        y,
        |_| {},
    );
    let diff: f64 = ml.iter().zip(&sl2).map(|(a, b)| (a - b).abs() as f64).sum();
    assert!(diff > 1.0, "M and ST identical: {diff}");
}

#[test]
fn modulation_models_report_no_latency() {
    for m in [
        Box::new(ModDelayFx::chorus(FS)) as Box<dyn FxModel>,
        Box::new(ModDelayFx::flanger(FS)),
        Box::new(Phaser::new(FS)),
        Box::new(DimensionChorus::new(FS)),
    ] {
        assert_eq!(m.max_latency(), 0);
        assert!(!m.is_stub());
    }
}
