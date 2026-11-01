//! Criterion benches for FX family F2 (X041b): one stereo 64-sample block at 48 kHz per reverb type at
//! its defaults on noise, plus ROOM / HALL at the Rivers.scn settings and HALL at the largest size.

use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};
use x32_blocks::fx::{FxModel, Registry, TypeSpec};
use x32_blocks::models::reverb::TOKENS;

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

fn bench_reverb(c: &mut Criterion) {
    let mut g = c.benchmark_group("fx_reverb");
    g.throughput(Throughput::Elements(BLOCK as u64));
    let mut s = 1u32;
    let src: Vec<f32> = (0..2 * BLOCK)
        .map(|_| {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((s >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0) * 0.5
        })
        .collect();
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let rivers_room: [f32; 16] = [
        60.0, 2.95, 18.0, 3940.0, 68.0, 1.5, 83.0, 5000.0, 1.0, 18.0, 40.0, 25.0, 10.0, 20.0, 0.0,
        0.0,
    ];
    let rivers_hall: [f32; 12] = [
        60.0, 2.8, 54.0, 4470.0, 30.0, 0.0, 76.0, 6600.0, 1.06, 40.0, 140.0, 30.0,
    ];
    let idx = |v: &[f32]| {
        v.iter()
            .enumerate()
            .map(|(i, &x)| (i as u16, x))
            .collect::<Vec<_>>()
    };
    let mut cases: Vec<(String, Box<dyn FxModel>)> = TOKENS
        .iter()
        .map(|t| (format!("{}_default_64", t.to_lowercase()), build(t, &[])))
        .collect();
    cases.push(("room_rivers_64".into(), build("ROOM", &idx(&rivers_room))));
    cases.push(("hall_rivers_64".into(), build("HALL", &idx(&rivers_hall))));
    cases.push(("hall_size100_64".into(), build("HALL", &[(2, 100.0)])));
    for (name, mut m) in cases {
        g.bench_function(name, |b| {
            b.iter(|| {
                l.copy_from_slice(&src[..BLOCK]);
                r.copy_from_slice(&src[BLOCK..]);
                m.process(black_box(&mut l), &mut r);
            })
        });
    }
    g.finish();
}

criterion_group!(benches, bench_reverb);
criterion_main!(benches);
