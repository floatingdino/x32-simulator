//! X038 zero-allocation proof for the solo / monitor / talkback / oscillator path: a console with
//! an attached store and meters, bursts of every monitor parameter (80 solo switches, key solo,
//! every `/config/solo` field, talkback config + buttons, oscillator config + on, DCA
//! membership), a Rivers.scn recall and a reset, while the parallel console cycles with signal
//! on the talkback and aux inputs. Single test per file (counting global allocator).

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use x32_engine::graph::Port;
use x32_engine::meters::LevelBank;
use x32_engine::routing::addr::Phys;
use x32_engine::{Console, ConsoleConfig, EngineConfig};
use x32_model::{ParamId, ParamStore};

struct Counting;

static ALLOCS: AtomicU64 = AtomicU64::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        System.alloc(l)
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        System.alloc_zeroed(l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        System.realloc(p, l, n)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn ids(st: &ParamStore, paths: impl IntoIterator<Item = String>) -> Vec<ParamId> {
    paths
        .into_iter()
        .map(|p| {
            st.schema()
                .lookup_param(&p)
                .unwrap_or_else(|| panic!("{p}"))
        })
        .collect()
}

#[test]
fn zero_allocations_in_the_monitor_path() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/Rivers.scn"
    ))
    .unwrap();
    let lines: Vec<&str> = text.lines().skip(1).filter(|l| !l.is_empty()).collect();
    let st = x32_model::power_on();
    let cfg = ConsoleConfig {
        engine: EngineConfig {
            workers: 3,
            spin: Duration::from_micros(30),
            rt_workers: true,
            workgroup: None,
        },
        ..ConsoleConfig::default()
    };
    let mut c = Console::placeholder(cfg).unwrap();
    c.attach_store(&st).unwrap();
    c.set_meters(LevelBank::shared());
    c.input_mut(Phys::Talkback(0)).fill(0.1);
    c.input_mut(Phys::Talkback(1)).fill(-0.2);
    for k in 4..8 {
        c.aux_in_mut(k).fill(0.05 * k as f32);
    }

    let mut paths: Vec<(String, i32)> = Vec::new();
    for k in 1..=80 {
        paths.push((format!("/-stat/solosw/{k:02}"), 2));
    }
    paths.push(("/-stat/keysolo".into(), 2));
    for (f, n) in [
        ("level", 161),
        ("source", 7),
        ("sourcetrim", 73),
        ("chmode", 2),
        ("busmode", 2),
        ("dcamode", 2),
        ("dimatt", 41),
        ("dim", 2),
        ("mono", 2),
        ("delay", 2),
        ("delaytime", 4998),
        ("dimpfl", 2),
        ("masterctrl", 2),
        ("mute", 2),
    ] {
        paths.push((format!("/config/solo/{f}"), n));
    }
    // X065: main LR fader / mute drive the monitor under "Use Master Fader"
    paths.push(("/main/st/mix/fader".into(), 1024));
    paths.push(("/main/st/mix/on".into(), 2));
    paths.push(("/config/talk/enable".into(), 2));
    paths.push(("/config/talk/source".into(), 2));
    for ab in ["A", "B"] {
        paths.push((format!("/config/talk/{ab}/level"), 161));
        paths.push((format!("/config/talk/{ab}/dim"), 2));
        paths.push((format!("/config/talk/{ab}/destmap"), 1 << 18));
        paths.push((format!("/-stat/talk/{ab}"), 2));
    }
    for (f, n) in [
        ("level", 161),
        ("f1", 121),
        ("f2", 121),
        ("fsel", 2),
        ("type", 3),
        ("dest", 26),
    ] {
        paths.push((format!("/config/osc/{f}"), n));
    }
    paths.push(("/-stat/osc/on".into(), 2));
    for k in 1..=32 {
        paths.push((format!("/ch/{k:02}/grp/dca"), 256));
    }
    let ranges: Vec<i32> = paths.iter().map(|p| p.1).collect();
    let pids = ids(&st, paths.into_iter().map(|p| p.0));

    let burst = |cy: usize| {
        for k in 0..24 {
            let i = (cy * 97 + k * 31) % pids.len();
            let _ = st.set_raw(pids[i], ((cy * 7 + k) as i32) % ranges[i], 1);
        }
    };
    let mut acc = 0.0f32;
    let session = |c: &mut Console, cycles: usize, acc: &mut f32| {
        for cy in 0..cycles {
            burst(cy);
            if cy == cycles / 3 {
                for l in &lines {
                    st.apply_line(l, 1).unwrap();
                }
            }
            if cy == 2 * cycles / 3 {
                st.reset_to_defaults();
            }
            c.cycle(
                |ch, b| b.fill(((cy + ch) % 7) as f32 * 0.1),
                |_, b| *acc += b[0],
            );
            *acc += c.port(Port::node(c.topology().monitor, 0))[0];
        }
    };
    c.warm_up(100);
    session(&mut c, 300, &mut acc);

    let before = ALLOCS.load(Relaxed);
    assert!(before > 0, "counting allocator is not installed");
    session(&mut c, 3000, &mut acc);
    let after = ALLOCS.load(Relaxed);
    assert_eq!(after - before, 0, "allocations on the monitor path");
    let stats = c.param_stats().snapshot();
    assert!(stats.changes > 50_000, "{stats:?}");
    assert!(acc.is_finite());
}
