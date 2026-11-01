//! X034: the dynamics block's RT paths (`set_param`, `commit`, `process*`, telemetry getters) never allocate.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use x32_blocks::dynamics::*;

struct Counting;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ARMED.try_with(|a| {
            if a.get() {
                COUNT.with(|c| c.set(c.get() + 1));
            }
        });
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new: usize) -> *mut u8 {
        let _ = ARMED.try_with(|a| {
            if a.get() {
                COUNT.with(|c| c.set(c.get() + 1));
            }
        });
        System.realloc(ptr, layout, new)
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn count_allocs(f: impl FnOnce()) -> usize {
    COUNT.with(|c| c.set(0));
    ARMED.with(|a| a.set(true));
    f();
    ARMED.with(|a| a.set(false));
    COUNT.with(|c| c.get())
}

#[test]
fn dynamics_rt_paths_do_not_allocate() {
    let mut d = Dynamics::new(DynParams {
        on: true,
        ..DynParams::default()
    });
    d.prepare(48_000.0, 2);
    let mut l = [0.0f32; 64];
    let mut r = [0.0f32; 64];
    let key = [0.3f32; 64];
    let mut lis_l = [0.0f32; 64];
    let mut lis_r = [0.0f32; 64];
    let n = count_allocs(|| {
        for blk in 0..2000u32 {
            for (i, (a, b)) in l.iter_mut().zip(r.iter_mut()).enumerate() {
                let t = (blk * 64 + i as u32) as f32;
                *a = (t * 0.031).sin() * 0.8;
                *b = (t * 0.017).sin() * 0.4;
            }
            if blk % 50 == 0 {
                let k = blk / 50;
                d.set_param(param::MODE, (k % 2) as f32);
                d.set_param(param::DET, ((k / 2) % 2) as f32);
                d.set_param(param::ENV, ((k / 4) % 2) as f32);
                d.set_param(param::THR, -((k % 60) as f32));
                d.set_param(param::RATIO, (k % 12) as f32);
                d.set_param(param::KNEE, (k % 6) as f32);
                d.set_param(param::AUTO, ((k / 3) % 2) as f32);
                d.set_param(param::FILTER_ON, ((k / 5) % 2) as f32);
                d.set_param(param::FILTER_TYPE, (k % 9) as f32);
                d.set_param(param::FILTER_F, 50.0 + 100.0 * k as f32);
                d.set_param(param::LINK, ((k / 7) % 2) as f32);
                d.set_param(param::ON, if k % 11 == 10 { 0.0 } else { 1.0 });
                d.commit();
            }
            match blk % 3 {
                0 => d.process(&mut [&mut l, &mut r], None),
                1 => d.process(&mut [&mut l, &mut r], Some(&[&key])),
                _ => d.process_listen(
                    &mut [&mut l, &mut r],
                    None,
                    Some(&mut [&mut lis_l, &mut lis_r]),
                ),
            }
            std::hint::black_box((
                d.gain_reduction_db(),
                d.block_peak_gain_reduction_db(),
                d.key_level_db(),
            ));
        }
        d.reset();
        d.process_mono(&mut l, Some(&key));
    });
    assert_eq!(n, 0, "allocations on the RT path");

    // the engine adapter (StripBlock), incl. a rate change between cycles
    use x32_engine::strip::{StripAudio, StripBlock};
    let mut b = DynBlock::new(
        DynParams {
            on: true,
            ..DynParams::default()
        },
        48_000.0,
        2,
    );
    let n = count_allocs(|| {
        for cyc in 0..500u64 {
            let ctx = x32_engine::ProcessCtx {
                cycle: cyc + 1,
                block_size: 64,
                sample_rate: if cyc < 250 { 48_000.0 } else { 44_100.0 },
            };
            b.set_param(param::THR, -((cyc % 60) as f32));
            b.commit();
            l.fill(0.5);
            r.fill(0.25);
            b.process(&ctx, &mut StripAudio::stereo(&mut l, &mut r));
        }
    });
    assert_eq!(n, 0, "allocations in DynBlock");
}
