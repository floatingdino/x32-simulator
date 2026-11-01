//! Scheduler deadline test (X021 acceptance): the X32 graph with a synthetic load of
//! `STRIP_US` µs busy time in each of the 48 input strips (serial work 48 x 40 µs = 1.92 ms,
//! i.e. 144 % of the 1.333 ms period at 48 kHz / 64) must meet the deadline when run on the
//! worker pool, both hot (cycles back to back) and paced (one cycle per period, RT policy,
//! workers parking between cycles: the production regime). Its own test binary so nothing
//! else competes for cores.

use std::time::{Duration, Instant};

use x32_engine::dummy::SpinLoad;
use x32_engine::strip::{Bypass, Slot, StripBlock};
use x32_engine::topology::StripRef;
use x32_engine::{rt, Console, ConsoleConfig, EngineConfig, TimeConstraint};

const STRIP_US: u64 = 40;
const PERIOD: Duration = Duration::from_nanos(1_333_333);

fn console(workers: usize, rt_workers: bool) -> Console {
    let cfg = ConsoleConfig {
        engine: EngineConfig {
            workers,
            rt_workers,
            ..EngineConfig::default()
        },
        ..ConsoleConfig::default()
    };
    let mut f = |s: StripRef, slot: Slot| -> Box<dyn StripBlock> {
        if s.input_index().is_some() && slot == Slot::Gate {
            Box::new(SpinLoad {
                ns: STRIP_US * 1000,
            })
        } else {
            Box::new(Bypass)
        }
    };
    Console::build(cfg, &mut f).unwrap()
}

fn cycle(c: &mut Console) -> Duration {
    c.cycle(|_, b| b.fill(0.1), |_, _| {})
}

fn pctl(v: &mut [Duration], p: f64) -> Duration {
    v.sort();
    v[((v.len() - 1) as f64 * p) as usize]
}

#[test]
fn synthetic_48_strip_load_meets_48k_64_deadline() {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    if cores < 4 {
        eprintln!("only {cores} cores: deadline test skipped");
        return;
    }
    let workers = (cores - 1).min(7);

    // Sanity: serially this load cannot meet the deadline.
    let mut c = console(0, false);
    let mut serial: Vec<Duration> = (0..20).map(|_| cycle(&mut c)).collect();
    let serial_p50 = pctl(&mut serial, 0.5);
    assert!(serial_p50 > PERIOD, "serial {serial_p50:?}");
    drop(c);

    // Hot.
    let mut c = console(workers, false);
    for _ in 0..200 {
        cycle(&mut c);
    }
    let mut hot: Vec<Duration> = (0..1000).map(|_| cycle(&mut c)).collect();
    let (hot_p50, hot_p99) = (pctl(&mut hot, 0.5), pctl(&mut hot, 0.99));
    drop(c);

    // Paced, RT driver + RT workers.
    let (paced, over) = std::thread::spawn(move || {
        let _ = rt::set_current_thread_time_constraint(TimeConstraint::for_period(
            PERIOD.as_nanos() as u64,
        ));
        let mut c = console(workers, true);
        c.warm_up(100);
        let mut v = Vec::with_capacity(750);
        let mut next = Instant::now();
        for _ in 0..750 {
            next += PERIOD;
            v.push(cycle(&mut c));
            while Instant::now() < next {
                std::thread::sleep(Duration::from_micros(100));
            }
        }
        let over = v.iter().filter(|&&d| d > PERIOD).count();
        (v, over)
    })
    .join()
    .unwrap();
    let mut paced = paced;
    let (p50, p99, max) = (
        pctl(&mut paced, 0.5),
        pctl(&mut paced, 0.99),
        pctl(&mut paced, 1.0),
    );
    eprintln!(
        "{workers} workers, serial p50 {serial_p50:?} | hot p50 {hot_p50:?} p99 {hot_p99:?} | \
         paced p50 {p50:?} p99 {p99:?} max {max:?}, {over}/750 over the {PERIOD:?} period"
    );
    assert!(hot_p99 < PERIOD, "hot p99 {hot_p99:?}");
    assert!(p50 < PERIOD.mul_f64(0.75), "paced p50 {p50:?}");
    assert!(over <= 7, "{over} paced cycles over the period");
}
