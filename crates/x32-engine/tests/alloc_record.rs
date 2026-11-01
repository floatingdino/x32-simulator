//! X051 zero-allocation proof for the record capture: a console with meters attached cycles
//! with two recordings installed (one of them paused half the time, one with a ring that
//! overflows), drained with preallocated buffers. Single test per file (counting global
//! allocator).

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use x32_engine::record::RecordTap;
use x32_engine::strip::tap;
use x32_engine::{Console, ConsoleConfig, EngineConfig, Port};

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
fn zero_allocations_while_recording() {
    let cfg = ConsoleConfig {
        engine: EngineConfig {
            workers: 2,
            spin: Duration::from_micros(30),
            rt_workers: false,
            workgroup: None,
        },
        ..ConsoleConfig::default()
    };
    let mut c = Console::placeholder(cfg).unwrap();
    let bank = x32_engine::meters::LevelBank::shared();
    c.set_meters(bank.clone());
    let feed = bank.record();
    assert_eq!((feed.sample_rate(), feed.block()), (48_000, 64));
    let t = feed.topology().unwrap();
    let mut ports: Vec<Option<Port>> = (0..32)
        .map(|k| Some(Port::node(t.inputs[k], tap::IN)))
        .collect();
    ports.push(Some(Port::node(t.main, tap::stereo(tap::POST, 0))));
    ports.push(None);
    let big = RecordTap::new(ports, 48_000);
    let small = RecordTap::new(vec![Some(Port::node(t.output, 0))], 256);
    feed.install(0, big.clone()).unwrap();
    c.warm_up(50);
    feed.install(1, small.clone()).unwrap();
    let mut out = Vec::with_capacity(48_000 * 34);
    big.drain(&mut out, usize::MAX);

    let before = ALLOCS.load(Relaxed);
    assert!(before > 0, "counting allocator is not installed");
    for cy in 0..3000usize {
        small.set_paused(cy % 200 < 100);
        c.cycle(|ch, b| b.fill(((cy + ch) % 7) as f32 * 0.1), |_, _| {});
        if cy % 100 == 0 {
            out.clear();
            big.drain(&mut out, 48_000);
        }
    }
    let during = ALLOCS.load(Relaxed) - before;
    assert_eq!(during, 0, "allocations while recording");
    assert_eq!(big.dropped_frames(), 0);
    assert!(small.overruns() > 0, "the small ring overflowed");
    assert_eq!(
        small.pushed_frames() + small.dropped_frames(),
        1500 * 64,
        "paused cycles are skipped, the rest pushed or dropped"
    );
    assert!(feed.remove(0).is_some() && feed.remove(1).is_some());
}
