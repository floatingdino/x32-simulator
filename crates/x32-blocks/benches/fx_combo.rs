//! Criterion benches for the combination family (X041g): one stereo 64-sample block at 48 kHz per
//! type at its defaults, plus the worst cases (D/FL with full flanger feedback and cross pattern,
//! MODD HALL in parallel with full depth at 10 Hz).

use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};
use x32_blocks::fx::FxModel;
use x32_blocks::models::combo::{modd, pos, Combo, Kind};

const BLOCK: usize = 64;
const FS: f64 = 48_000.0;

fn bench_combo(c: &mut Criterion) {
    let mut g = c.benchmark_group("fx_combo");
    g.throughput(Throughput::Elements(BLOCK as u64));
    let x: Vec<f32> = (0..BLOCK).map(|i| (i as f32 * 0.031).sin() * 0.5).collect();
    let (mut l, mut r) = (x.clone(), x.clone());

    let mut run = |name: &str, m: &mut dyn FxModel| {
        g.bench_function(name, |b| {
            b.iter(|| {
                l.copy_from_slice(&x);
                r.copy_from_slice(&x);
                m.process(black_box(&mut l), &mut r);
            })
        });
    };

    for (name, kind) in [
        ("drv_defaults_stereo_64", Kind::DelayReverb),
        ("crr_defaults_stereo_64", Kind::ChorusReverb),
        ("flr_defaults_stereo_64", Kind::FlangerReverb),
        ("dcr_defaults_stereo_64", Kind::DelayChorus),
        ("dfl_defaults_stereo_64", Kind::DelayFlanger),
        ("modd_defaults_stereo_64", Kind::ModDelay),
    ] {
        run(name, &mut Combo::new(kind, FS));
    }

    let mut d = Combo::new(Kind::DelayFlanger, FS);
    for (p, v) in [
        (pos::PATTERN, 13.0),
        (pos::FEEDBACK, 100.0),
        (10, -90.0),
        (7, 100.0),
    ] {
        d.set_param(p, v);
    }
    d.commit();
    run("dfl_cross_full_feed_stereo_64", &mut d);

    let mut m = Combo::new(Kind::ModDelay, FS);
    for (p, v) in [
        (modd::SERIAL, 0.0),
        (modd::RTYPE, 2.0),
        (modd::DECAY, 10.0),
        (modd::DEPTH, 100.0),
        (modd::SPEED, 10.0),
    ] {
        m.set_param(p, v);
    }
    m.commit();
    run("modd_par_hall_full_stereo_64", &mut m);
    g.finish();
}

criterion_group!(benches, bench_combo);
criterion_main!(benches);
