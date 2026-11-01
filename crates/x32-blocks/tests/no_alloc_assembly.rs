//! X035 zero-allocation proof for the assembled console ([`x32_blocks::assembly`]): store-driven
//! cycles through every real strip block with a Rivers.scn recall, stereo-link toggles (shared
//! detection on/off), dyn / insert position flips (chain reorders with EQ-state rescale), external
//! keys re-routed, headamp changes, telemetry and meters. Only allocations *inside*
//! `Console::cycle` are counted (store sets and the link mirror run on the control side, between
//! cycles). Single test in this binary.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;

use x32_blocks::assembly::build_console;
use x32_blocks::assembly::link::LinkMirror;
use x32_engine::meters::LevelBank;
use x32_engine::{ConsoleConfig, EngineConfig};
use x32_model::ParamStore;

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

fn lines(path: &str) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .map(str::to_string)
        .collect()
}

#[test]
fn zero_allocations_in_the_assembled_console() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../");
    let rivers = lines(&format!("{root}fixtures/Rivers.scn"));
    let defaults = lines(&format!("{root}data/schema/x32-defaults.scn"));
    let mut st = ParamStore::new();
    let mirror = LinkMirror::install(&mut st);
    let st = Arc::new(st);
    mirror.attach(&st);
    for l in &defaults {
        st.apply_line(l, 0).unwrap();
    }
    let cfg = ConsoleConfig {
        engine: EngineConfig {
            workers: 3,
            spin: Duration::from_micros(30),
            rt_workers: false,
            workgroup: None,
        },
        telemetry_every: 1,
        ..ConsoleConfig::default()
    };
    let (mut c, _bank) = build_console(cfg).unwrap();
    c.attach_store(&st).unwrap();
    let meters = LevelBank::shared();
    c.set_meters(meters.clone());
    let mut telem = c.telemetry_rx().unwrap();
    // every channel's gate and dynamics on, so the whole chain runs
    for ch in 1..=32 {
        st.apply_line(
            &format!("/ch/{ch:02}/gate ON EXP3 -40.0 30.0 1 10 100 0"),
            0,
        )
        .unwrap();
        st.apply_line(
            &format!("/ch/{ch:02}/dyn ON COMP RMS LOG -30.0 4.0 1 3.00 10 10 100 POST 0 100 OFF"),
            0,
        )
        .unwrap();
        st.apply_line(&format!("/ch/{ch:02}/eq ON"), 0).unwrap();
    }
    c.warm_up(200);
    std::thread::sleep(Duration::from_millis(5));
    while telem.pop().is_some() {}

    let mut allocs = 0u64;
    let mut acc = 0.0f32;
    for cy in 0..2000usize {
        // control side, between cycles
        match cy {
            100 => {
                for l in &rivers {
                    st.apply_line(l, 1).unwrap();
                }
            }
            c2 if c2 % 97 == 0 => {
                let on = if c2 % 2 == 0 { "ON" } else { "OFF" };
                st.apply_line(&format!("/config/chlink {on} {on} OFF {on}"), 1)
                    .unwrap();
                st.apply_line(&format!("/config/linkcfg/dyn {on}"), 1)
                    .unwrap();
            }
            c2 if c2 % 61 == 0 => {
                let pos = if c2 % 2 == 0 { "PRE" } else { "POST" };
                for ch in [1, 4, 9, 17] {
                    st.apply_line(&format!("/ch/{ch:02}/dyn/pos {pos}"), 1)
                        .unwrap();
                    st.apply_line(&format!("/ch/{ch:02}/insert ON {pos} FX1L"), 1)
                        .unwrap();
                }
                st.apply_line(&format!("/bus/03/dyn/pos {pos}"), 1).unwrap();
            }
            c2 if c2 % 43 == 0 => {
                let k = c2 / 43 % 65;
                st.apply_line(&format!("/ch/05/dyn/keysrc {k}"), 1).unwrap();
                st.apply_line(&format!("/ch/06/gate/keysrc {k}"), 1)
                    .unwrap();
                st.apply_line(&format!("/bus/02/dyn/keysrc {k}"), 1)
                    .unwrap();
                st.apply_line(&format!("/headamp/{:03} +{}.0 OFF", k, k % 40), 1)
                    .unwrap();
            }
            _ => {}
        }
        let before = ALLOCS.load(Relaxed);
        c.cycle(
            |ch, b| {
                for (j, x) in b.iter_mut().enumerate() {
                    *x = ((cy * 64 + j) as f32 * 0.03 * (1.0 + ch as f32 * 0.1)).sin()
                        * if cy % 30 < 15 { 0.4 } else { 0.002 };
                }
            },
            |_, b| acc += b[0],
        );
        allocs += ALLOCS.load(Relaxed) - before;
        while telem.pop().is_some() {}
    }
    assert_eq!(allocs, 0, "allocations inside Console::cycle");
    assert!(acc.is_finite());
}
