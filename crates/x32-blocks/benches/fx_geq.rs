//! Criterion benches for the X040 reference models GEQ / GEQ2 (family F1, X041a extends): one
//! stereo block with every band boosted (worst case) and with all bands flat (the skip path),
//! and one GEQ2 half on a mono block.

use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};
use x32_blocks::fx::FxModel;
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
    g.finish();
}

criterion_group!(benches, bench_geq);
criterion_main!(benches);
