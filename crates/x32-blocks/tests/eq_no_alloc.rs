//! Zero-allocation check for the X033 EQ: after construction, `process`, `set_param`, `set_band`,
//! `set_params`, `set_on`, `set_discretisation`, `reset` and `prepare` must not touch the heap.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use x32_blocks::eq::{param, BandParams, BandType, Eq, EqKind, EqParams};
use x32_dsp::design::Discretisation;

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
fn eq_paths_do_not_allocate() {
    let mut eqs = [
        Eq::new(EqKind::Input),
        Eq::new(EqKind::Bus),
        Eq::new(EqKind::MainMatrix),
    ];
    let mut l = vec![0.0f32; 64];
    let mut r = vec![0.0f32; 64];
    let n = count_allocs(|| {
        for (k, eq) in eqs.iter_mut().enumerate() {
            eq.prepare(48_000.0);
            eq.set_on(true);
            for blk in 0..400usize {
                for (i, (a, b)) in l.iter_mut().zip(r.iter_mut()).enumerate() {
                    *a = (((blk * 64 + i) as f32) * 0.07).sin() * 0.3;
                    *b = *a * 0.5;
                }
                let band = blk % eq.kind().bands();
                let ty = BandType::ALL[blk % BandType::ALL.len()];
                eq.set_param(param::band(band, param::TYPE), ty as usize as f32);
                eq.set_param(
                    param::band(band, param::FREQ),
                    20.0 + (blk * 97 % 19_980) as f32,
                );
                eq.set_param(param::band(band, param::GAIN), (blk % 31) as f32 - 15.0);
                eq.set_param(param::band(band, param::Q), 0.3 + (blk % 10) as f32);
                if blk % 97 == 0 {
                    eq.set_on(blk % 2 == 0);
                }
                if blk % 131 == 0 {
                    eq.set_discretisation(if blk % 2 == 0 {
                        Discretisation::Matched
                    } else {
                        Discretisation::Bilinear
                    });
                }
                if k == 2 {
                    eq.process(&mut l, Some(&mut r));
                } else {
                    eq.process(&mut l, None);
                }
                assert!(l.iter().chain(r.iter()).all(|x| x.is_finite()));
            }
            eq.set_band(1, BandParams::new(BandType::Veq, 300.0, 6.0, 1.0));
            let p = EqParams::defaults(eq.kind());
            eq.set_params(&p);
            eq.reset();
            eq.process(&mut l, None);
        }
    });
    assert_eq!(n, 0, "EQ allocated {n} times on the RT path");
}
