//! X060 perf suite gate (`x32_render::perf`, `docs/perf.md`): the worst-case scene (every strip
//! block on, every send on, the 8 FX slots on their heaviest types, FX 5-8 inserted, main LR
//! insert on the critical path) on the daemon's console.
//!
//! * `make check`: [`worst_case_scene_runs`], a functional run that holds under any machine
//!   load (the scene builds, recalls cleanly, produces finite non-silent audio on main LR, the
//!   adaptive worker count settles inside the pool).
//! * `make perf` (`perf_*`, `#[ignore]`, release, idle machine): the ARCHITECTURE target, paced
//!   p99 < 25 % of the 48 kHz / 64 cycle with the daemon's policy (adaptive workers, RT policy,
//!   work interval), both one cycle per period (dummy clock) and in 512-frame bursts (driver
//!   mode with a 512-frame host buffer).

use std::sync::{Arc, Mutex};

use x32_engine::graph::Port;
use x32_render::perf::{self, Input, Paced, Rig, RigConfig, SceneSpec};

/// Fixed heavy FX set (the survey's choice at the time of X060; the survey itself is timing
/// dependent): FX 1-4 send effects, FX 5-8 inserts.
const FX: [&str; 8] = ["ENH2", "ENH", "EXC", "EXC2", "ULC2", "AMP2", "AMP", "DRV"];

fn worst() -> SceneSpec {
    SceneSpec {
        name: "worst".into(),
        scene: None,
        lines: perf::worst_case_lines(&FX, false),
    }
}

#[test]
fn worst_case_scene_runs() {
    let cfg = RigConfig {
        rate: 48_000,
        block: 64,
        workers: Some(3),
        rt_workers: false,
        adaptive: true,
    };
    let mut rig = Rig::new(&worst(), cfg, Arc::new(Input::noise(48_000)), None).unwrap();
    let mut peak = 0.0f32;
    for _ in 0..200 {
        rig.cycle();
        let c = rig.console();
        let main = c.topology().main;
        for ch in 0..2 {
            for &x in c.port(Port::node(main, ch)) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    }
    assert!(peak > 1e-3, "main LR silent ({peak})");
    let active = rig.console().engine().active_workers();
    assert!(active <= 3, "{active}");
    let p = rig.profile(50);
    assert_eq!(p.levels().len(), 6, "graph levels");
    assert!(p.total_ns() > 0.0);
    // the main LR insert (FX8) and the FX 1-4 send effects are real work
    for n in ["main", "fx1", "fx8"] {
        let c = p.nodes.iter().find(|x| x.name == n).unwrap();
        assert!(c.ns > 0.0, "{n}");
    }
}

/// The perf tests run one at a time (they would compete for cores).
static SERIAL: Mutex<()> = Mutex::new(());

fn paced_p99(burst: usize) -> perf::PacedResult {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let cfg = RigConfig {
        rate: 48_000,
        block: 64,
        workers: None,
        rt_workers: true,
        adaptive: true,
    };
    let r = perf::paced(
        &worst(),
        cfg,
        Arc::new(Input::noise(48_000)),
        Paced {
            cycles: 3000,
            burst,
            ..Paced::default()
        },
    )
    .unwrap();
    eprintln!(
        "worst case, burst {burst}, {} workers, load avg {:?}: {}",
        r.active_workers,
        perf::load_avg(),
        r.cycles.row()
    );
    r
}

#[test]
#[ignore = "perf: strict timing, run with `make perf` on an idle machine"]
fn perf_worst_case_scene_48k_64_paced_p99_under_25_percent() {
    let r = paced_p99(0);
    assert!(r.cycles.pct(r.cycles.p99) < 25.0, "{}", r.cycles.row());
    assert_eq!(r.cycles.over, 0, "{}", r.cycles.row());
}

#[test]
#[ignore = "perf: strict timing, run with `make perf` on an idle machine"]
fn perf_worst_case_scene_48k_64_driver_bursts_p99_under_25_percent() {
    let r = paced_p99(512);
    assert!(r.cycles.pct(r.cycles.p99) < 25.0, "{}", r.cycles.row());
    assert!(r.bursts.pct(r.bursts.p99) < 25.0, "{}", r.bursts.row());
}
