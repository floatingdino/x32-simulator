//! X037 zero-allocation proof for the bus / main LR / M/C / matrix strips of the assembled console:
//! every output strip's dynamics and 6-band EQ on (crossover types on main / matrices), bus /
//! matrix link toggles (partner send sums and shared detection on/off, mirrored send gains), dyn
//! and insert position flips, bus keys re-routed (incl. bus -> bus), a Rivers.scn recall,
//! telemetry and meters. Only allocations *inside* `Console::cycle` are counted (store sets and
//! the link mirror run on the control side, between cycles). Single test in this binary.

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
fn zero_allocations_in_the_output_strips() {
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
    let outs: Vec<String> = (1..=16)
        .map(|b| format!("/bus/{b:02}"))
        .chain((1..=6).map(|m| format!("/mtx/{m:02}")))
        .chain(["/main/st".to_string(), "/main/m".to_string()])
        .collect();
    let set = |l: &str| {
        st.apply_line(l, 1).unwrap_or_else(|e| panic!("{l}: {e}"));
    };
    let setup = |set: &dyn Fn(&str)| {
        // every input channel into every bus pair and LR; every bus into every matrix
        for ch in 1..=32 {
            set(&format!("/ch/{ch:02}/mix ON 0.0 ON +0 ON 0.0"));
            for b in (1..=16).step_by(2) {
                set(&format!("/ch/{ch:02}/mix/{b:02} ON -10.0 +0 POST 0"));
            }
        }
        for p in &outs {
            set(&format!("{p}/mix/on ON"));
            set(&format!("{p}/mix/fader 0.0"));
            for k in ["on ON", "thr -30.0", "ratio 4.0", "det RMS", "pos POST"] {
                set(&format!("{p}/dyn/{k}"));
            }
            set(&format!("{p}/eq ON"));
            set(&format!("{p}/eq/3 PEQ 1k00 +3.00 2.0"));
        }
        for b in 1..=16 {
            for m in (1..=6).step_by(2) {
                set(&format!("/bus/{b:02}/mix/{m:02} ON -10.0 +0 POST 0"));
            }
        }
        for p in ["/main/st", "/main/m", "/mtx/01", "/mtx/04"] {
            set(&format!("{p}/eq/1 BU24 120.5 +0.00 2.0"));
            set(&format!("{p}/eq/6 LR12 8k00 +0.00 2.0"));
        }
    };
    setup(&set);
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
                    set(l);
                }
            }
            200 => setup(&set),
            c2 if c2 % 97 == 0 => {
                let on = |k: usize| {
                    if (c2 / 97 + k).is_multiple_of(2) {
                        "ON"
                    } else {
                        "OFF"
                    }
                };
                set(&format!(
                    "/config/buslink {} {} {} {} {} {} {} {}",
                    on(0),
                    on(1),
                    on(0),
                    on(1),
                    on(0),
                    on(1),
                    on(0),
                    on(1)
                ));
                set(&format!("/config/mtxlink {} {} {}", on(1), on(0), on(1)));
            }
            c2 if c2 % 61 == 0 => {
                let pos = if c2 % 2 == 0 { "PRE" } else { "POST" };
                for p in &outs[..4] {
                    set(&format!("{p}/dyn/pos {pos}"));
                    set(&format!("{p}/insert ON {pos} FX5L"));
                }
                set(&format!("/main/st/dyn/pos {pos}"));
                set(&format!("/mtx/02/dyn/pos {pos}"));
            }
            c2 if c2 % 43 == 0 => {
                let k = c2 / 43 % 65;
                set(&format!("/bus/{:02}/dyn/keysrc {k}", 1 + k % 16));
                set(&format!("/bus/03/mix/01/level -{}.0", k % 30));
                set(&format!("/ch/05/mix/03/level -{}.0", k % 30));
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
