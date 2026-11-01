//! X036 zero-allocation proof for the mix path: a console with an attached store, bursts of every
//! mix parameter the composer handles (pans, send pans / panFollow / types, bus and matrix links,
//! LCR mode, mute groups, DCA mutes and faders, `grp` bits, matrix sends, output delays), a
//! Rivers.scn recall and a reset, while the parallel console cycles. Single test per file
//! (counting global allocator).

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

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
fn zero_allocations_in_the_mix_path() {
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

    let n2 = |k: usize| format!("{k:02}");
    let mut paths: Vec<(String, i32)> = Vec::new();
    for k in 1..=32 {
        let ch = format!("/ch/{}", n2(k));
        paths.push((format!("{ch}/mix/pan"), 101));
        paths.push((format!("{ch}/mix/on"), 2));
        paths.push((format!("{ch}/mix/st"), 2));
        paths.push((format!("{ch}/mix/mono"), 2));
        paths.push((format!("{ch}/mix/mlevel"), 161));
        paths.push((format!("{ch}/grp/dca"), 256));
        paths.push((format!("{ch}/grp/mute"), 64));
        for b in (1..=16).step_by(2) {
            paths.push((format!("{ch}/mix/{}/pan", n2(b)), 101));
            paths.push((format!("{ch}/mix/{}/panFollow", n2(b)), 2));
            paths.push((format!("{ch}/mix/{}/type", n2(b)), 6));
            paths.push((format!("{ch}/mix/{}/on", n2(b)), 2));
        }
    }
    for b in 1..=16 {
        let bus = format!("/bus/{}", n2(b));
        paths.push((format!("{bus}/mix/pan"), 101));
        paths.push((format!("{bus}/mix/st"), 2));
        for m in (1..=6).step_by(2) {
            paths.push((format!("{bus}/mix/{}/pan", n2(m)), 101));
            paths.push((format!("{bus}/mix/{}/type", n2(m)), 5));
            paths.push((format!("{bus}/mix/{}/level", n2(m)), 161));
        }
    }
    for m in 1..=6 {
        paths.push((format!("/main/st/mix/{}/level", n2(m)), 161));
        paths.push((format!("/main/m/mix/{}/on", n2(m)), 2));
    }
    for k in 1..=8 {
        paths.push((format!("/config/buslink/{}-{}", 2 * k - 1, 2 * k), 2));
        paths.push((format!("/dca/{k}/on"), 2));
        paths.push((format!("/dca/{k}/fader"), 1024));
    }
    for k in 1..=3 {
        paths.push((format!("/config/mtxlink/{}-{}", 2 * k - 1, 2 * k), 2));
    }
    for k in 1..=6 {
        paths.push((format!("/config/mute/{k}"), 2));
    }
    for k in 1..=16 {
        paths.push((format!("/outputs/main/{}/delay/on", n2(k)), 2));
        paths.push((format!("/outputs/main/{}/delay/time", n2(k)), 4998));
    }
    paths.push(("/config/mono/mode".into(), 2));
    paths.push(("/config/mono/link".into(), 2));
    paths.push(("/main/st/mix/fader".into(), 1024));
    paths.push(("/config/tape/gainL".into(), 61));
    paths.push(("/config/tape/gainR".into(), 61));
    paths.push(("/main/st/mix/pan".into(), 101));
    let ranges: Vec<i32> = paths.iter().map(|p| p.1).collect();
    let pids = ids(&st, paths.into_iter().map(|p| p.0));

    let burst = |cy: usize| {
        for k in 0..96 {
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
        }
    };
    c.warm_up(100);
    session(&mut c, 300, &mut acc);

    let before = ALLOCS.load(Relaxed);
    assert!(before > 0, "counting allocator is not installed");
    session(&mut c, 3000, &mut acc);
    let after = ALLOCS.load(Relaxed);
    assert_eq!(after - before, 0, "allocations on the mix path");
    let stats = c.param_stats().snapshot();
    assert!(stats.changes > 100_000, "{stats:?}");
    assert!(acc.is_finite());
}
