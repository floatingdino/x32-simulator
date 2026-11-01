//! Zero RT allocation with the daemon's X025 wiring: a store-attached console (Rivers at
//! power-on) whose routing is refreshed off-RT with virtual soundcheck toggling and
//! `/config/routing` switching, while parameter changes flow through the pipeline. Only the
//! `Console::cycle` windows are counted. A counting global allocator sees every allocation; this
//! file holds a single test.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use x32_engine::routing::RoutingControl;
use x32_engine::{Console, ConsoleConfig, EngineConfig};

struct Counting;

static ALLOCS: AtomicU64 = AtomicU64::new(0);
static FREES: AtomicU64 = AtomicU64::new(0);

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
        FREES.fetch_add(1, Relaxed);
        System.dealloc(p, l)
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

#[test]
fn zero_allocations_with_store_routing_and_soundcheck() {
    let cfg = ConsoleConfig {
        engine: EngineConfig {
            workers: 4,
            spin: Duration::from_micros(30),
            rt_workers: false,
            workgroup: None,
        },
        ..ConsoleConfig::default()
    };
    let mut c = Console::placeholder(cfg).unwrap();
    let st = x32_model::power_on();
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/Rivers.scn"
    ))
    .unwrap();
    x32_model::load_scene(&st, &text, &x32_model::RecallScope::full(), 1).unwrap();
    c.attach_store(&st).unwrap();
    let mut rc = RoutingControl::new(c.topology().clone(), c.take_routing().unwrap());
    rc.set_soundcheck(true);
    rc.refresh(&st);
    c.warm_up(200);
    std::thread::sleep(Duration::from_millis(5));

    let (mut allocs, mut frees, mut swaps) = (0, 0, 0);
    let mut acc = 0.0f32;
    let lines = [
        "/config/routing PLAY",
        "/ch/01/mix/fader 0.5",
        "/config/routing REC",
        "/ch/24/config/source 1",
        "/ch/01/mix/fader 0.75",
        "/ch/24/config/source 28",
    ];
    for cy in 0..3000usize {
        if cy % 3 == 0 {
            // control thread work (allocates): store change, soundcheck toggle, resolve, publish
            st.apply_line(lines[(cy / 3) % lines.len()], 1).unwrap();
            if cy % 9 == 0 {
                rc.set_soundcheck(!rc.soundcheck());
            }
            if rc.refresh(&st) {
                swaps += 1;
            }
        }
        if cy % 500 == 0 {
            std::thread::sleep(Duration::from_micros(400)); // workers park
        }
        let (a0, f0) = (ALLOCS.load(Relaxed), FREES.load(Relaxed));
        c.cycle(
            |ch, b| b.fill(((cy + ch) % 7) as f32 * 0.1),
            |_, b| acc += b[0],
        );
        allocs += ALLOCS.load(Relaxed) - a0;
        frees += FREES.load(Relaxed) - f0;
    }
    assert!(
        ALLOCS.load(Relaxed) > 0,
        "counting allocator is not installed"
    );
    assert!(swaps > 300, "tables published: {swaps}");
    assert!(rc.sender().settled(), "routers adopted the last table");
    assert_eq!(allocs, 0, "allocations in the cycle path");
    assert_eq!(frees, 0, "frees in the cycle path");
    assert!(acc.is_finite());
}
