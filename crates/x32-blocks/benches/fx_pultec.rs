//! Criterion benches for family F9 (X041i) Pultec EQs: one stereo 64-sample block at 48 kHz per
//! type (dual types as both halves through `Dual`), at the defaults (flat knobs, transformer on)
//! and with busy settings (every band in use), plus a block with a knob gliding (coefficient
//! redesign every 16 samples).

use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};
use x32_blocks::fx::{FxModel, Registry, TypeSpec};

const BLOCK: usize = 64;
const FS: f64 = 48_000.0;

fn build(token: &str, set: &[(u16, f32)]) -> Box<dyn FxModel> {
    let mut m = Registry::build_stereo(TypeSpec::by_token(token).unwrap().number, FS, BLOCK);
    // dual types: start both halves from the stereo sibling's defaults (PQ5S defaults to OFF)
    let (stereo, n) = match token {
        "P1A2" => ("P1A", 11),
        "PQ5S" => ("PQ5", 9),
        t => (t, 0),
    };
    let spec = TypeSpec::by_token(stereo).unwrap();
    if n > 0 {
        for p in 0..2 * n {
            m.set_param(p, spec.default(p % n));
        }
    }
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

const P1A_BUSY: &[(u16, f32)] = &[
    (1, 3.0),
    (2, 10.0),
    (3, 60.0),
    (4, 8.0),
    (5, 4.0),
    (6, 7.0),
    (7, 8000.0),
    (8, 5.0),
    (9, 10000.0),
];
const PQ5_BUSY: &[(u16, f32)] = &[
    (1, -2.0),
    (2, 300.0),
    (3, 8.0),
    (4, 1500.0),
    (5, 6.0),
    (6, 4000.0),
    (7, 7.0),
];

fn bench_pultec(c: &mut Criterion) {
    let mut g = c.benchmark_group("fx_pultec");
    g.throughput(Throughput::Elements(BLOCK as u64));
    let src: Vec<f32> = (0..2 * BLOCK * 16)
        .map(|i| ((i as f32 * 0.031).sin() + 0.3 * (i as f32 * 0.457).sin()) * 0.4)
        .collect();
    let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
    for (t, busy) in [
        ("P1A", P1A_BUSY),
        ("P1A2", P1A_BUSY),
        ("PQ5", PQ5_BUSY),
        ("PQ5S", PQ5_BUSY),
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
    // worst case: a knob gliding (redesign of every section each 16 samples)
    for (t, pos) in [("P1A", 2u16), ("PQ5", 3u16)] {
        let mut m = build(t, if t == "P1A" { P1A_BUSY } else { PQ5_BUSY });
        let mut k = 0usize;
        g.bench_function(format!("{}_gliding_stereo_64", t.to_lowercase()), |b| {
            b.iter(|| {
                let o = (k % 16) * 2 * BLOCK;
                k += 1;
                m.set_param(pos, if k.is_multiple_of(2) { 0.0 } else { 10.0 });
                m.commit();
                l.copy_from_slice(&src[o..o + BLOCK]);
                r.copy_from_slice(&src[o + BLOCK..o + 2 * BLOCK]);
                m.process(black_box(&mut l), &mut r);
            })
        });
    }
    g.finish();
}

criterion_group!(benches, bench_pultec);
criterion_main!(benches);
