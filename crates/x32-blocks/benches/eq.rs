//! Criterion benches for the X033 EQ (64-sample blocks at 48 kHz).

use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};
use x32_blocks::eq::{param, BandParams, BandType, Eq, EqKind, EqParams};

const BLOCK: usize = 64;

fn input() -> Vec<f32> {
    (0..BLOCK).map(|i| (i as f32 * 0.031).sin() * 0.5).collect()
}

fn configured(kind: EqKind, bands: &[(usize, BandParams)]) -> Eq {
    let mut eq = Eq::new(kind);
    let mut p = EqParams::defaults(kind);
    p.on = true;
    for &(i, b) in bands {
        p.bands[i] = b;
    }
    eq.set_params(&p);
    eq.reset();
    eq
}

fn bench_eq(c: &mut Criterion) {
    use BandType::*;
    let mut g = c.benchmark_group("eq");
    g.throughput(Throughput::Elements(BLOCK as u64));
    let x = input();
    let mut l = x.clone();
    let mut r = x.clone();

    let ch_bands = [
        (0, BandParams::new(LShv, 120.0, 4.0, 2.0)),
        (1, BandParams::new(Peq, 500.0, -3.0, 2.0)),
        (2, BandParams::new(Veq, 2000.0, 5.0, 1.0)),
        (3, BandParams::new(HShv, 10_000.0, 2.0, 2.0)),
    ];
    let mut ch = configured(EqKind::Input, &ch_bands);
    g.bench_function("channel_4band_mono_64", |b| {
        b.iter(|| {
            l.copy_from_slice(&x);
            ch.process(black_box(&mut l), None);
        })
    });

    let six = [
        (0, BandParams::new(LCut, 40.0, 0.0, 2.0)),
        (1, BandParams::new(LShv, 100.0, 3.0, 2.0)),
        (2, BandParams::new(Peq, 400.0, -4.0, 1.0)),
        (3, BandParams::new(Veq, 1500.0, 6.0, 2.0)),
        (4, BandParams::new(Peq, 5000.0, -2.0, 3.0)),
        (5, BandParams::new(HShv, 12_000.0, 3.0, 2.0)),
    ];
    let mut bus = configured(EqKind::Bus, &six);
    g.bench_function("bus_6band_mono_64", |b| {
        b.iter(|| {
            l.copy_from_slice(&x);
            bus.process(black_box(&mut l), None);
        })
    });

    let mut main = configured(
        EqKind::MainMatrix,
        &[
            (0, BandParams::new(Bs24, 80.0, 0.0, 2.0)),
            (2, BandParams::new(Peq, 400.0, -4.0, 1.0)),
            (3, BandParams::new(Veq, 1500.0, 6.0, 2.0)),
            (4, BandParams::new(Peq, 5000.0, -2.0, 3.0)),
            (5, BandParams::new(Lr24, 16_000.0, 0.0, 2.0)),
        ],
    );
    g.bench_function("main_6band_xover_stereo_64", |b| {
        b.iter(|| {
            l.copy_from_slice(&x);
            r.copy_from_slice(&x);
            main.process(black_box(&mut l), Some(black_box(&mut r)));
        })
    });

    // worst case: all six bands gliding (gain/frequency automation every block)
    let mut glide = configured(EqKind::Bus, &six);
    let mut k = 0u32;
    g.bench_function("bus_6band_all_gliding_64", |b| {
        b.iter(|| {
            k = k.wrapping_add(1);
            for band in 0..6 {
                let g = if k.is_multiple_of(2) { 6.0 } else { -6.0 };
                glide.set_param(param::band(band, param::GAIN), g);
                glide.set_param(
                    param::band(band, param::FREQ),
                    200.0 * (band + 1) as f32 * if k.is_multiple_of(2) { 1.5 } else { 1.0 },
                );
            }
            l.copy_from_slice(&x);
            glide.process(black_box(&mut l), None);
        })
    });

    let mut off = configured(EqKind::Bus, &six);
    off.set_on(false);
    off.reset();
    g.bench_function("bus_off_64", |b| {
        b.iter(|| {
            l.copy_from_slice(&x);
            off.process(black_box(&mut l), None);
        })
    });
    g.finish();
}

criterion_group!(benches, bench_eq);
criterion_main!(benches);
