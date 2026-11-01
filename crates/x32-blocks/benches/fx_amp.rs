//! Criterion benches for family F12 (X041l) amp and tube: one stereo 64-sample block at 48 kHz per
//! type (dual types as both halves through `Dual`), at the defaults and with busy settings (high
//! drive, every EQ knob off-centre), plus a block with a knob gliding (EQ redesign per chunk).

use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};
use x32_blocks::fx::{FxModel, Registry, TypeSpec};

const BLOCK: usize = 64;
const FS: f64 = 48_000.0;

fn build(token: &str, set: &[(u16, f32)]) -> Box<dyn FxModel> {
    let mut m = Registry::build_stereo(TypeSpec::by_token(token).unwrap().number, FS, BLOCK);
    let n = match token {
        "AMP2" => 9,
        "DRV2" => 10,
        _ => 0,
    };
    for &(p, v) in set {
        m.set_param(p, v);
        if n > 0 {
            m.set_param(p + n, v);
        }
    }
    m.commit();
    m.reset();
    m
}

const AMP_BUSY: &[(u16, f32)] = &[
    (0, 9.0),
    (1, 7.0),
    (2, 3.0),
    (3, 8.0),
    (4, 8.0),
    (6, 6.5),
    (7, 3.5),
];
const DRV_BUSY: &[(u16, f32)] = &[
    (0, 90.0),
    (1, 40.0),
    (2, 45.0),
    (3, -8.0),
    (4, 120.0),
    (5, 9_000.0),
    (6, 6.0),
    (8, -4.0),
];

fn bench_amp(c: &mut Criterion) {
    let mut g = c.benchmark_group("fx_amp");
    g.throughput(Throughput::Elements(BLOCK as u64));
    let src: Vec<f32> = (0..2 * BLOCK * 16)
        .map(|i| ((i as f32 * 0.031).sin() + 0.3 * (i as f32 * 0.457).sin()) * 0.4)
        .collect();
    let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
    for (t, busy) in [
        ("AMP", AMP_BUSY),
        ("AMP2", AMP_BUSY),
        ("DRV", DRV_BUSY),
        ("DRV2", DRV_BUSY),
    ] {
        for (case, set) in [("defaults", &[][..]), ("busy", busy)] {
            let mut m = build(t, set);
            let mut k = 0usize;
            g.bench_function(format!("{}_{case}_stereo_64", t.to_lowercase()), |b| {
                b.iter(|| {
                    let o = (k % 16) * 2 * BLOCK;
                    k += 1;
                    l.copy_from_slice(&src[o..o + BLOCK]);
                    r.copy_from_slice(&src[o + BLOCK..o + 2 * BLOCK]);
                    m.process(black_box(&mut l), &mut r);
                })
            });
        }
    }
    // a knob gliding: EQ redesigned every chunk, gains ramping
    for (t, busy, p) in [("AMP", AMP_BUSY, 1u16), ("DRV", DRV_BUSY, 7u16)] {
        let mut m = build(t, busy);
        let mut k = 0usize;
        let (lo, hi) = if t == "AMP" {
            (0.0, 10.0)
        } else {
            (50.0, 400.0)
        };
        g.bench_function(format!("{}_gliding_stereo_64", t.to_lowercase()), |b| {
            b.iter(|| {
                let o = (k % 16) * 2 * BLOCK;
                k += 1;
                m.set_param(p, if k.is_multiple_of(2) { lo } else { hi });
                m.commit();
                l.copy_from_slice(&src[o..o + BLOCK]);
                r.copy_from_slice(&src[o + BLOCK..o + 2 * BLOCK]);
                m.process(black_box(&mut l), &mut r);
            })
        });
    }
    g.finish();
}

criterion_group!(benches, bench_amp);
criterion_main!(benches);
