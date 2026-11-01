//! Criterion benches for the graphic EQ family (X040 reference GEQ / GEQ2, X041a TEQ / TEQ2): one
//! stereo block with every band boosted (worst case) and with all bands flat (the skip path), one
//! GEQ2 / TEQ2 half on a mono block, a TEQ commit on the control thread (closed form + post), and
//! the off-RT TruEQ solve (solver thread) for a musical curve and for a worst-case slider set.

use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};
use x32_blocks::fx::FxModel;
use x32_blocks::models::geq::truq::solve;
use x32_blocks::models::geq::{Geq, BANDS, LEVEL};

const BLOCK: usize = 64;

fn bench_geq(c: &mut Criterion) {
    let mut g = c.benchmark_group("fx_geq");
    g.throughput(Throughput::Elements(BLOCK as u64));
    let x: Vec<f32> = (0..BLOCK).map(|i| (i as f32 * 0.031).sin() * 0.5).collect();
    let (mut l, mut r) = (x.clone(), x.clone());

    let mut busy = Geq::new("GEQ", 48_000.0, 2);
    for b in 0..BANDS as u16 {
        busy.set_param(b, if b % 2 == 0 { 6.0 } else { -4.5 });
    }
    busy.set_param(LEVEL, -3.0);
    busy.commit();
    busy.reset();
    g.bench_function("geq_31_bands_stereo_64", |b| {
        b.iter(|| {
            l.copy_from_slice(&x);
            r.copy_from_slice(&x);
            busy.process(black_box(&mut l), &mut r);
        })
    });

    let mut flat = Geq::new("GEQ", 48_000.0, 2);
    g.bench_function("geq_flat_stereo_64", |b| {
        b.iter(|| {
            l.copy_from_slice(&x);
            r.copy_from_slice(&x);
            flat.process(black_box(&mut l), &mut r);
        })
    });

    let mut half = Geq::new("GEQ2", 48_000.0, 1);
    for b in 0..BANDS as u16 {
        half.set_param(b, 3.0);
    }
    half.commit();
    half.reset();
    g.bench_function("geq2_half_31_bands_mono_64", |b| {
        b.iter(|| {
            l.copy_from_slice(&x);
            half.process_mono(black_box(&mut l));
        })
    });

    let mut teq = Geq::new("TEQ", 48_000.0, 2);
    for b in 0..BANDS as u16 {
        teq.set_param(b, if b % 2 == 0 { 6.0 } else { -4.5 });
    }
    teq.commit();
    teq.solve_blocking();
    teq.reset();
    g.bench_function("teq_31_bands_stereo_64", |b| {
        b.iter(|| {
            l.copy_from_slice(&x);
            r.copy_from_slice(&x);
            teq.process(black_box(&mut l), &mut r);
        })
    });

    let mut teq2 = Geq::new("TEQ2", 48_000.0, 1);
    for b in 0..BANDS as u16 {
        teq2.set_param(b, 3.0);
    }
    teq2.commit();
    teq2.solve_blocking();
    teq2.reset();
    g.bench_function("teq2_half_31_bands_mono_64", |b| {
        b.iter(|| {
            l.copy_from_slice(&x);
            teq2.process_mono(black_box(&mut l));
        })
    });

    let mut cm = Geq::new("TEQ", 48_000.0, 2);
    let mut k = 0u16;
    g.bench_function("teq_commit_one_fader_control_thread", |b| {
        b.iter(|| {
            k = (k + 1) % BANDS as u16;
            cm.set_param(k, if k.is_multiple_of(2) { 9.0 } else { -6.0 });
            cm.commit();
        })
    });
    g.finish();

    let mut s = c.benchmark_group("fx_teq_solver");
    let musical: [f32; BANDS] = std::array::from_fn(|i| {
        let x = i as f32 / 30.0;
        (12.0 * (x * 6.0).sin() * (1.0 - x)).round()
    });
    s.bench_function("solve_musical_curve", |b| {
        b.iter(|| solve(48_000.0, black_box(&musical)))
    });
    let wild: [f32; BANDS] = std::array::from_fn(|i| if i % 2 == 0 { 15.0 } else { -15.0 });
    s.bench_function("solve_alternating_15db_worst_case", |b| {
        b.iter(|| solve(48_000.0, black_box(&wild)))
    });
    s.finish();
}

criterion_group!(benches, bench_geq);
criterion_main!(benches);
