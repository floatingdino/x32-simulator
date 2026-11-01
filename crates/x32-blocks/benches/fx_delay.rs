//! Criterion benches for the delay family (X041d): one stereo 64-sample block at 48 kHz per type
//! at its defaults, plus `DLY` while every time change is crossfading (worst case) and in mode M.

use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};
use x32_blocks::fx::FxModel;
use x32_blocks::models::delay::{dly, StereoDelay, TapDelay};

const BLOCK: usize = 64;
const FS: f64 = 48_000.0;

fn bench_delay(c: &mut Criterion) {
    let mut g = c.benchmark_group("fx_delay");
    g.throughput(Throughput::Elements(BLOCK as u64));
    let x: Vec<f32> = (0..BLOCK).map(|i| (i as f32 * 0.031).sin() * 0.5).collect();
    let (mut l, mut r) = (x.clone(), x.clone());

    let mut run = |name: &str, m: &mut dyn FxModel, g: &mut criterion::BenchmarkGroup<_>| {
        g.bench_function(name, |b| {
            b.iter(|| {
                l.copy_from_slice(&x);
                r.copy_from_slice(&x);
                m.process(black_box(&mut l), &mut r);
            })
        });
    };

    let mut d = StereoDelay::new(FS);
    run("dly_defaults_stereo_64", &mut d, &mut g);

    let mut m = StereoDelay::new(FS);
    m.set_param(dly::MODE, 2.0);
    m.commit();
    run("dly_mono_mode_stereo_64", &mut m, &mut g);

    // a time change every block: both heads always crossfading
    let mut fading = StereoDelay::new(FS);
    let mut t = 100.0f32;
    g.bench_function("dly_crossfading_stereo_64", |b| {
        b.iter(|| {
            t = if t > 2900.0 { 100.0 } else { t + 37.0 };
            fading.set_param(dly::TIME, t);
            fading.commit();
            l.copy_from_slice(&x);
            r.copy_from_slice(&x);
            fading.process(black_box(&mut l), &mut r);
        })
    });

    let mut l3 = x.clone();
    let mut r3 = x.clone();
    let mut three = TapDelay::three(FS);
    g.bench_function("3tap_defaults_stereo_64", |b| {
        b.iter(|| {
            l3.copy_from_slice(&x);
            r3.copy_from_slice(&x);
            three.process(black_box(&mut l3), &mut r3);
        })
    });
    let mut four = TapDelay::four(FS);
    g.bench_function("4tap_defaults_stereo_64", |b| {
        b.iter(|| {
            l3.copy_from_slice(&x);
            r3.copy_from_slice(&x);
            four.process(black_box(&mut l3), &mut r3);
        })
    });
    g.finish();
}

criterion_group!(benches, bench_delay);
criterion_main!(benches);
