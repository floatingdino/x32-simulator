//! Criterion benches for family F11 (X041k): one 64-sample block at 48 kHz per type (stereo models
//! stereo, dual halves one half on a mono block), on noise at the defaults and at busy settings.

use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};
use x32_blocks::fx::harness::Noise;
use x32_blocks::fx::FxModel;
use x32_blocks::models::enhance::{
    edison::Edison, enhancer::Enhancer, exciter::Exciter, imager::Imager, maxer::SoundMaxer,
};

const BLOCK: usize = 64;
const FS: f64 = 48_000.0;

fn prep(m: &mut dyn FxModel, settings: &[(u16, f32)]) {
    for &(p, v) in settings {
        m.set_param(p, v);
    }
    m.commit();
    m.reset();
}

fn bench_enhance(c: &mut Criterion) {
    let mut g = c.benchmark_group("fx_enhance");
    g.throughput(Throughput::Elements(BLOCK as u64));
    let mut src = vec![0.0f32; BLOCK * 64];
    Noise::new(1).fill(&mut src, 0.5);
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let mut k = 0usize;
    let mut run = |name: &str, m: &mut dyn FxModel, stereo: bool| {
        g.bench_function(name, |b| {
            b.iter(|| {
                let o = (k % 63) * BLOCK;
                k += 1;
                l.copy_from_slice(&src[o..o + BLOCK]);
                if stereo {
                    r.copy_from_slice(&src[o + 1..o + 1 + BLOCK]);
                    m.process(black_box(&mut l), &mut r);
                } else {
                    m.process_mono(black_box(&mut l));
                }
            })
        });
    };
    let mut enh = Enhancer::stereo(FS);
    prep(&mut enh, &[]);
    run("enh_default_stereo_64", &mut enh, true);
    let mut enh = Enhancer::stereo(FS);
    prep(&mut enh, &[(2, 80.0), (4, 80.0), (6, 80.0), (8, 1.0)]);
    run("enh_busy_solo_stereo_64", &mut enh, true);
    let mut enh2 = Enhancer::half(FS);
    prep(&mut enh2, &[]);
    run("enh2_half_mono_64", &mut enh2, false);
    let mut exc = Exciter::stereo(FS);
    prep(&mut exc, &[]);
    run("exc_default_stereo_64", &mut exc, true);
    let mut exc = Exciter::stereo(FS);
    prep(
        &mut exc,
        &[(0, 2000.0), (1, 80.0), (2, 80.0), (4, 100.0), (5, 100.0)],
    );
    run("exc_busy_stereo_64", &mut exc, true);
    let mut exc2 = Exciter::half(FS);
    prep(&mut exc2, &[(4, 50.0)]);
    run("exc2_half_mono_64", &mut exc2, false);
    let mut img = Imager::new(FS);
    prep(&mut img, &[(0, 30.0), (1, -20.0), (2, 40.0), (3, 6.0)]);
    run("img_busy_stereo_64", &mut img, true);
    let mut edi = Edison::new(FS);
    prep(&mut edi, &[(3, 30.0), (4, -20.0), (5, 10.0), (6, 20.0)]);
    run("edi_busy_stereo_64", &mut edi, true);
    let mut son = SoundMaxer::new(FS);
    prep(&mut son, &[]);
    run("son_half_mono_64", &mut son, false);
    g.finish();
}

criterion_group!(benches, bench_enhance);
criterion_main!(benches);
