//! Zero-allocation check: every primitive's per-sample / per-block API must not touch the heap after
//! construction. A counting global allocator records allocations made on the test thread while armed.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use x32_dsp::biquad::{CutKind, SmoothedBiquad};
use x32_dsp::detector::{DetectMode, ReleaseMode};
use x32_dsp::gain::{db_to_lin_fast, lin_to_db_fast, FaderGainTable};
use x32_dsp::svf::SvfMode;
use x32_dsp::*;

struct Counting;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ARMED.try_with(|a| {
            if a.get() {
                COUNT.with(|c| c.set(c.get() + 1));
            }
        });
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new: usize) -> *mut u8 {
        let _ = ARMED.try_with(|a| {
            if a.get() {
                COUNT.with(|c| c.set(c.get() + 1));
            }
        });
        System.realloc(ptr, layout, new)
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn count_allocs(f: impl FnOnce()) -> usize {
    COUNT.with(|c| c.set(0));
    ARMED.with(|a| a.set(true));
    f();
    ARMED.with(|a| a.set(false));
    COUNT.with(|c| c.get())
}

#[test]
fn process_paths_do_not_allocate() {
    let fs = 48_000.0;
    // ---- construction (allocation allowed) ----
    let mut bq = Biquad::new(Coeffs::peak(fs, 1000.0, 1.0, 6.0));
    let mut bq64 = BiquadF64::new(Coeffs::highpass(fs, 20.0, 0.707));
    let mut sbq = SmoothedBiquad::new(Coeffs::IDENTITY, 64);
    let mut cas = Cascade::butterworth(CutKind::Highpass, fs, 80.0, 8);
    let mut bank = BiquadBank::new(48, 4);
    let mut svf = Svf::new(SvfMode::Lowpass, fs, 1000.0, 0.707, 0.0);
    let mut sm = OnePoleSmoother::new(0.0, 0.01, fs);
    let mut ramp = LinearRamp::new(0.0, 64);
    let mut env = EnvelopeFollower::new(
        DetectMode::MeanSquare,
        0.001,
        0.1,
        ReleaseMode::ProgramDependent {
            charge_tau_s: 0.3,
            slow_tau_s: 1.0,
        },
        fs,
    );
    let mut peak = PeakDetector::new(0.3, fs);
    let mut rms = RmsWindow::new(4800, 2400);
    let mut dl = DelayLine::new(4800);
    let mut ap = AllpassReader::default();
    let mut os2 = Oversampler2x::new(64);
    let mut os4 = Oversampler4x::new(64);
    let table = FaderGainTable::fader();
    let mut planar: Vec<Vec<f32>> = (0..48).map(|_| vec![0.1; 64]).collect();
    let mut interleaved = vec![0.1f32; 48 * 64];
    let mut buf = [0.0f32; 64];
    let mut out = [0.0f32; 64];
    let mut hi2 = [0.0f32; 128];
    let mut hi4 = [0.0f32; 256];

    // ---- process (no allocation allowed) ----
    let n = count_allocs(|| {
        let _guard = DenormalGuard::new();
        for block in 0..8 {
            for (i, x) in buf.iter_mut().enumerate() {
                *x = ((block * 64 + i) as f32 * 0.05).sin();
            }
            bq.process_block(&mut buf);
            bq64.process_block(&mut buf);
            sbq.set_target(Coeffs::low_shelf(fs, 200.0 + block as f64, 0.7, 3.0));
            sbq.process_block(&mut buf);
            cas.set_sections(&biquad::butterworth(CutKind::Lowpass, fs, 15_000.0, 4));
            cas.process_block(&mut buf);
            bank.set_coeffs(block, block % 4, Coeffs::peak(fs, 500.0, 2.0, 3.0));
            {
                let mut it = planar.iter_mut();
                let mut refs: [&mut [f32]; 48] =
                    std::array::from_fn(|_| it.next().unwrap().as_mut_slice());
                bank.process_planar(&mut refs);
            }
            bank.process_interleaved(&mut interleaved);
            bank.flush_denormals();
            svf.set(SvfMode::Bell, fs, 1000.0 + block as f64, 1.0, 6.0);
            svf.process_block(&mut buf);
            sm.set_target(block as f32);
            sm.fill(&mut out);
            sm.advance(64);
            ramp.set_target(-(block as f32));
            ramp.fill(&mut out);
            env.process_block(&buf, &mut out);
            peak.process_block(&buf);
            rms.process_block(&buf);
            for &x in &buf {
                dl.push(x);
                let _ = dl.read_linear(100.5)
                    + dl.read_lagrange3(200.25)
                    + dl.read_allpass(&mut ap, 300.7);
                let _ = db_to_lin_fast(lin_to_db_fast(x.abs() + 1e-3)) + table.lookup(x * 10.0);
            }
            os2.process(&mut buf, |hi| hi.iter_mut().for_each(|v| *v = v.tanh()));
            os4.process(&mut buf, |hi| hi.iter_mut().for_each(|v| *v = v.tanh()));
            os2.upsample(&buf, &mut hi2);
            os2.downsample(&hi2, &mut out);
            os4.upsample(&buf, &mut hi4);
            os4.downsample(&hi4, &mut out);
        }
    });
    assert_eq!(n, 0, "allocations on the process path: {n}");
    // Self-check: the counter does see allocations.
    assert!(
        count_allocs(|| {
            std::hint::black_box(vec![1u8; 4]);
        }) > 0
    );
    assert!(buf.iter().all(|x| x.is_finite()));
}

/// X030 primitives: design functions (control-rate, but allocation-free too), modulation, diffusion, pitch,
/// shapers, dynamics helpers and meters.
#[test]
fn x030_primitives_do_not_allocate() {
    use x32_dsp::delay::Interp;
    use x32_dsp::design::{self, BandSplitter, BesselNorm, LrCrossover};
    use x32_dsp::diffuse::{hadamard, householder, t60_gain};
    use x32_dsp::dynamics::{compressor_gain_db, expander_gain_db, isp_peak, limiter_gain};
    use x32_dsp::lfo::wave;
    use x32_dsp::shaper::{soft_clip, Adaa1, Adaa2, BiasedTanh, Curve, RectAdaa};

    let fs = 48_000.0;
    // ---- construction (allocation allowed) ----
    let mut lfo = Lfo::new(0.5, fs);
    let mut drift = Drift::new(3, 2.0, fs);
    let mut sh = SampleHold::new(4);
    let mut rng = Rng::new(5);
    let mut ahr = AhrEnvelope::new(1.0, 10.0, 100.0, fs);
    let mut glide = SlewGlide::new(0.0, 0.01, 0.05, 1e5, fs);
    let mut line = DelayLine::new(48_000);
    let mut tap = CrossfadeTap::new(100.0);
    let mut fixed = FixedDelay::<64>::new(17);
    let mut ap = SchroederAllpass::new(1000, 347);
    let mut comb = DampedComb::new(2000, 1557);
    let mut lanes = LaneBiquads::<8>::default();
    let mut voice = GrainVoice::new(ShiftCfg::harmonizer(fs));
    let mut pline = DelayLine::new(voice.line_len(20.0));
    voice.reset(1.5, 20.0);
    let mut a1 = Adaa1::default();
    let mut a2 = Adaa2::default();
    let mut ra = RectAdaa::default();
    let bt = BiasedTanh::new(0.2);
    let curve = Curve::new(0.9, 1.2);
    let mut smax = SlidingMax::new(256, 48);
    let mut mavg = MovingAverage::new(256, 48, 1.0);
    let mut lm = LoudnessMeter::new(2, fs);
    let mut tp = TruePeakMeter::new(2);
    let mut corr = CorrelationMeter::new(0.2, fs);
    let mut xo = LrCrossover::new(fs, 800.0, 4);
    let mut split = BandSplitter::new(fs, &[80.0, 320.0, 1260.0, 5000.0], 8);
    let mut bands = [0.0f32; 6];
    let mut bq = Biquad::new(Coeffs::IDENTITY);

    let n = count_allocs(|| {
        let mut acc = 0.0f32;
        for i in 0..4096 {
            let x = (i as f32 * 0.031).sin() * 0.8;
            let ph = lfo.tick();
            acc += wave::sine(ph as f32) + wave::tri(ph as f32) + wave::skew(ph as f32, 0.3);
            acc += drift.tick() + sh.tick(ph) + rng.bipolar() * 1e-3;
            acc += ahr.tick(x);
            glide.set_target((i % 1000) as f64);
            acc += glide.tick() as f32 * 1e-6;
            line.push(x);
            let d = if i < 2000 { 100.0 } else { 900.0 };
            acc += tap.read(&line, d, 0.01, Interp::Lagrange3);
            acc += fixed.tick(x);
            acc += ap.tick(x, 0.6) + ap.tick_frac(x, 0.5, 120.5);
            acc += comb.tick(x, t60_gain(1557.0, 2.0, fs) as f32, 0.3);
            let mut v = [x; 8];
            lanes.tick(&mut v);
            hadamard(&mut v);
            householder(&mut v);
            acc += v[3];
            pline.push(x);
            acc += voice.tick(&pline, 1.5, 20.0);
            acc += a1.tanh(x as f64 * 4.0) as f32;
            acc += a1.tick(x as f64, |u| bt.f(u), |u| bt.big_f(u)) as f32;
            acc += a2.tick(curve, x as f64 * 3.0) as f32 + ra.tick(x as f64) as f32;
            acc += soft_clip(x * 3.0);
            acc += smax.push(x.abs()) + mavg.push(x);
            acc += compressor_gain_db(x * 40.0, -20.0, 4.0, 6.0)
                + expander_gain_db(x * 40.0, -30.0, 2.0, 0.0, 40.0);
            acc += limiter_gain(x.abs() as f64, 0.9, 3.0) as f32;
            acc += isp_peak(&[0.1, x as f64, -0.2, 0.3]) as f32;
            lm.push_frame(&[x, -x]);
            acc += tp.push_frame(&[x, 0.5 * x]);
            corr.push(x, 0.3 * x);
            let (lo, hi) = xo.split(x as f64);
            acc += (lo + hi) as f32;
            split.split(x, &mut bands);
            acc += bands.iter().sum::<f32>();
            if i % 64 == 0 {
                // control-rate redesigns stay allocation-free as well
                bq.set_coeffs(design::peak_orfanidis(fs, 9000.0, 1.0, 6.0));
                bq.set_coeffs(design::lowpass_matched(fs, 15_000.0, 0.7));
                bq.set_coeffs(design::lowpass1_matched(fs, 15_000.0));
                bq.set_coeffs(design::tilt(fs, 700.0, 3.0));
                let s = design::bessel(CutKind::Highpass, fs, 120.0, 4, BesselNorm::Phase);
                cas_len(&s);
                xo.set(fs, 900.0 + i as f64, 8);
            }
            acc += bq.process(x);
        }
        acc += lm.momentary() as f32 * 0.0 + corr.value() as f32;
        std::hint::black_box((lm.integrated_lufs(), lm.loudness_range(), lm.short_term()));
        std::hint::black_box(acc);
    });
    assert_eq!(n, 0, "allocations on X030 process paths: {n}");
}

fn cas_len(s: &x32_dsp::biquad::Sections) -> usize {
    std::hint::black_box(s.len)
}
