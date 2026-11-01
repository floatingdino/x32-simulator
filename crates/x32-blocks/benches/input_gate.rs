//! Criterion benches for the X031 input stage / low cut and the X032 gate (64-sample mono blocks at
//! 48 kHz, as one engine cycle of one channel).

use criterion::{black_box, criterion_group, criterion_main, Criterion, Throughput};
use x32_blocks::gate::{param as gp, GateBlock};
use x32_blocks::input::{param as ip, InputBlock, InputConfig};
use x32_blocks::key::{KeyBank, KeyOut};
use x32_blocks::lowcut::{LowCut, Slope};
use x32_engine::strip::{StripAudio, StripBlock};
use x32_engine::ProcessCtx;

const FS: f64 = 48_000.0;
const BLOCK: usize = 64;

fn signal(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| (i as f32 * 0.031).sin() * 0.5 * if (i / 4800) % 2 == 0 { 1.0 } else { 0.001 })
        .collect()
}

fn ctx(cycle: u64) -> ProcessCtx {
    ProcessCtx {
        cycle,
        block_size: BLOCK,
        sample_rate: FS as f32,
    }
}

/// Run `b` over a 1 s programme, one 64-sample block per iteration.
fn bench_block(
    c: &mut criterion::BenchmarkGroup<'_, criterion::measurement::WallTime>,
    name: &str,
    mut b: impl StripBlock,
) {
    let src = signal(48_000);
    let mut buf = [0.0f32; BLOCK];
    let mut pos = 0;
    let mut cycle = 1;
    c.bench_function(name, |bn| {
        bn.iter(|| {
            buf.copy_from_slice(&src[pos..pos + BLOCK]);
            pos = (pos + BLOCK) % (48_000 - BLOCK);
            cycle += 1;
            b.process(&ctx(cycle), &mut StripAudio::mono(&mut buf));
            black_box(&buf);
        })
    });
}

fn bench_input(c: &mut Criterion) {
    let mut g = c.benchmark_group("input");
    g.throughput(Throughput::Elements(BLOCK as u64));
    let mut b = InputBlock::new(InputConfig::channel(FS), None);
    b.set_param(ip::TRIM, 3.0);
    b.reset();
    bench_block(&mut g, "gain_only_64", b);
    let mut b = InputBlock::new(InputConfig::channel(FS), None);
    b.set_param(ip::HEADAMP_GAIN, 20.0);
    b.set_param(ip::INVERT, 1.0);
    b.set_param(ip::HP_ON, 1.0);
    b.set_param(ip::HP_SLOPE, 2.0);
    b.set_param(ip::HPF, 80.0);
    b.set_param(ip::DELAY_ON, 1.0);
    b.set_param(ip::DELAY_TIME, 12.3);
    b.reset();
    bench_block(&mut g, "full_lc24_delay_64", b);
    let bank = KeyBank::new(BLOCK);
    let mut b = InputBlock::new(InputConfig::channel(FS), Some(KeyOut::new(bank.clone(), 0)));
    let mut consumer = x32_blocks::key::KeyIn::new(bank);
    consumer.route(Some(0));
    b.set_param(ip::HP_ON, 1.0);
    b.reset();
    bench_block(&mut g, "lc24_publish_key_64", b);
    g.finish();

    let mut g = c.benchmark_group("lowcut");
    g.throughput(Throughput::Elements(BLOCK as u64));
    for (s, name) in [(Slope::Db12, "lc12_64"), (Slope::Db24, "lc24_64")] {
        let mut lc = LowCut::new(FS);
        lc.set_on(true);
        lc.set_slope(s);
        lc.reset();
        let mut buf = signal(BLOCK);
        g.bench_function(name, |bn| {
            bn.iter(|| {
                lc.process(&mut [&mut buf[..]]);
                black_box(&buf);
            })
        });
    }
    let mut lc = LowCut::new(FS);
    lc.set_on(true);
    lc.reset();
    let mut buf = signal(BLOCK);
    let mut up = false;
    g.bench_function("lc24_gliding_64", |bn| {
        bn.iter(|| {
            up = !up;
            lc.set_freq(if up { 400.0 } else { 20.0 });
            lc.process(&mut [&mut buf[..]]);
            black_box(&buf);
        })
    });
    g.finish();
}

fn bench_gate(c: &mut Criterion) {
    let mut g = c.benchmark_group("gate");
    g.throughput(Throughput::Elements(BLOCK as u64));
    for (mode, name) in [
        (0.0, "exp2_64"),
        (2.0, "exp4_64"),
        (3.0, "gate_64"),
        (4.0, "duck_64"),
    ] {
        let mut b = GateBlock::new(FS, BLOCK, None);
        b.set_param(gp::ON, 1.0);
        b.set_param(gp::MODE, mode);
        b.set_param(gp::THR, -30.0);
        b.set_param(gp::RANGE, 40.0);
        b.set_param(gp::ATTACK, 5.0);
        b.set_param(gp::HOLD, 20.0);
        b.set_param(gp::RELEASE, 100.0);
        b.reset();
        bench_block(&mut g, name, b);
    }
    let bank = KeyBank::new(BLOCK);
    let mut b = GateBlock::new(FS, BLOCK, Some(bank));
    b.set_param(gp::ON, 1.0);
    b.set_param(gp::MODE, 3.0);
    b.set_param(gp::THR, -30.0);
    b.set_param(gp::KEYSRC, 49.0);
    b.set_param(gp::FILTER_ON, 1.0);
    b.set_param(gp::FILTER_TYPE, 8.0);
    b.reset();
    bench_block(&mut g, "gate_extkey_bp10_64", b);
    g.finish();
}

criterion_group!(benches, bench_input, bench_gate);
criterion_main!(benches);
