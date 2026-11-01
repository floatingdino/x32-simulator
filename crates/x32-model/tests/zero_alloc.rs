//! Lookup, get/set, formatting, line parsing and the RT queue must not allocate (counting
//! global allocator, per thread).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use x32_model::{Addr, ParamStore, StackStr, Value};

struct Counting;

thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
        unsafe { System.realloc(p, l, n) }
    }
}

#[global_allocator]
static A: Counting = Counting;

fn allocs() -> usize {
    ALLOCS.with(|c| c.get())
}

#[test]
fn hot_paths_are_allocation_free() {
    let st = ParamStore::new();
    let s = st.schema();
    let mut rt = st.take_rt_consumer().unwrap();
    let fdr = s.lookup_param("/ch/01/mix/fader").unwrap();
    let name = s.lookup_param("/ch/01/config/name").unwrap();
    let eq = s.lookup_node("/ch/01/eq/1").unwrap();
    let mut buf = StackStr::<512>::new();

    // std's Mutex boxes its pthread mutex on first lock on some platforms: warm up once.
    let mut before = 0;
    for i in 0..1001 {
        if i == 1 {
            before = allocs();
        }
        assert_eq!(st.lookup("/ch/01/mix/fader"), Some(Addr::Param(fdr)));
        assert_eq!(st.lookup("/ch/01/eq/1"), Some(Addr::Node(eq)));
        assert!(st.lookup("/ch/01/nope").is_none());
        let v = -60.0 + (i % 70) as f32;
        st.set(fdr, Value::Float(v), 0).unwrap();
        assert!(st.get(fdr).is_some());
        st.set_osc_float(fdr, 0.5, 1).unwrap();
        st.set_token(fdr, "-12.5", 0).unwrap();
        st.apply_line("/ch/01/eq/1 PEQ 4k52 +3.25 1.6", 0).unwrap();
        st.apply_line(
            if i % 2 == 0 {
                "/fx/1 DLY"
            } else {
                "/fx/1 HALL"
            },
            0,
        )
        .unwrap();
        st.apply_line("/fx/1/par/01 50", 0).unwrap();
        st.set_str(name, if i % 2 == 0 { "Kick" } else { "Snare" }, 0)
            .unwrap();
        buf.clear();
        st.format_node_line(eq, &mut buf).unwrap();
        buf.clear();
        st.format_param_line(fdr, &mut buf).unwrap();
        while rt.pop().is_some() {}
    }
    assert_eq!(allocs() - before, 0, "allocations on hot paths");
    assert_eq!(buf.as_str(), "/ch/01/mix/fader -12.5");
}
