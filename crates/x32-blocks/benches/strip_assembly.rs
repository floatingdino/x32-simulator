//! X035 full-scene benchmark: the assembled console (`x32_blocks::assembly::ConsoleBlocks`, real
//! input / gate / dynamics / EQ blocks in every strip) at 48 kHz / 64 samples, store-driven, after a
//! Rivers.scn recall with **every** block forced active on all 32 channels (low cut, delay, gate,
//! compressor, 4 EQ bands with gain) and on every bus / main / M/C / matrix (compressor, 6 EQ
//! bands). FX are still Bypass (X040).
//!
//! * `full`: unlinked channels.
//! * `full_linked`: all 16 channel pairs, 8 bus pairs and 3 matrix pairs stereo-linked (each
//!   channel / bus / matrix also runs its partner side for the shared gate/dyn detection; busses
//!   and matrices recompute the partner's send sum, X037).
//!
//! The summary prints serial graph work and, per worker count, hot (back to back) and paced (one
//! cycle per period, RT policy) cycle times as % of the 1.333 ms period.

use std::hint::black_box;
use std::sync::Arc;
use std::time::{Duration, Instant};

use criterion::{criterion_group, BenchmarkId, Criterion};
use x32_blocks::assembly::build_console;
use x32_engine::{rt, Console, ConsoleConfig, EngineConfig, TimeConstraint};
use x32_model::ParamStore;

const PERIOD: Duration = Duration::from_nanos(1_333_333);

fn scene(path: &str) -> Vec<String> {
    let p = format!("{}/../../{path}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(p)
        .unwrap()
        .lines()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .map(str::to_string)
        .collect()
}

fn store(linked: bool) -> Arc<ParamStore> {
    let st = ParamStore::new();
    for l in scene("data/schema/x32-defaults.scn")
        .iter()
        .chain(&scene("fixtures/Rivers.scn"))
    {
        st.apply_line(l, 0).unwrap();
    }
    let mut extra = Vec::new();
    for ch in 1..=32 {
        let p = format!("/ch/{ch:02}");
        extra.push(format!("{p}/preamp +0.0 OFF ON 24 80"));
        extra.push(format!("{p}/delay ON 2.5"));
        extra.push(format!("{p}/gate ON EXP3 -50.0 40.0 1 20 150 0"));
        extra.push(format!("{p}/gate/filter ON 3.0 990.9"));
        extra.push(format!(
            "{p}/dyn ON COMP RMS LOG -30.0 4.0 2 4.00 10 10 100 POST 0 100 OFF"
        ));
        extra.push(format!("{p}/dyn/filter ON LC12 120.0"));
        extra.push(format!("{p}/eq ON"));
        for (b, f) in [(1, "120.0"), (2, "500.0"), (3, "2k00"), (4, "8k00")] {
            extra.push(format!("{p}/eq/{b} PEQ {f} +3.00 1.5"));
        }
    }
    let six = |p: &str, extra: &mut Vec<String>| {
        // busses have a key source field, main / matrix do not
        let key = if p.starts_with("/bus") { "0 " } else { "" };
        extra.push(format!(
            "{p}/dyn ON COMP RMS LOG -20.0 3.0 2 2.00 10 10 100 POST {key}100 OFF"
        ));
        extra.push(format!("{p}/eq ON"));
        for b in 1..=6 {
            extra.push(format!("{p}/eq/{b} PEQ 1k00 +2.00 1.0"));
        }
    };
    for b in 1..=16 {
        six(&format!("/bus/{b:02}"), &mut extra);
    }
    for m in 1..=6 {
        six(&format!("/mtx/{m:02}"), &mut extra);
    }
    six("/main/st", &mut extra);
    six("/main/m", &mut extra);
    let link = if linked { "ON" } else { "OFF" };
    extra.push(format!("/config/chlink {}", [link; 16].join(" ")));
    extra.push(format!("/config/buslink {}", [link; 8].join(" ")));
    extra.push(format!("/config/mtxlink {}", [link; 3].join(" ")));
    extra.push("/config/linkcfg ON ON ON ON".into());
    for l in &extra {
        st.apply_line(l, 0).unwrap_or_else(|e| panic!("{l}: {e}"));
    }
    Arc::new(st)
}

fn console(linked: bool, workers: usize, rt_workers: bool) -> (Console, Arc<ParamStore>) {
    let cfg = ConsoleConfig {
        engine: EngineConfig {
            workers,
            rt_workers,
            ..EngineConfig::default()
        },
        ..ConsoleConfig::default()
    };
    let (mut c, _) = build_console(cfg).unwrap();
    let st = store(linked);
    c.attach_store(&st).unwrap();
    for _ in 0..50 {
        cycle(&mut c);
    }
    (c, st)
}

fn cycle(c: &mut Console) -> Duration {
    c.cycle(
        |ch, b| {
            for (i, x) in b.iter_mut().enumerate() {
                *x = (i as f32 * 0.05 * (ch + 1) as f32).sin() * 0.3;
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

const WORKERS: [usize; 4] = [0, 3, 5, 7];

fn bench(cr: &mut Criterion) {
    let mut grp = cr.benchmark_group("x32_strip_assembly_48k_64");
    grp.measurement_time(Duration::from_secs(2));
    for (name, linked) in [("full", false), ("full_linked", true)] {
        for w in [0usize, 3] {
            let (mut c, _st) = console(linked, w, false);
            grp.bench_with_input(BenchmarkId::new(name, w), &w, |b, _| {
                b.iter(|| cycle(&mut c))
            });
        }
    }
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
    println!(
        "\n== X035/X037 assembled console, full scene (48 kHz / 64, period 1333 us; % of period) =="
    );
    for (name, linked) in [("full", false), ("full_linked", true)] {
        let (mut c, _st) = console(linked, 0, false);
        for _ in 0..500 {
            c.engine_mut().process_cycle_serial();
        }
        let serial = pctl(
            &sample(3001, || {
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
            let (mut c, st) = console(linked, w, false);
            for _ in 0..500 {
                cycle(&mut c);
            }
            let hot = sample(5001, || cycle(&mut c));
            drop((c, st));
            let pv = std::thread::spawn(move || {
                let _ = rt::set_current_thread_time_constraint(TimeConstraint::for_period(
                    PERIOD.as_nanos() as u64,
                ));
                let (mut c, _st) = console(linked, w, true);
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
