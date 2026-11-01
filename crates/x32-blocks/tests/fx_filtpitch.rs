//! Family F6 (X041f): the generic harness for FILT, ROTA, PAN, SUB, PIT, PIT2 and the type-specific
//! acceptance tests of models.md 9 (FILT cutoff tracking / slopes / self-oscillation / envelope
//! follow / side chain, ROTA rotor speeds and acceleration, PAN depth / phase / rate, SUB f/2 and
//! f/4 per range and the user scene's settings, PIT / PIT2 shift accuracy within 1 cent and the wet
//! delay; latency from the registry).

use std::f64::consts::PI;

use x32_blocks::fx::harness::{build, check_type, CountingAlloc, Noise, TypeCase, BLOCK, FS};
use x32_blocks::fx::{FxModel, Registry, SlotArena, TypeSpec};
use x32_blocks::models::filtpitch::mood::{self, MoodFilter};
use x32_blocks::models::filtpitch::panner::{self, Panner};
use x32_blocks::models::filtpitch::pitch::{pit2_pos, pit_pos, DualPitch, StereoPitch};
use x32_blocks::models::filtpitch::rotary::{self, Rotary};
use x32_blocks::models::filtpitch::sub::{self, SubOctaver};
use x32_blocks::models::filtpitch::TOKENS;

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

#[test]
fn filt_generic() {
    check_type(&TypeCase::new("FILT").neutral(&[(5, 0.0)]));
}

#[test]
fn rota_generic() {
    check_type(&TypeCase::new("ROTA").neutral(&[(5, 0.0)]));
}

#[test]
fn pan_generic() {
    check_type(&TypeCase::new("PAN").neutral(&[(3, 0.0)]));
}

#[test]
fn sub_generic() {
    check_type(&TypeCase::new("SUB").neutral(&[(0, 0.0), (5, 0.0)]));
}

#[test]
fn pit_generic() {
    check_type(&TypeCase::new("PIT").neutral(&[(5, 0.0)]));
}

#[test]
fn pit2_generic() {
    check_type(&TypeCase::new("PIT2").neutral(&[(5, 0.0)]));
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

/// Amplitude of the `f` component of `x` (Goertzel over the whole slice, Hann window, amplitude
/// of a full-scale sine = 1).
fn tone(x: &[f32], f: f64) -> f64 {
    let n = x.len();
    let w = 2.0 * PI * f / FS;
    let (mut re, mut im, mut wsum) = (0.0f64, 0.0f64, 0.0f64);
    for (i, &v) in x.iter().enumerate() {
        let h = 0.5 - 0.5 * (2.0 * PI * i as f64 / n as f64).cos();
        re += h * v as f64 * (w * i as f64).cos();
        im += h * v as f64 * (w * i as f64).sin();
        wsum += h;
    }
    2.0 * (re * re + im * im).sqrt() / wsum
}

/// Frequency from upward zero crossings (linear interpolation) over the whole slice.
fn freq(x: &[f32]) -> f64 {
    let mut first = None;
    let mut last = 0.0;
    let mut count = 0;
    for i in 1..x.len() {
        if x[i - 1] < 0.0 && x[i] >= 0.0 {
            let t = (i - 1) as f64 + (-x[i - 1] / (x[i] - x[i - 1])) as f64;
            if first.is_none() {
                first = Some(t);
            } else {
                count += 1;
            }
            last = t;
        }
    }
    count as f64 * FS / (last - first.expect("no zero crossing"))
}

fn cents(f: f64, want: f64) -> f64 {
    1200.0 * (f / want).log2()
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

#[test]
fn family_registered_and_latency_from_registry() {
    for t in TOKENS {
        let n = tok(t);
        assert!(Registry::is_implemented(n), "{t}");
        let m = build(n);
        assert!(!m.is_stub(), "{t}");
        // no type delays its dry signal: the registry bound is the model's own report
        assert_eq!(Registry::max_latency(n, FS, BLOCK), m.max_latency(), "{t}");
        assert_eq!(m.latency(), 0, "{t}");
    }
}

// ---- FILT --------------------------------------------------------------------------------------------

/// A Mood Filter with modulation off, no drive, 100 % wet.
fn filt_static(mode: f32, reso: f32, base: f32, four_pole: bool) -> MoodFilter {
    use mood::pos::*;
    let mut m = MoodFilter::new(FS);
    set(
        &mut m,
        &[
            (DEPTH, 0.0),
            (ENV_MOD, 0.0),
            (DRIVE, 0.0),
            (MIX, 100.0),
            (MODE, mode),
            (RESO, reso),
            (BASE, base),
            (FOUR_POLE, if four_pole { 1.0 } else { 0.0 }),
        ],
    );
    m.reset();
    m
}

/// Steady-state gain (dB) of `m` for a sine at `f` (L channel).
fn gain_db(m: &mut MoodFilter, f: f64) -> f64 {
    m.reset();
    let x = sine(f, 0.1, 24_000);
    let (mut l, mut r) = (x.clone(), x.clone());
    run(m, &mut l, &mut r);
    db(rms(&l[12_000..]) / rms(&x[12_000..]))
}

#[test]
fn filt_cutoff_tracks_base() {
    for base in [200.0f32, 1000.0, 5000.0] {
        // band-pass peak lands on BASE (within a sixth of an octave)
        let mut m = filt_static(2.0, 50.0, base, false);
        let mut best = (0.0, f64::NEG_INFINITY);
        for k in -12..=12 {
            let f = base as f64 * 2f64.powf(k as f64 / 12.0);
            let g = gain_db(&mut m, f);
            if g > best.1 {
                best = (f, g);
            }
        }
        assert!(
            (best.0 / base as f64).log2().abs() < 1.0 / 6.0,
            "BP peak {:.0} Hz for Base {base}",
            best.0
        );
        assert!(best.1.abs() < 1.0, "BP peak gain {:.2} dB", best.1);
        assert_eq!(m.current_cutoff().0.round(), base.round());
        // low-pass: -3 dB region around BASE (Q 0.71 at Reso ~32 %), flat an octave below
        let mut lp = filt_static(0.0, 0.0, base, false);
        assert!(gain_db(&mut lp, base as f64 / 8.0).abs() < 0.5);
        assert!(gain_db(&mut lp, base as f64 * 4.0) < -18.0);
    }
}

#[test]
fn filt_two_and_four_pole_slopes() {
    for (four, want) in [(false, -12.0), (true, -24.0)] {
        let mut m = filt_static(0.0, 0.0, 300.0, four);
        let slope = gain_db(&mut m, 4800.0) - gain_db(&mut m, 2400.0);
        assert!(
            (slope - want).abs() < 1.5,
            "4-pole {four}: {slope:.2} dB/oct (want {want})"
        );
        // high-pass mirrors it
        let mut m = filt_static(1.0, 0.0, 3000.0, four);
        let slope = gain_db(&mut m, 187.5) - gain_db(&mut m, 375.0);
        assert!((slope - want).abs() < 1.5, "HP 4-pole {four}: {slope:.2}");
    }
}

#[test]
fn filt_self_oscillates_at_max_reso() {
    let burst_then_silence = |m: &mut MoodFilter| {
        let mut rng = Noise::new(3);
        let n = 72_000;
        let mut l = vec![0.0f32; n];
        rng.fill(&mut l[..480], 0.5);
        let mut r = l.clone();
        run(m, &mut l, &mut r);
        l
    };
    assert!(mood::damping(100.0) < 0.0 && mood::damping(90.0) > 0.0);
    for four in [false, true] {
        let mut m = filt_static(0.0, 100.0, 1000.0, four);
        let y = burst_then_silence(&mut m);
        let tail = &y[48_000..];
        assert!(rms(tail) > 0.05, "4-pole {four}: rms {}", rms(tail));
        let f = freq(tail);
        assert!((f / 1000.0 - 1.0).abs() < 0.05, "oscillates at {f:.1} Hz");
        assert!(y.iter().all(|v| v.abs() < 1.5), "bounded");
        // the default 70 % rings out
        let mut m = filt_static(0.0, 70.0, 1000.0, four);
        let y = burst_then_silence(&mut m);
        assert!(rms(&y[48_000..]) < 1e-6);
    }
}

#[test]
fn filt_envelope_follow() {
    use mood::pos::*;
    let mut m = filt_static(0.0, 30.0, 200.0, true);
    set(
        &mut m,
        &[(ENV_MOD, 100.0), (ATTACK, 10.0), (RELEASE, 100.0)],
    );
    m.reset();
    let blocks = |m: &mut MoodFilter, amp: f64, n: usize, trace: &mut Vec<f32>| {
        let x = sine(1000.0, amp, n * BLOCK);
        for c in x.chunks(BLOCK) {
            let (mut l, mut r) = (c.to_vec(), c.to_vec());
            m.process(&mut l, &mut r);
            trace.push(m.current_cutoff().0);
        }
    };
    let mut tr = Vec::new();
    blocks(&mut m, 0.0, 75, &mut tr);
    assert!((tr[74] - 200.0).abs() < 1.0, "idle cutoff {}", tr[74]);
    // full envelope (at or above -6 dBFS: the peak follower rides below a sine's peak): +6 octaves
    tr.clear();
    blocks(&mut m, 0.8, 375, &mut tr);
    let full = 200.0 * 64.0;
    assert!(
        (tr[374] / full - 1.0).abs() < 0.1,
        "loud cutoff {} (want ~{full})",
        tr[374]
    );
    // attack: most of the sweep within ~3 attack time constants (30 ms = 22 blocks)
    assert!(tr[22] > 200.0 * 2f32.powf(4.5), "after 30 ms: {}", tr[22]);
    assert!(tr[2] < 200.0 * 2f32.powf(4.0), "not instant: {}", tr[2]);
    // release: back down after the signal stops (5 x 100 ms)
    tr.clear();
    blocks(&mut m, 0.0, 375, &mut tr);
    assert!(tr[37] > 400.0, "release not instant: {}", tr[37]);
    assert!(tr[374] < 220.0, "released to {}", tr[374]);
    // negative EnvMod sweeps down
    set(&mut m, &[(ENV_MOD, -100.0), (BASE, 4000.0)]);
    m.reset();
    tr.clear();
    blocks(&mut m, 0.8, 375, &mut tr);
    assert!(tr[374] < 4000.0 / 32.0, "down sweep to {}", tr[374]);
}

#[test]
fn filt_side_chain_keys_on_right_input() {
    use mood::pos::*;
    let mut m = filt_static(0.0, 30.0, 300.0, false);
    set(&mut m, &[(ENV_MOD, 100.0), (SIDE_CHAIN, 1.0)]);
    m.reset();
    let n = 24_000;
    let mut l = sine(500.0, 0.5, n);
    let mut r = vec![0.0f32; n];
    run(&mut m, &mut l, &mut r);
    assert_eq!(l, r, "L processed and sent to both outputs");
    assert!(m.envelope() < 1e-6 && (m.current_cutoff().0 - 300.0).abs() < 1.0);
    // a loud key on R opens the filter; L is still the only signal
    let mut l = sine(500.0, 0.05, n);
    let mut r = sine(3000.0, 0.8, n);
    run(&mut m, &mut l, &mut r);
    assert_eq!(l, r);
    assert!(m.envelope() > 0.9 && m.current_cutoff().0 > 300.0 * 32.0);
    assert!(tone(&l[12_000..], 3000.0) < 1e-3, "key not audible");
    // without side chain the loud L opens it
    set(&mut m, &[(SIDE_CHAIN, 0.0)]);
    m.reset();
    let mut l = sine(500.0, 0.8, n);
    let mut r = vec![0.0f32; n];
    run(&mut m, &mut l, &mut r);
    assert!(m.envelope() > 0.9);
    assert!(r.iter().all(|&v| v == 0.0));
}

#[test]
fn filt_lfo_rate_depth_phase() {
    use mood::pos::*;
    let mut m = filt_static(0.0, 30.0, 200.0, false);
    set(
        &mut m,
        &[(DEPTH, 100.0), (SPEED, 2.0), (WAVE, 1.0), (PHASE, 180.0)],
    );
    m.reset();
    let secs = 3;
    let mut tr = Vec::new();
    let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
    for _ in 0..(secs * 48_000 / BLOCK) {
        m.process(&mut l, &mut r);
        tr.push(m.current_cutoff());
    }
    let (lo, hi) = tr
        .iter()
        .fold((f32::MAX, 0.0f32), |(a, b), c| (a.min(c.0), b.max(c.0)));
    assert!((lo / 200.0 - 1.0).abs() < 0.05, "min {lo}");
    assert!((hi / 6400.0 - 1.0).abs() < 0.05, "max {hi} (5 octaves)");
    // rate: cycles of L over 3 s (sine: one minimum per cycle)
    let geo = (lo * hi).sqrt();
    let ups = tr
        .windows(2)
        .filter(|w| w[0].0 < geo && w[1].0 >= geo)
        .count();
    assert!(
        (ups as i32 - 2 * secs as i32).abs() <= 1,
        "{ups} cycles in {secs} s"
    );
    // phase 180: R at its minimum while L peaks
    let (k, _) = tr
        .iter()
        .enumerate()
        .max_by(|a, b| a.1 .0.total_cmp(&b.1 .0))
        .unwrap();
    assert!(tr[k].1 < 300.0, "R {} when L peaks", tr[k].1);
}

// ---- ROTA --------------------------------------------------------------------------------------------

fn rota(settings: &[(u16, f32)]) -> Rotary {
    let mut m = Rotary::new(FS);
    set(&mut m, settings);
    m.reset();
    m
}

/// Run `secs` of silence through `m`, recording the rotor speeds per block.
fn spin(m: &mut Rotary, secs: f64) -> Vec<(f64, f64)> {
    let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
    (0..(secs * FS) as usize / BLOCK)
        .map(|_| {
            m.process(&mut l, &mut r);
            m.rotor_speeds()
        })
        .collect()
}

#[test]
fn rota_rotor_speeds_follow_lo_hi_stop() {
    use rotary::pos::*;
    let (lo, hi) = (0.8f32, 6.5f32);
    let mut m = rota(&[(LO_SPEED, lo), (HI_SPEED, hi), (ACCEL, 100.0)]);
    let (h, d) = m.rotor_speeds();
    assert!((h - lo as f64).abs() < 1e-9 && (d - lo as f64 * rotary::DRUM_RATIO).abs() < 1e-9);
    set(&mut m, &[(FAST, 1.0)]);
    let tr = spin(&mut m, 10.0);
    let (h, d) = *tr.last().unwrap();
    assert!((h / hi as f64 - 1.0).abs() < 1e-3, "horn {h}");
    assert!(
        (d / (hi as f64 * rotary::DRUM_RATIO) - 1.0).abs() < 1e-3,
        "drum {d}"
    );
    set(&mut m, &[(STOP, 1.0)]);
    let tr = spin(&mut m, 30.0);
    let (h, d) = *tr.last().unwrap();
    assert!(h < 0.01 && d < 0.05, "stopped: {h} {d}");
    // RUN again at SLOW
    set(&mut m, &[(STOP, 0.0), (FAST, 0.0)]);
    let tr = spin(&mut m, 30.0);
    assert!((tr.last().unwrap().0 - lo as f64).abs() < 1e-3);
}

#[test]
fn rota_acceleration_time_constants() {
    use rotary::pos::*;
    let (lo, hi) = (0.5f32, 7.0f32);
    for accel in [20.0f32, 50.0, 100.0] {
        let (th, td) = rotary::time_constants(accel);
        let mut m = rota(&[(LO_SPEED, lo), (HI_SPEED, hi), (ACCEL, accel)]);
        // (a freshly reset rotary jumps to its setpoint: start spinning before switching)
        let (mut l, mut r) = ([0.0f32; 1], [0.0f32; 1]);
        m.process(&mut l, &mut r);
        set(&mut m, &[(FAST, 1.0)]);
        let tr = spin(&mut m, td * 1.2);
        let frac = |v: f64, from: f64, to: f64| (v - from) / (to - from);
        let at = |t: f64| tr[(t * FS / BLOCK as f64) as usize - 1];
        // one time constant = 63 % of the way (spin-up)
        let h = frac(at(th).0, lo as f64, hi as f64);
        let d = frac(
            at(td).1,
            lo as f64 * rotary::DRUM_RATIO,
            hi as f64 * rotary::DRUM_RATIO,
        );
        assert!(
            (h - 0.632).abs() < 0.02,
            "accel {accel}: horn {h:.3} at tau"
        );
        assert!(
            (d - 0.632).abs() < 0.02,
            "accel {accel}: drum {d:.3} at tau"
        );
        // spin-down is DECEL x slower
        let mut m = rota(&[(LO_SPEED, lo), (HI_SPEED, hi), (ACCEL, accel), (FAST, 1.0)]);
        m.process(&mut l, &mut r);
        set(&mut m, &[(FAST, 0.0)]);
        let tr = spin(&mut m, th * rotary::DECEL * 1.2);
        let h = frac(
            tr[(th * rotary::DECEL * FS / BLOCK as f64) as usize - 1].0,
            hi as f64,
            lo as f64,
        );
        assert!((h - 0.632).abs() < 0.02, "accel {accel}: spin-down {h:.3}");
    }
}

#[test]
fn rota_horn_modulates_at_rotor_rate() {
    use rotary::pos::*;
    // horn only, fast: a treble tone's level and pitch move at the horn rate; L and R differ
    let hi = 5.0f32;
    let mut m = rota(&[
        (HI_SPEED, hi),
        (FAST, 1.0),
        (BALANCE, 100.0),
        (DISTANCE, 0.0),
    ]);
    let n = 4 * 48_000;
    let x = sine(3000.0, 0.3, n);
    let (mut l, mut r) = (x.clone(), x.clone());
    run(&mut m, &mut l, &mut r);
    let frame = 240; // 5 ms
    let env: Vec<f64> = l[9600..].chunks(frame).map(rms).collect();
    let mean = env.iter().sum::<f64>() / env.len() as f64;
    let ups = env
        .windows(2)
        .filter(|w| w[0] < mean && w[1] >= mean)
        .count();
    let secs = (n - 9600) as f64 / FS;
    assert!(
        (ups as f64 / secs / hi as f64 - 1.0).abs() < 0.1,
        "AM rate {:.2} Hz",
        ups as f64 / secs
    );
    let (mx, mn) = env
        .iter()
        .fold((0.0f64, f64::MAX), |(a, b), &v| (a.max(v), b.min(v)));
    assert!(db(mx / mn) > 3.0, "AM depth {:.1} dB", db(mx / mn));
    assert!(rms(&l) > 0.0 && l != r);
    // balance: drum only removes the treble, horn only the bass
    for (bal, f, max_db) in [(-100.0f32, 4000.0, -20.0), (100.0, 80.0, -20.0)] {
        let mut m = rota(&[(BALANCE, bal), (MIX, 100.0)]);
        let x = sine(f, 0.3, 24_000);
        let (mut l, mut r) = (x.clone(), x.clone());
        run(&mut m, &mut l, &mut r);
        let g = db(rms(&l[12_000..]) / rms(&x[12_000..]));
        assert!(g < max_db, "balance {bal}, {f} Hz: {g:.1} dB");
    }
}

// ---- PAN ---------------------------------------------------------------------------------------------

fn pan(settings: &[(u16, f32)]) -> Panner {
    let mut m = Panner::new(FS);
    set(&mut m, settings);
    m.reset();
    m
}

/// Gains (L, R) per sample over `secs` on a DC input of `amp`.
fn gains(m: &mut Panner, secs: f64, amp: f32) -> Vec<(f32, f32)> {
    let mut out = Vec::new();
    for _ in 0..(secs * FS) as usize / BLOCK {
        let (mut l, mut r) = ([amp; BLOCK], [amp; BLOCK]);
        m.process(&mut l, &mut r);
        out.extend(l.iter().zip(&r).map(|(a, b)| (a / amp, b / amp)));
    }
    out
}

#[test]
fn pan_depth_and_phase() {
    use panner::pos::*;
    // tremolo (phase 0): both sides together, gain 1 - depth .. 1
    for depth in [100.0f32, 50.0] {
        let mut m = pan(&[(SPEED, 2.0), (PHASE, 0.0), (DEPTH, depth), (WAVE, 0.0)]);
        let g = gains(&mut m, 2.0, 0.25);
        let (lo, hi) = g
            .iter()
            .fold((1f32, 0f32), |(a, b), v| (a.min(v.0), b.max(v.0)));
        assert!(
            (lo - (1.0 - depth / 100.0)).abs() < 0.01,
            "depth {depth}: min {lo}"
        );
        assert!((hi - 1.0).abs() < 0.01, "max {hi}");
        assert!(g.iter().all(|v| (v.0 - v.1).abs() < 1e-6));
    }
    // auto-pan (phase 180): the gains are complementary
    let mut m = pan(&[(SPEED, 1.0), (PHASE, 180.0), (DEPTH, 100.0), (WAVE, 0.0)]);
    let g = gains(&mut m, 3.0, 0.25);
    let worst = g
        .iter()
        .map(|v| (v.0 + v.1 - 1.0).abs())
        .fold(0.0, f32::max);
    assert!(worst < 0.02, "L + R deviates by {worst}");
    // phase 90: quarter-cycle offset (R peaks a quarter period after L)
    let mut m = pan(&[(SPEED, 1.0), (PHASE, 90.0), (DEPTH, 100.0), (WAVE, 0.0)]);
    let g = gains(&mut m, 1.0, 0.25);
    let argmax = |f: &dyn Fn(&(f32, f32)) -> f32| {
        (0..g.len())
            .max_by(|&a, &b| f(&g[a]).total_cmp(&f(&g[b])))
            .unwrap()
    };
    let (kl, kr) = (argmax(&|v| v.0), argmax(&|v| v.1));
    let lag = (kl as f64 - kr as f64).rem_euclid(FS) / FS;
    assert!((lag - 0.25).abs() < 0.01, "R leads L by {lag:.3} cycles");
}

#[test]
fn pan_rate_and_envelope_controls() {
    use panner::pos::*;
    let count = |g: &[(f32, f32)]| {
        g.windows(2)
            .filter(|w| w[0].0 < 0.5 && w[1].0 >= 0.5)
            .count()
    };
    for hz in [0.5f32, 1.44, 5.0] {
        let mut m = pan(&[(SPEED, hz), (DEPTH, 100.0), (PHASE, 0.0)]);
        let secs = 10.0;
        let c = count(&gains(&mut m, secs, 0.25));
        assert!(
            (c as f64 - hz as f64 * secs).abs() <= 1.0,
            "{hz} Hz: {c} cycles in {secs} s"
        );
    }
    // EnvSpd 100 % at full envelope: 4x the rate
    let mut m = pan(&[(SPEED, 1.0), (DEPTH, 100.0), (ENV_SPD, 100.0)]);
    let c = count(&gains(&mut m, 5.0, 0.6));
    assert!((c as f64 - 20.0).abs() <= 1.5, "{c} cycles (want ~20)");
    // EnvDepth 100 %: a quiet signal is not modulated, a loud one is
    let mut m = pan(&[(SPEED, 2.0), (DEPTH, 100.0), (ENV_DEPTH, 100.0)]);
    let quiet = gains(&mut m, 2.0, 0.001);
    assert!(quiet.iter().all(|v| v.0 > 0.99), "quiet signal modulated");
    let loud = gains(&mut m, 2.0, 0.6);
    assert!(loud[48_000..].iter().any(|v| v.0 < 0.05));
}

// ---- SUB ---------------------------------------------------------------------------------------------

fn sub_half(settings: &[(u16, f32)]) -> SubOctaver {
    let mut m = SubOctaver::new(FS);
    set(&mut m, settings);
    m.reset();
    m
}

#[test]
fn sub_outputs_half_and_quarter_frequency_in_each_range() {
    use sub::pos::*;
    for (range, f0) in [(0.0f32, 80.0f64), (1.0, 160.0), (2.0, 320.0)] {
        // Oct1 only: the f/2 component dominates, nothing at f or f/4
        let mut m = sub_half(&[(RANGE, range), (DRY, 0.0), (OCT1, 100.0), (OCT2, 0.0)]);
        let mut x = sine(f0, 0.5, 96_000);
        m.process_mono(&mut x);
        let y = &x[24_000..];
        let (h, q, f) = (tone(y, f0 / 2.0), tone(y, f0 / 4.0), tone(y, f0));
        assert!(h > 0.05, "range {range}: f/2 amplitude {h}");
        assert!(
            db(q / h) < -40.0 && db(f / h) < -30.0,
            "range {range}: q {q} f {f} h {h}"
        );
        // Oct2 only: period 4/f0 (fundamental f/4), no f/2
        let mut m = sub_half(&[(RANGE, range), (DRY, 0.0), (OCT1, 0.0), (OCT2, 100.0)]);
        let mut x = sine(f0, 0.5, 96_000);
        m.process_mono(&mut x);
        let y = &x[24_000..];
        let (h, q) = (tone(y, f0 / 2.0), tone(y, f0 / 4.0));
        assert!(
            db(q / rms(y)) > -20.0,
            "range {range}: f/4 {q} vs rms {}",
            rms(y)
        );
        assert!(db(h / q) < -30.0, "range {range}: f/2 {h} vs f/4 {q}");
    }
}

#[test]
fn sub_dry_level_and_on_switch() {
    use sub::pos::*;
    let x = sine(100.0, 0.5, 48_000);
    // dry only (Oct1 0): Dry scales the input
    let mut m = sub_half(&[(DRY, 50.0), (OCT1, 0.0), (OCT2, 0.0)]);
    let mut y = x.clone();
    m.process_mono(&mut y);
    assert!((db(rms(&y[4800..]) / rms(&x[4800..])) + 6.02).abs() < 0.05);
    // Dry 100 / Oct 0 is bit-exact, as is OFF
    for s in [
        &[(DRY, 100.0), (OCT1, 0.0), (OCT2, 0.0)][..],
        &[(ON, 0.0), (OCT1, 100.0)][..],
    ] {
        let mut m = sub_half(s);
        let mut y = x.clone();
        m.process_mono(&mut y);
        assert_eq!(y, x);
    }
}

/// `/fx/5 SUB` of the user's `fixtures/riversxsam.scn` (FX5L inserted on ch 9, the bass):
/// `ON LO 100 40 0 ON LO 100 30 0`, parsed from the file.
fn riversxsam_sub() -> Vec<f32> {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/riversxsam.scn");
    let scn = std::fs::read_to_string(path).expect("riversxsam.scn");
    let lines: Vec<&str> = scn.lines().collect();
    let i = lines
        .iter()
        .position(|l| l.split_whitespace().collect::<Vec<_>>() == ["/fx/5", "SUB"])
        .expect("/fx/5 SUB");
    let spec = TypeSpec::by_token("SUB").unwrap();
    let par = lines[i + 1..]
        .iter()
        .find(|l| l.starts_with("/fx/5/par "))
        .unwrap();
    par.split_whitespace()
        .skip(1)
        .take(spec.len())
        .enumerate()
        .map(|(k, v)| match spec.params[k].tokens() {
            t if !t.is_empty() => t.iter().position(|x| *x == v).unwrap() as f32,
            _ => v.parse().unwrap(),
        })
        .collect()
}

/// A plucked bass note: fundamental + harmonics, exponential decay.
fn bass_note(f0: f64, n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| {
            let t = i as f64 / FS;
            let env = (-t / 1.5).exp() * (1.0 - (-t / 0.003).exp());
            let s: f64 = (1..=6)
                .map(|h| (2.0 * PI * f0 * h as f64 * t).sin() / h as f64)
                .sum();
            (0.4 * env * s) as f32
        })
        .collect()
}

#[test]
fn sub_tracks_bass_notes_with_the_user_scene_settings() {
    let vals = riversxsam_sub();
    assert_eq!(
        vals,
        [1.0, 0.0, 100.0, 40.0, 0.0, 1.0, 0.0, 100.0, 30.0, 0.0]
    );
    let mut m = build(tok("SUB"));
    for (k, &v) in vals.iter().enumerate() {
        m.set_param(k as u16, v);
    }
    m.commit();
    m.reset();
    for (k, &v) in vals.iter().enumerate() {
        assert_eq!(m.param(k as u16), Some(v));
    }
    // E1, A1 and E2 on both halves (A: Oct1 40 %, B: Oct1 30 %)
    for f0 in [41.2f64, 55.0, 82.4] {
        m.reset();
        let x = bass_note(f0, 72_000);
        let (mut l, mut r) = (x.clone(), x.clone());
        run(&mut *m, &mut l, &mut r);
        let (a, b) = (&l[4800..36_000], &r[4800..36_000]);
        let fund = tone(&x[4800..36_000], f0);
        let (sa, sb) = (tone(a, f0 / 2.0), tone(b, f0 / 2.0));
        // a clear octave below, at a level in the range the knobs suggest, A louder than B
        assert!(
            (-20.0..=0.0).contains(&db(sa / fund)),
            "{f0} Hz: sub A {:.1} dB re the fundamental",
            db(sa / fund)
        );
        assert!(
            (db(sa / sb) - db(40.0 / 30.0)).abs() < 1.0,
            "A/B {:.2} dB",
            db(sa / sb)
        );
        // dry passes at 100 %: the fundamental is unchanged by the sub (no energy at f0)
        assert!((db(tone(a, f0) / fund)).abs() < 1.0);
        // the sub follows the note's decay (OC-2 polarity switching: level tracks the input)
        let decay = |y: &[f32]| rms(&y[y.len() - 9600..]) / rms(&y[4800..14_400]);
        let sub_only: Vec<f32> = l.iter().zip(&x).map(|(y, d)| y - d).collect();
        assert!(
            (db(decay(&sub_only)) - db(decay(&x))).abs() < 3.0,
            "sub decay {:.1} dB vs note {:.1} dB",
            db(decay(&sub_only)),
            db(decay(&x))
        );
    }
    // and gates itself in silence after the note
    let mut z = (vec![0.0f32; 24_000], vec![0.0f32; 24_000]);
    run(&mut *m, &mut z.0, &mut z.1);
    assert!(z.0[19_200..]
        .iter()
        .chain(&z.1[19_200..])
        .all(|v| v.abs() < 1e-6));
}

// ---- PIT / PIT2 --------------------------------------------------------------------------------------

#[test]
fn pit_shifts_by_semi_and_cent_within_one_cent() {
    use pit_pos::*;
    for (semi, cent, f0) in [
        (7.0f32, 0.0f32, 220.0f64),
        (-5.0, 0.0, 440.0),
        (12.0, 0.0, 150.0),
        (-12.0, 0.0, 330.0),
        (3.0, 25.0, 262.0),
        (0.0, -50.0, 440.0),
        (-7.0, 37.0, 196.0),
    ] {
        let mut m = StereoPitch::new(FS);
        set(
            &mut m,
            &[
                (SEMI, semi),
                (CENT, cent),
                (DELAY, 5.0),
                (LO_CUT, 10.0),
                (HI_CUT, 20_000.0),
                (MIX, 100.0),
            ],
        );
        m.reset();
        let want = f0 * 2f64.powf((semi as f64 + cent as f64 / 100.0) / 12.0);
        let mut l = sine(f0, 0.5, 48_000);
        let mut r = sine(f0, 0.25, 48_000);
        run(&mut m, &mut l, &mut r);
        for (side, y) in [("L", &l), ("R", &r)] {
            let c = cents(freq(&y[4800..]), want);
            assert!(
                c.abs() < 1.0,
                "{semi} st {cent} ct @ {f0} Hz {side}: {c:.3} cents"
            );
        }
        // constant level (phase-coherent splices) and the image kept
        let pk = l[4800..].iter().fold(0.0f32, |a, v| a.max(v.abs()));
        assert!((pk - 0.5).abs() < 0.06, "peak {pk}");
        assert!((db(rms(&l[4800..]) / rms(&r[4800..])) - 6.02).abs() < 0.3);
        let (lo, hi) = m.wet_delay_range();
        assert!(m.head_delay() >= lo - 1.0 && m.head_delay() <= hi + 1.0);
    }
}

#[test]
fn pit_wet_delay_is_the_delay_parameter() {
    use pit_pos::*;
    for ms in [1.0f32, 5.0, 22.4, 500.0] {
        let mut m = StereoPitch::new(FS);
        set(
            &mut m,
            &[
                (DELAY, ms),
                (LO_CUT, 10.0),
                (HI_CUT, 20_000.0),
                (MIX, 100.0),
            ],
        );
        m.reset();
        let n = (0.6 * FS) as usize;
        let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
        l[0] = 1.0;
        r[0] = 1.0;
        run(&mut m, &mut l, &mut r);
        let k = (0..n)
            .max_by(|&a, &b| l[a].abs().total_cmp(&l[b].abs()))
            .unwrap();
        let want = (ms as f64 * 1e-3 * FS).max(2.0);
        assert!(
            (k as f64 - want).abs() <= 2.0,
            "{ms} ms: peak at {k}, want {want}"
        );
        let (lo, hi) = m.wet_delay_range();
        assert!(lo <= k as f64 + 1.0 && k as f64 <= hi);
    }
    // the dry path is not delayed: mix 50 % keeps the input sample in place
    let mut m = StereoPitch::new(FS);
    set(&mut m, &[(MIX, 50.0), (DELAY, 100.0)]);
    m.reset();
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    l[0] = 1.0;
    r[0] = 1.0;
    m.process(&mut l, &mut r);
    assert_eq!(l[0], 0.5);
    assert_eq!(Registry::max_latency(tok("PIT"), FS, BLOCK), 0);
}

#[test]
fn pit2_voices_shift_and_pan_independently() {
    use pit2_pos::*;
    let mut m = DualPitch::new(FS);
    set(
        &mut m,
        &[
            (SEMI1, 7.0),
            (CENT1, 0.0),
            (DELAY1, 5.0),
            (GAIN1, 100.0),
            (PAN1, -100.0),
            (SEMI2, -5.0),
            (CENT2, 20.0),
            (DELAY2, 10.0),
            (GAIN2, 50.0),
            (PAN2, 100.0),
            (MIX, 100.0),
            (HI_CUT, 20_000.0),
        ],
    );
    m.reset();
    let f0 = 330.0;
    let x = sine(f0, 0.5, 48_000);
    let (mut l, mut r) = (x.clone(), x.clone());
    run(&mut m, &mut l, &mut r);
    let w1 = f0 * 2f64.powf(7.0 / 12.0);
    let w2 = f0 * 2f64.powf(-4.8 / 12.0);
    assert!(cents(freq(&l[4800..]), w1).abs() < 1.0, "voice 1");
    assert!(cents(freq(&r[4800..]), w2).abs() < 1.0, "voice 2");
    // gains: hard-panned voices at 100 % / 50 % of the mono sum
    assert!((db(rms(&l[4800..]) / rms(&x[4800..]))).abs() < 0.5);
    assert!((db(rms(&r[4800..]) / rms(&x[4800..])) + 6.02).abs() < 0.5);
    assert_eq!((m.ratio(0), m.ratio(1)), (w1 / f0, w2 / f0));
    // defaults: detuned -10 / +10 cents, panned -50 / +50, both in both sides
    let mut m = build(tok("PIT2"));
    m.reset();
    let (mut l, mut r) = (x.clone(), x.clone());
    run(&mut *m, &mut l, &mut r);
    assert!(rms(&l[4800..]) > 0.1 && rms(&r[4800..]) > 0.1);
}

#[test]
fn pitch_lines_share_the_slot_arena_cleanly() {
    let mut a = StereoPitch::new(FS);
    let mut b = DualPitch::new(FS);
    assert!(a.arena_len() > 0 && b.arena_len() > 0);
    let arena = SlotArena::new(a.arena_len().max(b.arena_len()));
    // SAFETY: the test runs one model at a time.
    unsafe {
        a.attach_arena(arena.clone());
        b.attach_arena(arena);
    }
    let mut rng = Noise::new(9);
    for _ in 0..200 {
        let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
        rng.fill(&mut l, 0.9);
        rng.fill(&mut r, 0.9);
        a.process(&mut l, &mut r);
    }
    // b takes over without a reset: silence in, silence out (none of a's lines leak)
    for _ in 0..200 {
        let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
        b.process(&mut l, &mut r);
        assert!(l.iter().chain(&r).all(|&v| v == 0.0));
    }
    // and back: a starts clean too
    for _ in 0..200 {
        let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
        a.process(&mut l, &mut r);
        assert!(l.iter().chain(&r).all(|&v| v == 0.0));
    }
}
