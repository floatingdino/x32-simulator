//! Reference A/B (X056) through the real router: the reference replaces the monitor on the
//! `cr` / `phones` lanes only (card outs and every other lane keep the mix), and the RT side
//! never allocates or frees while the control thread loads, swaps and unloads clips, toggles the
//! reference and changes its gain (counting allocator on the RT thread only; one binary).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::Arc;
use std::time::Duration;

use x32_engine::mix::monitor::{input, param};
use x32_engine::strip::{block, param::SEND};
use x32_engine::{Console, ConsoleConfig, EngineConfig};
use x32_hostio::config::parse_tap;
use x32_hostio::{bridge, router, BridgeConfig, Clip, Feed, FeedSet, ReferenceControl};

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

fn console() -> Console {
    Console::placeholder(ConsoleConfig {
        engine: EngineConfig {
            workers: 0,
            rt_workers: false,
            ..EngineConfig::default()
        },
        ..ConsoleConfig::default()
    })
    .unwrap()
}

/// Card in 31/32 -> card out 31/32 and (ch 31 PFL) the monitor; bridge lanes `card/31-32`,
/// `cr`, `phones.R`. With the reference on, `cr` and `phones.R` carry the reference (constant
/// 0.125 / -0.0625 x gain 0.5) while card out 31/32 still carry the mix; off again, cr carries
/// the monitor.
#[test]
fn reference_replaces_only_cr_and_phones() {
    let mut c = console();
    let taps = parse_tap("card/31-32+cr+phones.R").unwrap();
    let (producer, mut consumer) = bridge(BridgeConfig {
        channels: taps.len(),
        ..BridgeConfig::default()
    });
    let feed = Feed::for_taps(producer, c.topology(), &taps);
    assert_eq!(feed.monitor_lanes(), &[0, 0, 1, 2, 2]);
    let mon = c.topology().monitor;
    let tx = c.param_sender();
    for k in [input::PFL_L, input::PFL_R] {
        tx.set(mon, block::MIX, SEND + input::strip(30, k) as u16, 1.0)
            .unwrap();
    }
    tx.set(mon, block::MIX, param::LEVEL, 1.0).unwrap();
    let mut ctl = ReferenceControl::new();
    ctl.load(Clip::new(vec![0.25; 4800], vec![-0.125; 4800], 48_000));
    ctl.set_gain(0.5);
    let (_rc, mut rt) = router(FeedSet::new(vec![feed]), 64);
    rt.set_reference(Some(ctl.deck().player(c.topology(), 48_000, 1024)));
    consumer.configure(48_000.0, 64);
    consumer.start();
    let mut t = 1_000_000u64;
    let mut run = |rt: &mut x32_hostio::HostRouter, cycles: u64| {
        let mut got = vec![Vec::new(); 5];
        for k in 0..cycles {
            rt.poll();
            c.cycle(
                |ch, b| {
                    b.fill(match ch {
                        30 => 0.25,
                        31 => -0.5,
                        _ => 0.0,
                    })
                },
                |_, _| {},
            );
            rt.push_block(c.block(), |p| c.port(p));
            rt.end_burst(t, 64);
            consumer.render(64, t, |_, s| {
                if k > cycles - 40 {
                    for (ch, &x) in s.iter().enumerate() {
                        got[ch].push(x);
                    }
                }
            });
            t += 1_333_333;
        }
        got
    };
    let all = |v: &[f32], want: f32| v.iter().all(|&x| (x - want).abs() < 1e-3);
    // off: cr carries the monitor (ch 31 PFL on both sides)
    let got = run(&mut rt, 200);
    assert!(all(&got[0], 0.25) && all(&got[1], -0.5));
    assert!(all(&got[2], 0.25) && all(&got[3], 0.25) && all(&got[4], 0.25));
    // on: cr / phones.R carry the reference, card outs the mix
    ctl.set_on(true);
    let got = run(&mut rt, 200);
    assert!(
        all(&got[0], 0.25) && all(&got[1], -0.5),
        "{:?}",
        &got[0][..4]
    );
    assert!(all(&got[2], 0.125), "{:?}", &got[2][..4]);
    assert!(all(&got[3], -0.0625) && all(&got[4], -0.0625));
    assert!(ctl.deck().is_engaged());
    // off again
    ctl.set_on(false);
    let got = run(&mut rt, 200);
    assert!(all(&got[2], 0.25) && all(&got[4], 0.25));
    assert!(!ctl.deck().is_engaged());
}

#[test]
fn rt_side_never_allocates() {
    let c = console();
    let topo = c.topology().clone();
    drop(c);
    let mut ctl = ReferenceControl::new();
    ctl.load(Clip::new(vec![0.1; 1000], Vec::new(), 44_100));
    let (p, mut consumer) = bridge(BridgeConfig {
        channels: 2,
        ..BridgeConfig::default()
    });
    consumer.configure(48_000.0, 128);
    consumer.start();
    let taps = parse_tap("cr").unwrap();
    let feed = Feed::for_taps(p, &topo, &taps);
    let (_rc, mut rt) = router(FeedSet::new(vec![feed]), 64);
    rt.set_reference(Some(ctl.deck().player(&topo, 48_000, 64)));
    let stop = Arc::new(AtomicBool::new(false));
    let st = stop.clone();
    let mon = vec![0.2f32; 64];
    let engine = std::thread::spawn(move || {
        ON_RT.with(|c| c.set(true));
        let mut blocks = 0u64;
        while !st.load(Relaxed) {
            rt.poll();
            rt.push_block(64, |_| &mon[..]);
            rt.end_burst(x32_hostio::host_time_ns(), 64);
            blocks += 1;
            if blocks.is_multiple_of(64) {
                std::thread::yield_now();
            }
        }
        ON_RT.with(|c| c.set(false));
        (rt, consumer, blocks)
    });
    for k in 0..300usize {
        match k % 5 {
            0 => ctl.load(Clip::new(
                vec![0.01 * k as f32; 500 + k],
                Vec::new(),
                48_000,
            )),
            1 => ctl.set_on(k % 2 == 1),
            2 => ctl.set_gain(0.1 * (k % 7) as f32),
            3 => ctl.seek(k as u64),
            _ if k % 15 == 4 => ctl.unload(),
            _ => {}
        }
        ctl.collect();
        std::thread::sleep(Duration::from_micros(200));
    }
    stop.store(true, Relaxed);
    let (rt, consumer, blocks) = engine.join().unwrap();
    assert!(blocks > 1000, "{blocks}");
    assert_eq!(RT_ALLOCS.load(Relaxed), 0, "allocations on the RT thread");
    assert_eq!(RT_FREES.load(Relaxed), 0, "frees on the RT thread");
    drop(rt);
    drop(consumer);
    assert_eq!(ctl.collect(), 0);
}
