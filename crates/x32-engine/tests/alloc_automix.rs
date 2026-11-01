//! X03B zero-allocation proof for the automixer: a console with an attached store and meters,
//! bursts over every automix parameter (`/ch/01..08/automix` group / weight,
//! `/config/amixenable`), channel mutes, and audio on channels 1-8, while the parallel console
//! cycles with telemetry every cycle. Single test per file (counting global allocator).

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use x32_engine::meters::LevelBank;
use x32_engine::{Console, ConsoleConfig, EngineConfig};
use x32_model::ParamId;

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

#[test]
fn zero_allocations_in_the_automixer() {
    let st = x32_model::power_on();
    let cfg = ConsoleConfig {
        engine: EngineConfig {
            workers: 3,
            spin: Duration::from_micros(30),
            rt_workers: true,
            workgroup: None,
        },
        telemetry_every: 1,
        ..ConsoleConfig::default()
    };
    let mut c = Console::placeholder(cfg).unwrap();
    c.set_meters(LevelBank::shared());
    c.attach_store(&st).unwrap();
    let rx = c.telemetry_rx();

    let mut paths: Vec<(String, i32)> = Vec::new();
    for k in 1..=8 {
        paths.push((format!("/ch/{k:02}/automix/group"), 3));
        paths.push((format!("/ch/{k:02}/automix/weight"), 49));
        paths.push((format!("/ch/{k:02}/mix/on"), 2));
    }
    paths.push(("/config/amixenable/X".into(), 2));
    paths.push(("/config/amixenable/Y".into(), 2));
    let pids: Vec<ParamId> = paths
        .iter()
        .map(|(p, _)| st.schema().lookup_param(p).unwrap_or_else(|| panic!("{p}")))
        .collect();
    let ranges: Vec<i32> = paths.iter().map(|p| p.1).collect();
    // everyone in a group, groups on, channels on
    for k in 0..8 {
        st.set_raw(pids[3 * k], 1 + (k % 2) as i32, 1).unwrap();
        st.set_raw(pids[3 * k + 2], 1, 1).unwrap();
    }

    let mut acc = 0.0f32;
    let session = |c: &mut Console, cycles: usize, acc: &mut f32| {
        for cy in 0..cycles {
            if cy % 5 == 0 {
                for k in 0..4 {
                    let i = (cy * 7 + k * 5) % pids.len();
                    let _ = st.set_raw(pids[i], ((cy + k) as i32) % ranges[i], 1);
                }
            }
            c.cycle(
                |ch, b| {
                    for (i, x) in b.iter_mut().enumerate() {
                        *x = ((i + cy * 3 + ch * 11) % 17) as f32 * 0.01 * (ch % 3) as f32;
                    }
                },
                |_, b| *acc += b[0],
            );
        }
    };
    c.warm_up(100);
    session(&mut c, 300, &mut acc);

    let before = ALLOCS.load(Relaxed);
    assert!(before > 0, "counting allocator is not installed");
    session(&mut c, 3000, &mut acc);
    let after = ALLOCS.load(Relaxed);
    assert_eq!(after - before, 0, "allocations in the automixer");
    assert!(acc.is_finite());
    drop(rx);
}
