//! Criterion benches for family F10 (X041j) vintage compressors: one stereo 64-sample block at
//! 48 kHz per type (dual types as both halves through `Dual`), at the defaults on a signal hot
//! enough to compress, plus the `Rivers.scn` pair (FAC2 + LEC2, both halves each).

use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};
use x32_blocks::fx::{FxModel, Registry, TypeSpec};

const BLOCK: usize = 64;
const FS: f64 = 48_000.0;

fn build(token: &str, params: &[f32]) -> Box<dyn FxModel> {
    let mut m = Registry::build_stereo(TypeSpec::by_token(token).unwrap().number, FS, BLOCK);
    for (k, &v) in params.iter().enumerate() {
        m.set_param(k as u16, v);
    }
    m.commit();
    m.reset();
    m
}

fn bench_vcomp(c: &mut Criterion) {
    let mut g = c.benchmark_group("fx_vcomp");
    g.throughput(Throughput::Elements(BLOCK as u64));
    // 16 blocks of a hot, varying signal (~ -6 dBFS peaks)
    let src: Vec<f32> = (0..2 * BLOCK * 16)
        .map(|i| ((i as f32 * 0.031).sin() + 0.3 * (i as f32 * 0.457).sin()) * 0.4)
        .collect();
    let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
    for t in ["FAC", "FAC1M", "FAC2", "LEC", "LEC2", "ULC", "ULC2"] {
        let mut m = build(t, &[]);
        let mut k = 0usize;
        g.bench_function(format!("{}_stereo_64", t.to_lowercase()), |b| {
            b.iter(|| {
                let o = (k % 16) * 2 * BLOCK;
                k += 1;
                l.copy_from_slice(&src[o..o + BLOCK]);
                r.copy_from_slice(&src[o + BLOCK..o + 2 * BLOCK]);
                m.process(black_box(&mut l), &mut r);
            })
        });
    }
    let mut fac2 = build(
        "FAC2",
        &[
            1.0, -10.5, 1.4, 2.0, 100.0, -6.0, 100.0, 1.0, -10.5, 1.5, 5.0, 100.0, -6.0, 100.0,
        ],
    );
    let mut lec2 = build(
        "LEC2",
        &[1.0, 36.0, 48.0, 0.0, 1.0, 1.0, 40.0, 40.0, 0.0, 1.0],
    );
    let mut k = 0usize;
    g.bench_function("rivers_fac2_plus_lec2_64", |b| {
        b.iter(|| {
            let o = (k % 16) * 2 * BLOCK;
            k += 1;
            l.copy_from_slice(&src[o..o + BLOCK]);
            r.copy_from_slice(&src[o + BLOCK..o + 2 * BLOCK]);
            fac2.process(black_box(&mut l), &mut r);
            lec2.process(black_box(&mut l), &mut r);
        })
    });
    g.finish();
}

criterion_group!(benches, bench_vcomp);
criterion_main!(benches);
