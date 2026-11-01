//! X03B: cost of the automixer per block (8 channels, both groups, 64 samples at 48 kHz).

use criterion::{black_box, criterion_group, criterion_main, Criterion};
use x32_engine::mix::automix::{param, Automix, AutomixShared, CHANNELS};
use x32_engine::ProcessCtx;

fn bench(c: &mut Criterion) {
    const N: usize = 64;
    let sh = AutomixShared::new(48_000.0);
    let mut am: Vec<Automix> = (0..CHANNELS).map(|k| Automix::new(sh.clone(), k)).collect();
    for (k, a) in am.iter_mut().enumerate() {
        a.set_param(param::GROUP, 1.0 + (k % 2) as f32);
        a.set_param(param::WEIGHT, k as f32 - 4.0);
    }
    let pre: Vec<Vec<f32>> = (0..CHANNELS)
        .map(|k| {
            (0..N)
                .map(|i| ((i * (k + 3)) as f32 * 0.07).sin() * 0.3)
                .collect()
        })
        .collect();
    let mut out = vec![[0.0f32; N]; 3 * CHANNELS];
    let mut cycle = 0u64;
    c.bench_function("automix 8 ch / block (64)", |b| {
        b.iter(|| {
            cycle += 1;
            let ctx = ProcessCtx {
                cycle,
                block_size: N,
                sample_rate: 48_000.0,
            };
            for (k, a) in am.iter_mut().enumerate() {
                let [p, l, r] = &mut out[3 * k..3 * k + 3] else {
                    unreachable!()
                };
                a.process(&ctx, &pre[k], false, &mut [p, l, r]);
            }
            black_box(&out);
        })
    });
}

criterion_group!(benches, bench);
criterion_main!(benches);
