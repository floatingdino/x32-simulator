//! Zero RT allocation on routing table swaps (X023): the routers adopt freshly published
//! tables inside `Console::cycle` (driver and workers) without allocating or freeing. Tables are
//! resolved and published between cycles on this thread; only the cycle windows are counted.
//! A counting global allocator sees every allocation; this file holds a single test.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use x32_engine::routing::RoutingControl;
use x32_engine::{Console, ConsoleConfig, EngineConfig};
use x32_model::ParamStore;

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
fn zero_allocations_on_routing_table_swap() {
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
    let st = ParamStore::new();
    for l in [
        "/config/routing/PLAY CARD1-8 CARD9-16 CARD17-24 CARD25-32 AUX1-4",
        "/config/routing/CARD OUT1-8 OUT9-16 UIN1-8 UIN9-16",
        "/config/userrout/in 129 130 131 132 133 134 135 136",
        "/ch/01/mix ON",
    ] {
        st.apply_line(l, 1).unwrap();
    }
    for k in 1..=32 {
        st.apply_line(&format!("/ch/{k:02}/config \"\" 1 RD {k}"), 1)
            .unwrap();
    }
    let mut rc = RoutingControl::new(c.topology().clone(), c.take_routing().unwrap());
    rc.refresh(&st);
    c.warm_up(200);
    std::thread::sleep(Duration::from_millis(5));

    let (mut allocs, mut frees, mut swaps) = (0, 0, 0);
    let mut acc = 0.0f32;
    let lines = [
        "/config/routing PLAY",
        "/outputs/main/01 26 PRE+M OFF",
        "/ch/01/mix OFF",
        "/config/routing REC",
        "/outputs/main/01 27 POST ON",
        "/ch/01/mix ON",
    ];
    for cy in 0..3000usize {
        if cy % 3 == 0 {
            // control thread work (allocates): change the routing, resolve, publish
            st.apply_line(lines[(cy / 3) % lines.len()], 1).unwrap();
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
    assert!(swaps > 500, "tables published: {swaps}");
    assert!(rc.sender().settled(), "routers adopted the last table");
    assert_eq!(allocs, 0, "allocations in the cycle path");
    assert_eq!(frees, 0, "frees in the cycle path");
    assert!(acc.is_finite());
}
