//! Criterion benches for FX family F3 (X041c): one stereo 64-sample block at 48 kHz per type at its
//! defaults on noise, plus the heavy settings (VREV Vintage ON, VRM size 100 / Freeze, GATE at density 50,
//! and GATE / RVRS during a tap-set crossfade).

use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};
use x32_blocks::fx::{FxModel, Registry, TypeSpec};
use x32_blocks::models::vintage::TOKENS;

const BLOCK: usize = 64;
const FS: f64 = 48_000.0;

fn build(tok: &str, params: &[(u16, f32)]) -> Box<dyn FxModel> {
    let mut m = Registry::build_stereo(TypeSpec::by_token(tok).unwrap().number, FS, BLOCK);
    for &(p, v) in params {
        m.set_param(p, v);
    }
    m.commit();
    m.reset();
    m
}

fn bench_vintage(c: &mut Criterion) {
    let mut g = c.benchmark_group("fx_vintage");
    g.throughput(Throughput::Elements(BLOCK as u64));
    let mut s = 1u32;
    let src: Vec<f32> = (0..2 * BLOCK)
        .map(|_| {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((s >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0) * 0.5
        })
        .collect();
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let mut cases: Vec<(String, Box<dyn FxModel>)> = TOKENS
        .iter()
        .map(|t| (format!("{}_default_64", t.to_lowercase()), build(t, &[])))
        .collect();
    cases.push((
        "vrev_vintage_rear_64".into(),
        build("VREV", &[(3, 1.0), (4, 1.0)]),
    ));
    cases.push(("vrm_size100_64".into(), build("VRM", &[(2, 100.0)])));
    cases.push(("vrm_freeze_64".into(), build("VRM", &[(12, 1.0)])));
    cases.push(("gate_density50_64".into(), build("GATE", &[(3, 50.0)])));
    for (name, mut m) in cases {
        g.bench_function(name, |b| {
            b.iter(|| {
                l.copy_from_slice(&src[..BLOCK]);
                r.copy_from_slice(&src[BLOCK..]);
                m.process(black_box(&mut l), &mut r);
            })
        });
    }
    // worst case of the shaped types: every block crossfades two full tap sets (a parameter is
    // changed every block, so a fade is always running)
    for (tok, pos, a, b) in [("GATE", 3u16, 49.0f32, 50.0f32), ("RVRS", 1, 990.0, 1000.0)] {
        let mut m = build(tok, &[(3, 50.0)]);
        let mut flip = false;
        g.bench_function(format!("{}_crossfade_64", tok.to_lowercase()), |bch| {
            bch.iter(|| {
                flip = !flip;
                m.set_param(pos, if flip { a } else { b });
                m.commit();
                l.copy_from_slice(&src[..BLOCK]);
                r.copy_from_slice(&src[BLOCK..]);
                m.process(black_box(&mut l), &mut r);
            })
        });
    }
    g.finish();
}

criterion_group!(benches, bench_vintage);
criterion_main!(benches);
