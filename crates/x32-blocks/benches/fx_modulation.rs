//! Criterion benches for the modulation family (X041e): one stereo 64-sample block at 48 kHz per
//! type at its defaults, plus the worst cases (PHAS 12 stages with envelope modulation, DIMC with
//! all four buttons, FLNG at full width / feedback).

use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};
use x32_blocks::fx::FxModel;
use x32_blocks::models::modulation::{dimc, flng, phas, DimensionChorus, ModDelayFx, Phaser};

const BLOCK: usize = 64;
const FS: f64 = 48_000.0;

fn bench_modulation(c: &mut Criterion) {
    let mut g = c.benchmark_group("fx_modulation");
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

    run("crs_defaults_stereo_64", &mut ModDelayFx::chorus(FS));
    run("flng_defaults_stereo_64", &mut ModDelayFx::flanger(FS));
    let mut f = ModDelayFx::flanger(FS);
    for (p, v) in [
        (flng::WIDTH_L, 100.0),
        (flng::WIDTH_R, 100.0),
        (flng::FEED, -90.0),
    ] {
        f.set_param(p, v);
    }
    f.commit();
    run("flng_full_stereo_64", &mut f);

    run("phas_defaults_stereo_64", &mut Phaser::new(FS));
    let mut p = Phaser::new(FS);
    for (k, v) in [
        (phas::STAGES, 12.0),
        (phas::ENV_MOD, 100.0),
        (phas::RESO, 80.0),
    ] {
        p.set_param(k, v);
    }
    p.commit();
    run("phas_12_stages_env_stereo_64", &mut p);

    run("dimc_defaults_stereo_64", &mut DimensionChorus::new(FS));
    let mut d = DimensionChorus::new(FS);
    for k in [dimc::SW1, dimc::SW2, dimc::SW3, dimc::SW4] {
        d.set_param(k, 1.0);
    }
    d.commit();
    run("dimc_all_buttons_stereo_64", &mut d);
    g.finish();
}

criterion_group!(benches, bench_modulation);
criterion_main!(benches);
