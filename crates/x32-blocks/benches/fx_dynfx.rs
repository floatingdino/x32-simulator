//! Criterion benches for family F8 (X041h) dynamics FX: one 64-sample block at 48 kHz per type
//! (stereo models stereo, dual types one half on a mono block), on noise at busy settings.

use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};
use x32_blocks::fx::harness::Noise;
use x32_blocks::fx::FxModel;
use x32_blocks::models::dynfx::{
    combinator::Combinator, deesser::DeEsser, limiter::Limiter, wave::Wave,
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

fn bench_dynfx(c: &mut Criterion) {
    let mut g = c.benchmark_group("fx_dynfx");
    g.throughput(Throughput::Elements(BLOCK as u64));
    let mut src = vec![0.0f32; BLOCK * 32];
    Noise::new(1).fill(&mut src, 0.7);
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let mut k = 0usize;
    let mut stereo = |name: &str, m: &mut dyn FxModel| {
        g.bench_function(name, |b| {
            b.iter(|| {
                let o = (k % 31) * BLOCK;
                k += 1;
                l.copy_from_slice(&src[o..o + BLOCK]);
                r.copy_from_slice(&src[o + BLOCK..o + 2 * BLOCK]);
                m.process(black_box(&mut l), &mut r);
            })
        });
    };
    let mut des = DeEsser::stereo(FS);
    prep(&mut des, &[(0, 40.0), (1, 40.0)]);
    stereo("des_st_stereo_64", &mut des);
    let mut des_ms = DeEsser::stereo(FS);
    prep(
        &mut des_ms,
        &[(0, 40.0), (1, 40.0), (2, 30.0), (3, 30.0), (5, 1.0)],
    );
    stereo("des_ms_stereo_64", &mut des_ms);
    let mut lim = Limiter::new(FS);
    prep(
        &mut lim,
        &[
            (0, 6.0),
            (1, -1.0),
            (2, 20.0),
            (4, 0.07),
            (5, 458.0),
            (7, 1.0),
        ],
    );
    stereo("lim_stereo_64", &mut lim);
    let mut cmb = Combinator::new(FS, 2);
    prep(&mut cmb, &[(11, -20.0)]);
    stereo("cmb_lr8_stereo_64", &mut cmb);
    let mut cmb12 = Combinator::new(FS, 2);
    prep(&mut cmb12, &[(11, -20.0), (9, 12.0)]);
    stereo("cmb_lr2_stereo_64", &mut cmb12);

    let mut x = vec![0.0f32; BLOCK];
    let mut mono = |name: &str, m: &mut dyn FxModel| {
        g.bench_function(name, |b| {
            b.iter(|| {
                let o = (k % 31) * BLOCK;
                k += 1;
                x.copy_from_slice(&src[o..o + BLOCK]);
                m.process_mono(black_box(&mut x));
            })
        });
    };
    let mut des2 = DeEsser::half(FS);
    prep(&mut des2, &[(0, 40.0), (1, 40.0)]);
    mono("des2_half_mono_64", &mut des2);
    let mut wavd = Wave::new(FS);
    prep(&mut wavd, &[(0, 60.0), (1, -40.0), (2, 3.0)]);
    mono("wavd_half_mono_64", &mut wavd);
    let mut cmb2 = Combinator::new(FS, 1);
    prep(&mut cmb2, &[(11, -20.0)]);
    mono("cmb2_half_mono_64", &mut cmb2);
    g.finish();
}

criterion_group!(benches, bench_dynfx);
criterion_main!(benches);
