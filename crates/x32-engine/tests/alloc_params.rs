//! X03A zero-allocation proof for the store-driven parameter path: a console with an attached
//! x32-model store, parameter bursts from the control side every cycle (faders, sends with tap
//! changes, EQ/dyn values, FX type switches with their 64-parameter reloads), a full Rivers.scn
//! recall and a reset to defaults, while the parallel console cycles. A counting global allocator
//! sees every allocation in the process; this file holds a single test.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use x32_engine::params::TelemetryWriter;
use x32_engine::strip::{Bypass, Slot, StripAudio, StripBlock};
use x32_engine::topology::StripRef;
use x32_engine::{Console, ConsoleConfig, EngineConfig, ProcessCtx};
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

/// A dynamics-like block: accumulates parameters, applies on commit, publishes GR + gate state.
#[derive(Default)]
struct Dyn {
    thr: f32,
    pending: f32,
}
impl StripBlock for Dyn {
    fn process(&mut self, _: &ProcessCtx, a: &mut StripAudio<'_>) {
        let g = 1.0 / (1.0 + self.thr.abs() * 1e-3);
        for c in 0..a.channels() {
            a.channel(c).iter_mut().for_each(|x| *x *= g);
        }
    }
    fn set_param(&mut self, _p: u16, v: f32) {
        self.pending = v;
    }
    fn commit(&mut self) {
        self.thr = self.pending;
    }
    fn telemetry(&mut self, b: u8, out: &mut TelemetryWriter<'_>) {
        out.push(
            b,
            x32_engine::params::telemetry_kind::GAIN_REDUCTION_DB,
            self.thr,
        );
        out.push(b, x32_engine::params::telemetry_kind::GATE_STATE, 1.0);
    }
}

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
fn zero_allocations_with_store_bursts_and_recall() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/Rivers.scn"
    ))
    .unwrap();
    let lines: Vec<&str> = text.lines().skip(1).filter(|l| !l.is_empty()).collect();
    let st = ParamStore::new();
    let cfg = ConsoleConfig {
        engine: EngineConfig {
            workers: 4,
            spin: Duration::from_micros(30),
            rt_workers: true,
            workgroup: None,
        },
        telemetry_every: 1,
        ..ConsoleConfig::default()
    };
    let mut f = |_s: StripRef, slot: Slot| -> Box<dyn StripBlock> {
        match slot {
            Slot::Dyn | Slot::Gate => Box::new(Dyn::default()),
            _ => Box::new(Bypass),
        }
    };
    let mut c = Console::build(cfg, &mut f).unwrap();
    c.attach_store(&st).unwrap();
    let mut telem = c.telemetry_rx().unwrap();

    // control-side parameter sets prepared off the measured path
    let faders = ids(&st, (1..=32).map(|k| format!("/ch/{k:02}/mix/fader")));
    let levels = ids(
        &st,
        (1..=32).flat_map(|k| (1..=16).map(move |b| format!("/ch/{k:02}/mix/{b:02}/level"))),
    );
    let types = ids(
        &st,
        (1..=32).flat_map(|k| {
            (1..=16)
                .step_by(2)
                .map(move |b| format!("/ch/{k:02}/mix/{b:02}/type"))
        }),
    );
    let blocks = ids(
        &st,
        (1..=32).flat_map(|k| {
            [
                format!("/ch/{k:02}/dyn/thr"),
                format!("/ch/{k:02}/gate/thr"),
                format!("/ch/{k:02}/eq/2/g"),
                format!("/ch/{k:02}/mix/st"),
            ]
        }),
    );
    let fx_types = ids(&st, (1..=8).map(|k| format!("/fx/{k}/type")));
    let fx_pars = ids(&st, (1..=4).map(|k| format!("/fx/{k}/par/01")));

    let burst = |cy: usize| {
        for (k, &id) in faders.iter().enumerate() {
            let _ = st.set_raw(id, ((cy * 13 + k * 7) % 1024) as i32, 1);
        }
        for k in 0..64 {
            let i = (cy * 64 + k) % levels.len();
            let _ = st.set_raw(levels[i], ((cy + k) % 161) as i32, 1);
        }
        for k in 0..8 {
            let i = (cy * 8 + k) % types.len();
            let _ = st.set_raw(types[i], ((cy + k) % 6) as i32, 1);
        }
        for k in 0..32 {
            let i = (cy * 32 + k) % blocks.len();
            let _ = st.set_raw(blocks[i], ((cy * 3 + k) % 100) as i32, 1);
        }
        if cy.is_multiple_of(50) {
            let k = (cy / 50) % 8;
            let _ = st.set_raw(fx_types[k], ((cy / 50) % 20) as i32, 1);
        }
        let _ = st.set_raw(fx_pars[cy % 4], (cy % 50) as i32, 1);
    };
    let mut acc = 0.0f32;
    let mut n_telem = 0u64;
    let mut session = |c: &mut Console, cycles: usize, acc: &mut f32, n: &mut u64| {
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
            if cy.is_multiple_of(500) {
                std::thread::sleep(Duration::from_micros(400)); // workers park
            }
            c.cycle(
                |ch, b| b.fill(((cy + ch) % 7) as f32 * 0.1),
                |_, b| *acc += b[0],
            );
            while telem.pop().is_some() {
                *n += 1;
            }
        }
    };
    // warm-up pass over the same sequence: thread start-up, lazily initialised std/OS state
    c.warm_up(100);
    session(&mut c, 300, &mut acc, &mut n_telem);

    let before = ALLOCS.load(Relaxed);
    assert!(before > 0, "counting allocator is not installed");
    session(&mut c, 3000, &mut acc, &mut n_telem);
    let after = ALLOCS.load(Relaxed);
    assert_eq!(
        after - before,
        0,
        "allocations on the store -> RT parameter path"
    );

    let stats = c.param_stats().snapshot();
    assert!(stats.changes > 100_000, "{stats:?}");
    assert!(stats.max_changes_per_cycle > 5000, "{stats:?}"); // the recall
    assert!(acc.is_finite());
    assert!(n_telem > 0);
}
