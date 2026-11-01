//! Criterion benches for the X030 primitives (64-sample blocks at 48 kHz unless noted).

use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};
use x32_dsp::delay::Interp;
use x32_dsp::design::{self, BandSplitter, BesselNorm, LrCrossover};
use x32_dsp::diffuse::{hadamard, householder};
use x32_dsp::dynamics::{compressor_gain_db, limiter_gain};
use x32_dsp::lfo::wave;
use x32_dsp::shaper::{soft_clip, Adaa1, Adaa2, Curve};
use x32_dsp::*;

const FS: f64 = 48_000.0;
const BLOCK: usize = 64;

fn input(n: usize) -> Vec<f32> {
    (0..n).map(|i| (i as f32 * 0.031).sin() * 0.5).collect()
}

fn bench_modulation(c: &mut Criterion) {
    let mut g = c.benchmark_group("modulation");
    g.throughput(Throughput::Elements(BLOCK as u64));
    let mut out = vec![0.0f32; BLOCK];
    let mut lfo = Lfo::new(0.7, FS);
    g.bench_function("lfo_sine_64", |b| {
        b.iter(|| {
            for o in out.iter_mut() {
                *o = wave::sine(lfo.tick() as f32);
            }
            black_box(&out);
        })
    });
    let mut drift = Drift::new(1, 3.0, FS);
    g.bench_function("drift_64", |b| {
        b.iter(|| {
            for o in out.iter_mut() {
                *o = drift.tick();
            }
            black_box(&out);
        })
    });
    let buf = input(BLOCK);
    let mut ahr = AhrEnvelope::new(1.0, 10.0, 100.0, FS);
    g.bench_function("ahr_envelope_64", |b| {
        b.iter(|| {
            for (o, &x) in out.iter_mut().zip(&buf) {
                *o = ahr.tick(x);
            }
            black_box(&out);
        })
    });
    let mut glide = SlewGlide::new(0.0, 0.05, 0.05, 1e5, FS);
    glide.set_target(1e4);
    g.bench_function("slew_glide_64", |b| {
        b.iter(|| {
            for o in out.iter_mut() {
                *o = glide.tick() as f32;
            }
            black_box(&out);
        })
    });
    g.finish();
}

fn bench_delay_reverb(c: &mut Criterion) {
    let mut g = c.benchmark_group("delay_reverb");
    g.throughput(Throughput::Elements(BLOCK as u64));
    let buf = input(BLOCK);
    let mut out = vec![0.0f32; BLOCK];
    let mut line = DelayLine::new(96_000);
    let mut tap = CrossfadeTap::new(1000.0);
    let mut flip = false;
    g.bench_function("crossfade_tap_fading_64", |b| {
        b.iter(|| {
            flip = !flip;
            let d = if flip { 1000.0 } else { 40_000.0 };
            for (o, &x) in out.iter_mut().zip(&buf) {
                line.push(x);
                *o = tap.read(&line, d, 1.0 / 64.0, Interp::Lagrange3);
            }
            black_box(&out);
        })
    });
    let mut fixed = FixedDelay::<64>::new(50);
    g.bench_function("fixed_delay_64", |b| {
        b.iter(|| {
            for (o, &x) in out.iter_mut().zip(&buf) {
                *o = fixed.tick(x);
            }
            black_box(&out);
        })
    });
    let mut ap = SchroederAllpass::new(1000, 347);
    g.bench_function("schroeder_allpass_64", |b| {
        b.iter(|| {
            for (o, &x) in out.iter_mut().zip(&buf) {
                *o = ap.tick(x, 0.6);
            }
            black_box(&out);
        })
    });
    let mut comb = DampedComb::new(2000, 1557);
    g.bench_function("damped_comb_64", |b| {
        b.iter(|| {
            for (o, &x) in out.iter_mut().zip(&buf) {
                *o = comb.tick(x, 0.85, 0.3);
            }
            black_box(&out);
        })
    });
    let mut lanes = LaneBiquads::<16>::default();
    for i in 0..16 {
        lanes.set(i, Coeffs::high_shelf(FS, 4000.0, 0.7, -3.0));
    }
    g.bench_function("fdn16_lanes_hadamard_64", |b| {
        b.iter(|| {
            for &x in &buf {
                let mut v = [x; 16];
                lanes.tick(&mut v);
                hadamard(&mut v);
                black_box(&v);
            }
        })
    });
    g.bench_function("householder16_64", |b| {
        b.iter(|| {
            for &x in &buf {
                let mut v = [x; 16];
                householder(&mut v);
                black_box(&v);
            }
        })
    });
    g.finish();
}

fn bench_pitch(c: &mut Criterion) {
    let mut g = c.benchmark_group("pitch");
    g.throughput(Throughput::Elements(BLOCK as u64));
    let mut voice = GrainVoice::new(ShiftCfg::harmonizer(FS));
    let mut line = DelayLine::new(voice.line_len(20.0));
    let ratio = pitch::ratio(7.0, 0.0);
    voice.reset(ratio, 20.0);
    let mut n = 0u64;
    let mut out = vec![0.0f32; BLOCK];
    g.bench_function("grain_voice_up5th_64", |b| {
        b.iter(|| {
            for o in out.iter_mut() {
                n += 1;
                line.push((n as f32 * 0.0577).sin() * 0.5);
                *o = voice.tick(&line, ratio, 20.0);
            }
            black_box(&out);
        })
    });
    g.finish();
}

fn bench_shaper_dyn(c: &mut Criterion) {
    let mut g = c.benchmark_group("shaper_dynamics");
    g.throughput(Throughput::Elements(BLOCK as u64));
    let buf = input(BLOCK);
    let mut out = vec![0.0f32; BLOCK];
    g.bench_function("soft_clip_64", |b| {
        b.iter(|| {
            for (o, &x) in out.iter_mut().zip(&buf) {
                *o = soft_clip(black_box(x) * 4.0);
            }
        })
    });
    let mut a1 = Adaa1::default();
    g.bench_function("adaa1_tanh_64", |b| {
        b.iter(|| {
            for (o, &x) in out.iter_mut().zip(&buf) {
                *o = a1.tanh(x as f64 * 4.0) as f32;
            }
            black_box(&out);
        })
    });
    let mut a2 = Adaa2::default();
    let curve = Curve::new(0.9, 1.1);
    g.bench_function("adaa2_curve_64", |b| {
        b.iter(|| {
            for (o, &x) in out.iter_mut().zip(&buf) {
                *o = a2.tick(curve, x as f64 * 4.0) as f32;
            }
            black_box(&out);
        })
    });
    g.bench_function("compressor_gain_64", |b| {
        b.iter(|| {
            for (o, &x) in out.iter_mut().zip(&buf) {
                *o = compressor_gain_db(black_box(x) * 40.0, -20.0, 4.0, 6.0);
            }
        })
    });
    g.bench_function("limiter_gain_64", |b| {
        b.iter(|| {
            for (o, &x) in out.iter_mut().zip(&buf) {
                *o = limiter_gain(black_box(x).abs() as f64 * 2.0, 0.9, 3.0) as f32;
            }
        })
    });
    let mut smax = SlidingMax::new(512, 48);
    let mut mavg = MovingAverage::new(512, 48, 1.0);
    g.bench_function("sliding_max_plus_mean_64", |b| {
        b.iter(|| {
            for (o, &x) in out.iter_mut().zip(&buf) {
                *o = mavg.push(smax.push(x.abs()));
            }
            black_box(&out);
        })
    });
    g.finish();
}

fn bench_meters(c: &mut Criterion) {
    let mut g = c.benchmark_group("meters");
    g.throughput(Throughput::Elements(BLOCK as u64));
    let l = input(BLOCK);
    let r: Vec<f32> = l.iter().map(|x| -0.7 * x).collect();
    let mut lm = LoudnessMeter::new(2, FS);
    g.bench_function("loudness_stereo_64", |b| {
        b.iter(|| lm.push_planar(black_box(&[&l, &r])))
    });
    let mut tp = TruePeakMeter::new(2);
    g.bench_function("true_peak_stereo_64", |b| {
        b.iter(|| tp.push_planar(black_box(&[&l, &r])))
    });
    let mut corr = CorrelationMeter::new(0.2, FS);
    g.bench_function("correlation_64", |b| {
        b.iter(|| corr.push_block(black_box(&l), &r))
    });
    // control-rate readout of the integrated / LRA histograms
    lm.push_planar(&[&input(48_000 * 4), &input(48_000 * 4)]);
    g.throughput(Throughput::Elements(1));
    g.bench_function("integrated_plus_lra_readout", |b| {
        b.iter(|| black_box((lm.integrated_lufs(), lm.loudness_range())))
    });
    g.finish();
}

fn bench_design(c: &mut Criterion) {
    let mut g = c.benchmark_group("design");
    let veq = design::proto::vintage_peak(1.4, -9.0);
    g.bench_function("veq_bilinear", |b| {
        b.iter(|| black_box(veq).bilinear(FS, black_box(9000.0)))
    });
    g.bench_function("veq_matched_with_check", |b| {
        b.iter(|| black_box(veq).design(FS, black_box(9000.0), design::Discretisation::Matched))
    });
    g.bench_function("peak_orfanidis", |b| {
        b.iter(|| design::peak_orfanidis(FS, black_box(9000.0), 1.4, 6.0))
    });
    g.bench_function("lowpass_matched", |b| {
        b.iter(|| design::lowpass_matched(FS, black_box(15_000.0), 0.707))
    });
    g.bench_function("bessel4_db3", |b| {
        b.iter(|| {
            design::bessel(
                biquad::CutKind::Lowpass,
                FS,
                black_box(1000.0),
                4,
                BesselNorm::Db3,
            )
        })
    });
    g.throughput(Throughput::Elements(BLOCK as u64));
    let buf = input(BLOCK);
    let mut out = vec![0.0f32; BLOCK];
    let mut xo = LrCrossover::new(FS, 800.0, 8);
    g.bench_function("lr8_split_64", |b| {
        b.iter(|| {
            for (o, &x) in out.iter_mut().zip(&buf) {
                let (lo, hi) = xo.split(x as f64);
                *o = (lo - hi) as f32;
            }
            black_box(&out);
        })
    });
    let mut split = BandSplitter::new(FS, &[80.0, 320.0, 1260.0, 5000.0], 8);
    let mut bands = [0.0f32; 6];
    g.bench_function("band_splitter_5x_lr8_64", |b| {
        b.iter(|| {
            for &x in &buf {
                split.split(x, &mut bands);
                black_box(&bands);
            }
        })
    });
    g.finish();
}

criterion_group!(
    benches,
    bench_modulation,
    bench_delay_reverb,
    bench_pitch,
    bench_shaper_dyn,
    bench_meters,
    bench_design
);
criterion_main!(benches);
