//! Zero-allocation proof for the X32 console cycle path (X021): parameter apply + Commit, card
//! I/O, the parallel cycle over the full X32 graph (driver *and* workers), FX-return feedback
//! telemetry polling and meter publication (X013; X039: RTA capture with a moving source, FX
//! send levels). A counting global allocator sees every allocation in the process; this
//! file holds a single test so nothing else runs concurrently in this binary.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use x32_engine::dummy::BiquadLoad;
use x32_engine::params::TelemetryWriter;
use x32_engine::strip::{block, param, Bypass, Slot, StripAudio, StripBlock};
use x32_engine::topology::{StripRef, Topology};
use x32_engine::{Console, ConsoleConfig, EngineConfig, ProcessCtx};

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

/// A block with parameters and telemetry, like the real DSP blocks will have.
struct Gr {
    gain: f32,
    pending: f32,
}
impl StripBlock for Gr {
    fn process(&mut self, _: &ProcessCtx, a: &mut StripAudio<'_>) {
        for c in 0..a.channels() {
            a.channel(c).iter_mut().for_each(|x| *x *= self.gain);
        }
    }
    fn set_param(&mut self, _p: u16, v: f32) {
        self.pending = v;
    }
    fn commit(&mut self) {
        self.gain = self.pending;
    }
    fn telemetry(&mut self, b: u8, out: &mut TelemetryWriter<'_>) {
        out.push(b, 0, self.gain);
    }
}

#[test]
fn zero_allocations_per_console_cycle() {
    let cfg = ConsoleConfig {
        engine: EngineConfig {
            workers: 6,
            spin: Duration::from_micros(30),
            rt_workers: true,
            workgroup: None,
        },
        telemetry_every: 1,
        ..ConsoleConfig::default()
    };
    let mut f = |s: StripRef, slot: Slot| -> Box<dyn StripBlock> {
        match slot {
            Slot::Eq => Box::new(BiquadLoad::new(4)),
            Slot::Dyn => Box::new(Gr {
                gain: 1.0,
                pending: 1.0,
            }),
            _ => {
                let _ = s;
                Box::new(Bypass)
            }
        }
    };
    let mut c = Console::build(cfg, &mut f).unwrap();
    let t = c.topology().clone();
    let tx = c.param_sender();
    let mut telem = c.telemetry_rx().unwrap();
    // meter publication (X013) runs on the same path
    let bank = x32_engine::meters::LevelBank::shared();
    c.set_meters(bank.clone());
    // Warm-up: thread start-up, first parks, lazily initialised runtime state.
    c.warm_up(200);
    std::thread::sleep(Duration::from_millis(5));
    while telem.pop().is_some() {}

    let before = ALLOCS.load(Relaxed);
    assert!(before > 0, "counting allocator is not installed");
    let mut acc = 0.0f32;
    let mut n_telem = 0u64;
    for cy in 0..3000usize {
        // a burst of parameter changes every cycle (send gains, faders, block params)
        for k in 0..32 {
            let b = (cy + k) % 16;
            let g = ((cy * 7 + k) % 10) as f32 * 0.01;
            let _ = tx.set(
                t.buses[b],
                block::MIX,
                param::SEND + Topology::bus_send(k, x32_engine::strip::tap::POST),
                g,
            );
            let _ = tx.set(t.inputs[k], block::slot(Slot::Dyn), 0, 0.5 + g);
        }
        let _ = tx.set(t.main, block::MIX, param::FADER, 0.8);
        if cy % 100 == 0 {
            // X039: the RTA source moves (strips pre/post EQ, main LR, monitor, GEQ, silent)
            let v = [0, 98 + 5, 70, 98 + 72, 98 + 90, 73, 98 + 48][(cy / 100) % 7];
            bank.rta().request(x32_engine::rta::RtaSel::from_index(v));
        }
        if cy % 500 == 0 {
            // paced: workers park and are woken
            std::thread::sleep(Duration::from_micros(400));
        }
        c.cycle(
            |ch, b| b.fill(((cy + ch) % 7) as f32 * 0.1),
            |_, b| acc += b[0],
        );
        while telem.pop().is_some() {
            n_telem += 1;
        }
    }
    let after = ALLOCS.load(Relaxed);
    assert_eq!(after - before, 0, "allocations on the console cycle path");
    assert!(acc.is_finite());
    assert!(n_telem > 0);
    use x32_engine::meters::{strip_cell, word};
    assert!(bank.take(strip_cell(0, word::IN)) > 0.0);
    assert!(bank.get(strip_cell(0, word::DYN_GR)) > 0.0);
    assert!(bank.cycles() >= 3200);
    // X039: FX 1 (bus 13) send level from the FX node, RTA ring fed
    use x32_engine::meters::{fx_cell, fx_word};
    assert!(bank.take(fx_cell(0, fx_word::SEND_L)) > 0.0);
    assert!(bank.rta().written() > 1000 * 64);
    assert!(c.stats().snapshot().cycles >= 3200);
}
