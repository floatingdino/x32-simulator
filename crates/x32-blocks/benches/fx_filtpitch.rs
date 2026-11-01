//! Criterion benches for family F6 (X041f): one 64-sample block at 48 kHz per type (stereo models
//! stereo, SUB one half on a mono block), on noise at the defaults and at busy settings (FILT
//! 4-pole with LFO + envelope, PIT +7 / PIT2 +7 / -5 semitones).

use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};
use x32_blocks::fx::harness::Noise;
use x32_blocks::fx::FxModel;
use x32_blocks::models::filtpitch::{
    mood::MoodFilter, panner::Panner, pitch::DualPitch, pitch::StereoPitch, rotary::Rotary,
    sub::SubOctaver,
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

fn bench_filtpitch(c: &mut Criterion) {
    let mut g = c.benchmark_group("fx_filtpitch");
    g.throughput(Throughput::Elements(BLOCK as u64));
    // noise plus a 220 Hz tone (the pitch shifters' splice search sees periodic material)
    let mut src = vec![0.0f32; BLOCK * 64];
    Noise::new(1).fill(&mut src, 0.3);
    for (i, v) in src.iter_mut().enumerate() {
        *v += 0.4 * (2.0 * std::f32::consts::PI * 220.0 * i as f32 / FS as f32).sin();
    }
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let mut k = 0usize;
    let mut stereo = |name: &str, m: &mut dyn FxModel| {
        g.bench_function(name, |b| {
            b.iter(|| {
                let o = (k % 63) * BLOCK;
                k += 1;
                l.copy_from_slice(&src[o..o + BLOCK]);
                r.copy_from_slice(&src[o..o + BLOCK]);
                m.process(black_box(&mut l), &mut r);
            })
        });
    };
    let mut filt = MoodFilter::new(FS);
    prep(&mut filt, &[]);
    stereo("filt_default_stereo_64", &mut filt);
    let mut filt = MoodFilter::new(FS);
    prep(&mut filt, &[(1, 80.0), (6, 1.0), (11, 60.0), (12, 1.0)]);
    stereo("filt_lfo_env_4pole_stereo_64", &mut filt);
    let mut rota = Rotary::new(FS);
    prep(&mut rota, &[(7, 1.0)]);
    stereo("rota_fast_stereo_64", &mut rota);
    let mut pan = Panner::new(FS);
    prep(&mut pan, &[(4, 50.0), (5, 50.0)]);
    stereo("pan_env_stereo_64", &mut pan);
    let mut pit = StereoPitch::new(FS);
    prep(&mut pit, &[]);
    stereo("pit_default_stereo_64", &mut pit);
    let mut pit = StereoPitch::new(FS);
    prep(&mut pit, &[(0, 7.0), (2, 22.4)]);
    stereo("pit_plus7_stereo_64", &mut pit);
    let mut pit2 = DualPitch::new(FS);
    prep(&mut pit2, &[(0, 7.0), (6, -5.0)]);
    stereo("pit2_plus7_minus5_stereo_64", &mut pit2);
    let mut x = vec![0.0f32; BLOCK];
    let mut sub = SubOctaver::new(FS);
    prep(&mut sub, &[(4, 50.0)]);
    let mut j = 0usize;
    g.bench_function("sub_half_mono_64", |b| {
        b.iter(|| {
            let o = (j % 63) * BLOCK;
            j += 1;
            x.copy_from_slice(&src[o..o + BLOCK]);
            sub.process_mono(black_box(&mut x));
        })
    });
    g.finish();
}

criterion_group!(benches, bench_filtpitch);
criterion_main!(benches);
