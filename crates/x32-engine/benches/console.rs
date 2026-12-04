//! X32 console benchmark (X021): the full X32 graph (48 input strips, 16 busses, main LR, M/C,
//! 8 FX, 6 matrices, output patch) at 48 kHz / 64 samples.
//!
//! * `placeholder`: every block Bypass, all bus/matrix sends on: scheduler + summing + copying
//!   overhead of the skeleton itself.
//! * `loaded`: synthetic DSP of plausible size per strip (input strips 16 biquad stages, bus /
//!   main / matrix strips 16, FX slots 32 per side) via `BiquadLoad`.
//! * `meter_capture`: X013 meter publication (block peak of every metered port into the
//!   `LevelBank`), the per-cycle cost `Console::set_meters` adds; `meter_capture_rta` with an
//!   RTA source latched (X039).
//! * `x32_rta_48k`: the X039 RTA analyser (non-RT, meter thread): one 64-sample block and one
//!   50 ms meter tick through the 100 bands.
//!
//! The summary prints, per worker count, hot (back to back) and paced (one cycle per period, RT
//! policy, workers parking) cycle times as % of the 1.333 ms period.

use std::hint::black_box;
use std::time::{Duration, Instant};

use criterion::{criterion_group, BenchmarkId, Criterion};
use x32_engine::dummy::BiquadLoad;
use x32_engine::meters::{LevelBank, PortMeters};
use x32_engine::strip::{block, param, Bypass, Slot, StripBlock};
use x32_engine::topology::{BlockFactory, StripRef, Topology, BUSES, INPUT_STRIPS, MATRICES};
use x32_engine::{rt, Console, ConsoleConfig, EngineConfig, TimeConstraint};

const PERIOD: Duration = Duration::from_nanos(1_333_333);

struct Loaded;
impl BlockFactory for Loaded {
    fn strip_block(&mut self, s: StripRef, slot: Slot) -> Box<dyn StripBlock> {
        let input = s.input_index().is_some();
        match (input, slot) {
            (true, Slot::Gate) => Box::new(BiquadLoad::new(4)),
            (_, Slot::Dyn) => Box::new(BiquadLoad::new(4)),
            (_, Slot::Eq) => Box::new(BiquadLoad::new(if input { 8 } else { 12 })),
            _ => Box::new(Bypass),
        }
    }
    fn fx_block(&mut self, _fx: usize) -> Box<dyn StripBlock> {
        Box::new(BiquadLoad::new(32))
    }
}

fn console(loaded: bool, workers: usize, rt_workers: bool) -> Console {
    let cfg = ConsoleConfig {
        engine: EngineConfig {
            workers,
            rt_workers,
            ..EngineConfig::default()
        },
        ..ConsoleConfig::default()
    };
    let mut c = if loaded {
        Console::build(cfg, &mut Loaded).unwrap()
    } else {
        Console::placeholder(cfg).unwrap()
    };
    // every send on (worst-case summing)
    let t = c.topology().clone();
    let tx = c.param_sender();
    for &b in &t.buses {
        for s in 0..INPUT_STRIPS {
            let _ = tx.set(
                b,
                block::MIX,
                param::SEND + Topology::bus_send(s, x32_engine::strip::tap::POST),
                0.01,
            );
        }
    }
    for b in 0..BUSES {
        let (l, r) = Topology::main_send_bus(b);
        let _ = tx.set(t.main, block::MIX, param::SEND + l, 0.1);
        let _ = tx.set(t.main, block::MIX, param::SEND + r, 0.1);
        let _ = tx.set(
            t.mc,
            block::MIX,
            param::SEND + Topology::mc_send_bus(b),
            0.1,
        );
        for item in t.matrices.iter().take(MATRICES) {
            let _ = tx.set(
                *item,
                block::MIX,
                param::SEND + Topology::mtx_send_bus(b, x32_engine::strip::tap::POST),
                0.1,
            );
        }
    }
    c.warm_up(4);
    c
}

fn cycle(c: &mut Console) -> Duration {
    c.cycle(
        |ch, b| {
            for (i, x) in b.iter_mut().enumerate() {
                *x = (i as f32 * 0.05 * (ch + 1) as f32).sin() * 0.1;
            }
        },
        |_, b| {
            black_box(b[0]);
        },
    )
}

fn paced(c: &mut Console) -> Duration {
    let next = Instant::now() + PERIOD;
    let d = cycle(c);
    while Instant::now() < next {
        std::thread::sleep(Duration::from_micros(200));
    }
    d
}

const WORKERS: [usize; 5] = [0, 1, 3, 5, 7];

fn bench(c: &mut Criterion) {
    let mut grp = c.benchmark_group("x32_console_48k_64");
    grp.measurement_time(Duration::from_secs(2));
    for (name, loaded) in [("placeholder", false), ("loaded", true)] {
        for w in [0usize, 3, 7] {
            let mut con = console(loaded, w, false);
            grp.bench_with_input(BenchmarkId::new(name, w), &w, |b, _| {
                b.iter(|| cycle(&mut con))
            });
        }
    }
    // X013: meter publication per cycle (every metered port's block peak into the LevelBank)
    let mut con = console(false, 0, false);
    cycle(&mut con);
    let bank = LevelBank::shared();
    let pm = PortMeters::for_console(bank.clone(), con.topology());
    grp.bench_function("meter_capture", |b| b.iter(|| pm.capture(con.engine())));
    // X039: the same with an RTA source latched (one extra block copy into the ring)
    bank.rta().request(x32_engine::rta::RtaSel::new(70, true));
    grp.bench_function("meter_capture_rta", |b| b.iter(|| pm.capture(con.engine())));
    grp.finish();
    // X039: the non-RT RTA analyser (100 bands), per 64-sample block and per 50 ms meter tick
    let mut grp = c.benchmark_group("x32_rta_48k");
    let mut a = x32_engine::rta::RtaAnalyser::new(48_000.0);
    let x: Vec<f32> = (0..2400).map(|i| ((i as f32) * 0.13).sin() * 0.5).collect();
    grp.bench_function("analyser_block_64", |b| {
        b.iter(|| a.process(black_box(&x[..64])))
    });
    grp.bench_function("analyser_tick_50ms", |b| {
        b.iter(|| {
            a.process(black_box(&x));
            black_box(a.frame(0.05)[57])
        })
    });
    grp.finish();
}

fn sample(n: usize, mut f: impl FnMut() -> Duration) -> Vec<f64> {
    let mut v: Vec<f64> = (0..n).map(|_| f().as_nanos() as f64).collect();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v
}

fn pctl(v: &[f64], p: f64) -> f64 {
    v[((v.len() - 1) as f64 * p) as usize]
}

fn summary() {
    let per = PERIOD.as_nanos() as f64;
    println!("\n== X021 X32 console summary (48 kHz / 64, period 1333 us; % of period) ==");
    for (name, loaded) in [("placeholder", false), ("loaded", true)] {
        let mut c = console(loaded, 0, false);
        for _ in 0..500 {
            c.engine_mut().process_cycle_serial();
        }
        let serial = pctl(
            &sample(5001, || {
                let t = Instant::now();
                c.engine_mut().process_cycle_serial();
                t.elapsed()
            }),
            0.5,
        );
        drop(c);
        println!(
            "{name}: serial graph work {:.1} us ({:.1}%)",
            serial / 1e3,
            serial / per * 100.0
        );
        for &w in &WORKERS {
            let mut c = console(loaded, w, false);
            for _ in 0..1000 {
                cycle(&mut c);
            }
            let hot = sample(10_001, || cycle(&mut c));
            drop(c);
            let pv = std::thread::spawn(move || {
                let _ = rt::set_current_thread_time_constraint(TimeConstraint::for_period(
                    PERIOD.as_nanos() as u64,
                ));
                let mut c = console(loaded, w, true);
                for _ in 0..100 {
                    paced(&mut c);
                }
                sample(1501, || paced(&mut c))
            })
            .join()
            .unwrap();
            println!(
                "  {w} workers: hot p50 {:6.1} us ({:4.1}%) p99 {:6.1} us | paced p50 {:6.1} us ({:4.1}%) p99 {:6.1} us ({:4.1}%) max {:6.1} us",
                pctl(&hot, 0.5) / 1e3,
                pctl(&hot, 0.5) / per * 100.0,
                pctl(&hot, 0.99) / 1e3,
                pctl(&pv, 0.5) / 1e3,
                pctl(&pv, 0.5) / per * 100.0,
                pctl(&pv, 0.99) / 1e3,
                pctl(&pv, 0.99) / per * 100.0,
                pctl(&pv, 1.0) / 1e3,
            );
        }
    }
}

criterion_group!(benches, bench);

fn main() {
    benches();
    summary();
    Criterion::default().configure_from_args().final_summary();
}
