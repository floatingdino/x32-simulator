//! X034 dynamics block benches: 64-sample blocks at 48 kHz (one engine cycle).

use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};
use x32_blocks::dynamics::*;

const FS: f64 = 48_000.0;
const BLOCK: usize = 64;

fn input(n: usize, f: f32) -> Vec<f32> {
    (0..n).map(|i| (i as f32 * f).sin() * 0.7).collect()
}

fn params() -> DynParams {
    DynParams {
        on: true,
        thr_db: -30.0,
        ratio: 4.0,
        knee: 2.0,
        attack_ms: 10.0,
        release_ms: 100.0,
        ..DynParams::default()
    }
}

fn bench(c: &mut Criterion) {
    let mut g = c.benchmark_group("dynamics");
    g.throughput(Throughput::Elements(BLOCK as u64));
    let src_l = input(BLOCK, 0.031);
    let src_r = input(BLOCK, 0.017);
    let cases: [(&str, DynParams, usize); 6] = [
        ("comp_rms_mono", params(), 1),
        (
            "comp_peak_mono",
            DynParams {
                det: Detector::Peak,
                ..params()
            },
            1,
        ),
        (
            "exp_lin_mono",
            DynParams {
                mode: DynMode::Exp,
                env: Envelope::Lin,
                ..params()
            },
            1,
        ),
        (
            "comp_auto_keyfilter_mono",
            DynParams {
                auto: true,
                filter: KeyFilterParams {
                    on: true,
                    kind: KeyFilterType::Lc12,
                    freq_hz: 120.0,
                },
                ..params()
            },
            1,
        ),
        ("comp_stereo_linked", params(), 2),
        (
            "comp_stereo_unlinked",
            DynParams {
                link: false,
                ..params()
            },
            2,
        ),
    ];
    for (name, p, ch) in cases {
        let mut d = Dynamics::new(p);
        d.prepare(FS, ch);
        let mut l = src_l.clone();
        let mut r = src_r.clone();
        g.bench_function(name, |b| {
            b.iter(|| {
                l.copy_from_slice(&src_l);
                if ch == 2 {
                    r.copy_from_slice(&src_r);
                    d.process(&mut [&mut l, &mut r], None);
                } else {
                    d.process(&mut [&mut l], None);
                }
                black_box((&l, &r, d.gain_reduction_db()));
            })
        });
    }
    let mut d = Dynamics::new(params());
    g.bench_function("off_bypass_mono", |b| {
        let mut l = src_l.clone();
        d.set_param(param::ON, 0.0);
        d.commit();
        b.iter(|| {
            d.process(&mut [&mut l], None);
            black_box(&l);
        })
    });
    let mut d = Dynamics::new(params());
    g.bench_function("commit_full", |b| {
        let mut k = 0u32;
        b.iter(|| {
            k = k.wrapping_add(1);
            d.set_param(param::THR, -((k % 60) as f32));
            d.set_param(param::FILTER_F, 100.0 + (k % 1000) as f32);
            d.commit();
            black_box(d.params());
        })
    });
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
