//! X051: RT cost of the record capture: one 64-frame block of 32 lanes into a record ring
//! (the writer side drains outside the timed region every 100 blocks).

use criterion::{black_box, criterion_group, criterion_main, Criterion};
use x32_engine::record::RecordRing;

fn bench(c: &mut Criterion) {
    const N: usize = 64;
    const LANES: usize = 32;
    let ring = RecordRing::new(LANES, 48_000);
    let lanes: Vec<Vec<f32>> = (0..LANES)
        .map(|k| {
            (0..N)
                .map(|i| ((i * (k + 3)) as f32 * 0.07).sin())
                .collect()
        })
        .collect();
    let mut out = Vec::with_capacity(48_000 * LANES);
    let mut k = 0u64;
    c.bench_function("record capture 32 lanes / block (64)", |b| {
        b.iter(|| {
            k += 1;
            if k.is_multiple_of(100) {
                out.clear();
                ring.pop(&mut out, usize::MAX);
            }
            black_box(ring.push_with(N, |c| Some(&lanes[c][..])));
        })
    });
}

criterion_group!(benches, bench);
criterion_main!(benches);
