//! Hot reconfiguration never allocates or frees on the RT thread (X022): while an "engine"
//! thread polls the router and pushes blocks into every bridge, the control thread publishes 200
//! new routing sets (1-3 devices, up to 32 channels each, some lanes silent) and collects the
//! retired ones. A counting global allocator counts allocations and frees made by the RT thread
//! only (thread-local flag). Single test in this binary.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::Arc;
use std::time::Duration;

use x32_engine::graph::NodeId;
use x32_engine::Port;
use x32_hostio::{bridge, host_time_ns, router, BridgeConfig, BridgeConsumer, Feed, FeedSet};

struct Counting;

static RT_ALLOCS: AtomicU64 = AtomicU64::new(0);
static RT_FREES: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static ON_RT: Cell<bool> = const { Cell::new(false) };
}

fn on_rt() -> bool {
    ON_RT.try_with(|c| c.get()).unwrap_or(false)
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if on_rt() {
            RT_ALLOCS.fetch_add(1, Relaxed);
        }
        System.alloc(l)
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        if on_rt() {
            RT_ALLOCS.fetch_add(1, Relaxed);
        }
        System.alloc_zeroed(l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        if on_rt() {
            RT_ALLOCS.fetch_add(1, Relaxed);
        }
        System.realloc(p, l, n)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if on_rt() {
            RT_FREES.fetch_add(1, Relaxed);
        }
        System.dealloc(p, l)
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

const BLOCK: usize = 64;

fn feed_set(k: usize, consumers: &mut Vec<BridgeConsumer>) -> FeedSet {
    let devices = 1 + k % 3;
    let feeds = (0..devices)
        .map(|d| {
            let channels = 1 + (k * 7 + d * 5) % 32;
            if d == 0 && k > 0 {
                // X066: one device unchanged across every reconfiguration (id 1, 2 channels):
                // its producer moves set to set on the RT thread.
                return Feed::inherit(1, vec![Some(Port::node(NodeId(0), 0)), None]);
            }
            let channels = if d == 0 { 2 } else { channels };
            let (p, mut c) = bridge(BridgeConfig {
                channels,
                ..BridgeConfig::default()
            });
            c.configure(48_000.0, 128);
            c.start(); // producer pushes are only kept while a device consumes
            consumers.push(c);
            let ports = (0..channels)
                .map(|i| (i % 4 != 3).then(|| Port::node(NodeId(0), (i % 2) as u32)))
                .collect();
            Feed::new(p, ports).with_id(if d == 0 { 1 } else { 0 })
        })
        .collect();
    FeedSet::new(feeds)
}

#[test]
fn hot_reconfig_is_allocation_free_on_rt_thread() {
    let _ = host_time_ns(); // initialise the clock off the RT thread
    let mut consumers = Vec::new();
    let (mut ctl, mut rt) = router(feed_set(0, &mut consumers), BLOCK);
    let stop = Arc::new(AtomicBool::new(false));
    let blocks = Arc::new(AtomicU64::new(0));
    let switches = Arc::new(AtomicU64::new(0));
    let (st, bl, sw) = (stop.clone(), blocks.clone(), switches.clone());
    let engine = std::thread::spawn(move || {
        let a = vec![0.25f32; BLOCK];
        let b = vec![-0.25f32; BLOCK];
        ON_RT.with(|c| c.set(true));
        while !st.load(Relaxed) {
            if rt.poll() {
                sw.fetch_add(1, Relaxed);
            }
            for _ in 0..4 {
                rt.push_block(BLOCK, |p| match p {
                    Port::Node { ch: 0, .. } => &a,
                    _ => &b,
                });
                bl.fetch_add(1, Relaxed);
            }
            rt.end_burst(host_time_ns(), 4 * BLOCK);
            std::hint::spin_loop();
        }
        ON_RT.with(|c| c.set(false));
        rt
    });
    let mut last = 0;
    for k in 1..=200 {
        let g = ctl.publish(feed_set(k, &mut consumers));
        // wait until adopted (or give up after a while: the count below catches misses)
        for _ in 0..2000 {
            if ctl.is_applied(g) {
                break;
            }
            std::thread::sleep(Duration::from_micros(50));
        }
        ctl.collect();
        last = g;
        if consumers.len() > 64 {
            consumers.drain(..32);
        }
    }
    stop.store(true, Relaxed);
    let rt = engine.join().unwrap();
    ctl.collect();
    assert!(ctl.is_applied(last));
    assert_eq!(rt.current().generation(), last);
    let kept = rt.current().feeds()[0]
        .producer()
        .expect("inherited bridge kept");
    assert_eq!(kept.channels(), 2);
    assert!(kept.stats().is_active());
    assert!(blocks.load(Relaxed) > 800, "{}", blocks.load(Relaxed));
    assert!(switches.load(Relaxed) >= 100, "{}", switches.load(Relaxed));
    assert_eq!(RT_ALLOCS.load(Relaxed), 0, "allocations on the RT thread");
    assert_eq!(RT_FREES.load(Relaxed), 0, "frees on the RT thread");
    drop(rt);
}
