//! Zero-allocation proof for the X031/X032 blocks: after construction, `set_param` (every
//! parameter, incl. key re-routing), `process` (mono / stereo, every mode, external keys), `reset`
//! and `telemetry` never touch the heap — standalone and inside the parallel console cycle. A
//! counting global allocator sees every allocation in the process; this file holds a single test
//! so nothing else runs concurrently in this binary.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use x32_blocks::gate::{param as gp, GateBlock};
use x32_blocks::input::{param as ip, InputBlock, InputConfig};
use x32_blocks::key::{source_index, KeyBank, KeyOut};
use x32_engine::strip::{block, Bypass, Slot, StripAudio, StripBlock};
use x32_engine::topology::StripRef;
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

const FS: f64 = 48_000.0;
const BLOCK: usize = 64;

fn standalone() {
    let bank = KeyBank::new(BLOCK);
    let mut input = InputBlock::new(InputConfig::channel(FS), Some(KeyOut::new(bank.clone(), 0)));
    let mut stereo = InputBlock::new(InputConfig::plain(FS, 2), None);
    let mut gate = GateBlock::new(FS, BLOCK, Some(bank.clone()));
    let mut l = vec![0.0f32; BLOCK];
    let mut r = vec![0.0f32; BLOCK];

    let before = ALLOCS.load(Relaxed);
    for cy in 1..2000u64 {
        let k = (cy % 97) as f32;
        input.set_param(ip::HEADAMP_GAIN, k * 0.5 - 12.0);
        input.set_param(ip::TRIM, k * 0.25 - 18.0);
        input.set_param(ip::INVERT, (cy % 50 == 0) as u8 as f32);
        input.set_param(ip::HP_ON, (cy % 300 < 200) as u8 as f32);
        input.set_param(ip::HP_SLOPE, (cy % 3) as f32);
        input.set_param(ip::HPF, 20.0 + 3.0 * k);
        input.set_param(ip::DELAY_ON, (cy % 400 < 300) as u8 as f32);
        input.set_param(ip::DELAY_TIME, 0.3 + 5.0 * k);
        input.set_param(ip::PHANTOM, 1.0);
        stereo.set_param(ip::INVERT, (cy % 7 == 0) as u8 as f32);
        stereo.set_param(ip::HP_ON, 1.0);
        gate.set_param(gp::ON, (cy % 500 < 450) as u8 as f32);
        gate.set_param(gp::MODE, (cy / 100 % 5) as f32);
        gate.set_param(gp::THR, -k * 0.8);
        gate.set_param(gp::RANGE, 3.0 + k * 0.5);
        gate.set_param(gp::ATTACK, k);
        gate.set_param(gp::HOLD, 0.02 + k * 10.0);
        gate.set_param(gp::RELEASE, 5.0 + k * 20.0);
        gate.set_param(gp::KEYSRC, (cy / 50 % 3) as f32); // self / In01 / In02: re-routes
        gate.set_param(gp::FILTER_ON, (cy % 2) as f32);
        gate.set_param(gp::FILTER_TYPE, (cy % 9) as f32);
        gate.set_param(gp::FILTER_F, 20.0 + 100.0 * k);
        let ctx = ProcessCtx {
            cycle: cy,
            block_size: BLOCK,
            sample_rate: FS as f32,
        };
        for (i, (a, b)) in l.iter_mut().zip(r.iter_mut()).enumerate() {
            *a = ((cy as usize * BLOCK + i) as f32 * 0.01).sin()
                * if cy % 40 < 20 { 0.5 } else { 0.001 };
            *b = -*a;
        }
        input.process(&ctx, &mut StripAudio::mono(&mut l));
        gate.process(&ctx, &mut StripAudio::mono(&mut l));
        gate.process(&ctx, &mut StripAudio::stereo(&mut l, &mut r));
        stereo.process(&ctx, &mut StripAudio::stereo(&mut l, &mut r));
        if cy % 333 == 0 {
            input.reset();
            gate.reset();
            stereo.reset();
        }
    }
    let after = ALLOCS.load(Relaxed);
    assert_eq!(after - before, 0, "allocations in standalone block paths");
    assert!(l.iter().all(|x| x.is_finite()));
}

fn in_console() {
    let bank = KeyBank::new(BLOCK);
    let b = bank.clone();
    let mut f = move |s: StripRef, slot: Slot| -> Box<dyn StripBlock> {
        let key = source_index(s).map(|i| KeyOut::new(b.clone(), i));
        match (s, slot) {
            (StripRef::Ch(_), Slot::Input) => {
                Box::new(InputBlock::new(InputConfig::channel(FS), key))
            }
            (StripRef::Main, Slot::Input) => {
                Box::new(InputBlock::new(InputConfig::plain(FS, 2), None))
            }
            (_, Slot::Input) => Box::new(InputBlock::new(InputConfig::plain(FS, 1), key)),
            (StripRef::Ch(_), Slot::Gate) => Box::new(GateBlock::new(FS, BLOCK, Some(b.clone()))),
            _ => Box::new(Bypass),
        }
    };
    let cfg = ConsoleConfig {
        block: BLOCK,
        engine: EngineConfig {
            workers: 3,
            spin: Duration::from_micros(30),
            rt_workers: false,
            workgroup: None,
        },
        telemetry_every: 1,
        ..ConsoleConfig::default()
    };
    let mut c = Console::build(cfg, &mut f).unwrap();
    let t = c.topology().clone();
    let tx = c.param_sender();
    let mut telem = c.telemetry_rx().unwrap();
    for ch in 0..32u8 {
        let n = t.strip(StripRef::Ch(ch));
        let g = block::slot(Slot::Gate);
        let i = block::slot(Slot::Input);
        let _ = tx.set(n, g, gp::ON, 1.0);
        let _ = tx.set(n, i, ip::HP_ON, 1.0);
        let _ = tx.set(n, i, ip::DELAY_ON, 1.0);
    }
    c.warm_up(200);
    std::thread::sleep(Duration::from_millis(5));
    while telem.pop().is_some() {}

    let before = ALLOCS.load(Relaxed);
    let mut acc = 0.0f32;
    let mut n_telem = 0u64;
    for cy in 0..1500usize {
        for k in 0..32usize {
            let n = t.strip(StripRef::Ch(k as u8));
            let g = block::slot(Slot::Gate);
            let i = block::slot(Slot::Input);
            let v = ((cy * 7 + k) % 10) as f32;
            let _ = tx.set(n, g, gp::MODE, ((cy / 100 + k) % 5) as f32);
            let _ = tx.set(n, g, gp::THR, -40.0 + v);
            let _ = tx.set(n, g, gp::KEYSRC, ((cy / 64 + k) % 65) as f32);
            let _ = tx.set(n, i, ip::TRIM, v - 5.0);
            let _ = tx.set(n, i, ip::HPF, 40.0 + 10.0 * v);
            let _ = tx.set(n, i, ip::DELAY_TIME, 1.0 + v);
        }
        if cy % 500 == 0 {
            std::thread::sleep(Duration::from_micros(400));
        }
        c.cycle(
            |ch, b| {
                for (j, x) in b.iter_mut().enumerate() {
                    *x = ((cy * BLOCK + j + ch) as f32 * 0.02).sin()
                        * if cy % 20 < 10 { 0.3 } else { 0.001 };
                }
            },
            |_, b| acc += b[0],
        );
        while telem.pop().is_some() {
            n_telem += 1;
        }
    }
    let after = ALLOCS.load(Relaxed);
    assert_eq!(after - before, 0, "allocations on the console cycle path");
    assert!(acc.is_finite());
    assert!(n_telem > 0, "gate telemetry published");
}

#[test]
fn zero_allocations() {
    standalone();
    in_console();
}
