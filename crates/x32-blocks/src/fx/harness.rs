//! The generic FX test harness every type must pass (models.md section 9 "GT";
//! docs/research/fx-framework.md). A family test binary installs the counting allocator and calls
//! [`check_type`] once per type:
//!
//! ```ignore
//! use x32_blocks::fx::harness::{check_type, CountingAlloc, TypeCase};
//! #[global_allocator]
//! static ALLOC: CountingAlloc = CountingAlloc;
//!
//! #[test]
//! fn geq_passes_the_generic_harness() {
//!     check_type(&TypeCase::new("GEQ").neutral(&[]));
//! }
//! ```
//!
//! Checks (each also callable on its own): (a) [`param_round_trip`] every value of every
//! position (up to [`ROUND_TRIP_STEPS`] per position, ends included); (b) [`silence_and_fuzz`]
//! silence in -> silence out without subnormals, then full-scale noise under random parameter
//! automation stays finite and bounded; (c) [`dry_at_neutral`] bit-exact dry at the case's neutral
//! setting (mix 0 %, all flat; skipped for types without one); (d) [`dual_independence`] for dual
//! types: B's input and parameters never reach A's output and vice versa; (e) [`no_alloc`] zero
//! heap allocations in every RT entry point, including a rack type switch; [`cpu_us_per_block`]
//! against the case's budget; (f) [`click_free_switch`] switching to and from the type in a rack
//! slot (as an insert) never steps by more than the signal itself plus -60 dBFS.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::Instant;

use x32_engine::graph::ProcessCtx;
use x32_engine::strip::StripAudio;
use x32_engine::topology::StripRef;

use super::rack::FxRack;
use super::registry::{Registry, Topology};
use super::wrap::Route;
use super::{FxModel, TypeSpec};
use crate::assembly::InsertRack;

/// Sample rate of the harness.
pub const FS: f64 = 48_000.0;
/// Engine block of the harness.
pub const BLOCK: usize = 64;
/// Default CPU budget per stereo 64-sample block at 48 kHz (µs, release build): ~2 % of the
/// 1333 µs period, so 8 slots stay within the ARCHITECTURE target (< 25 % of a cycle for the full
/// scene) next to the strips (~7.4 %, engine.md X035).
pub const BUDGET_US: f64 = 30.0;
/// Most values tested per position in the round trip.
pub const ROUND_TRIP_STEPS: usize = 64;
/// Click threshold above the signal's own slope (-60 dBFS).
pub const CLICK: f32 = 1e-3;

/// One type under test.
#[derive(Debug, Clone, Copy)]
pub struct TypeCase {
    /// `.scn` token.
    pub token: &'static str,
    /// `(position, value)` at which the type passes audio bit-exact (on top of its defaults);
    /// `None`: the type has no such setting (pure wet effects), the check is skipped.
    pub neutral: Option<&'static [(u16, f32)]>,
    /// CPU budget per block (µs, release).
    pub budget_us: f64,
}

impl TypeCase {
    /// A case with no neutral setting and the default budget.
    pub const fn new(token: &'static str) -> Self {
        Self {
            token,
            neutral: None,
            budget_us: BUDGET_US,
        }
    }

    /// With a neutral (bit-exact dry) setting.
    pub const fn neutral(mut self, settings: &'static [(u16, f32)]) -> Self {
        self.neutral = Some(settings);
        self
    }

    /// With a CPU budget (µs per block).
    pub const fn budget(mut self, us: f64) -> Self {
        self.budget_us = us;
        self
    }

    /// The type.
    pub fn spec(&self) -> &'static TypeSpec {
        TypeSpec::by_token(self.token).unwrap_or_else(|| panic!("{}: not an FX token", self.token))
    }
}

/// Run every generic check on `case` (panics on the first failure, naming the check).
pub fn check_type(case: &TypeCase) {
    assert!(
        counting_installed(),
        "install `x32_blocks::fx::harness::CountingAlloc` as the test binary's #[global_allocator]"
    );
    let t = case.spec().number;
    param_round_trip(t);
    silence_and_fuzz(t);
    if let Some(n) = case.neutral {
        dry_at_neutral(t, n);
    }
    if Registry::topology(t) == Topology::Dual {
        dual_independence(t);
    }
    no_alloc(t);
    let us = cpu_us_per_block(t, 400);
    let budget = if cfg!(debug_assertions) {
        case.budget_us * 4.0
    } else {
        case.budget_us
    };
    assert!(
        us <= budget,
        "{}: {us:.2} µs per block > budget {budget:.1} µs",
        case.token
    );
    click_free_switch(t);
}

/// A fresh stereo instance of type `t` at the harness rate (dual types through `Dual`).
pub fn build(t: u16) -> Box<dyn FxModel> {
    Registry::build_stereo(t, FS, BLOCK)
}

/// Deterministic noise in `-amp..amp`.
pub struct Noise(u64);

impl Noise {
    pub fn new(seed: u64) -> Self {
        Self(seed | 1)
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    pub fn unit(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0
    }
    pub fn fill(&mut self, x: &mut [f32], amp: f32) {
        x.iter_mut().for_each(|v| *v = self.unit() * amp);
    }
}

/// (a) Every value of every position reads back exactly after `set_param` + `commit`.
pub fn param_round_trip(t: u16) {
    let spec = TypeSpec::by_number(t).unwrap();
    let mut m = build(t);
    for (k, p) in spec.params.iter().enumerate() {
        let pos = k as u16;
        assert_eq!(m.param(pos), Some(p.default), "{} #{k} {}: default", spec.token, p.name);
        for v in p.values(ROUND_TRIP_STEPS) {
            m.set_param(pos, v);
            m.commit();
            assert_eq!(m.param(pos), Some(v), "{} #{k} {}: round trip", spec.token, p.name);
        }
        m.set_param(pos, p.default);
    }
    m.commit();
    assert_eq!(m.param(spec.len() as u16), None, "{}: unused position", spec.token);
}

fn subnormal_free(spec: &TypeSpec, y: &[f32], what: &str) {
    for &v in y {
        assert!(
            v == 0.0 || v.abs() >= f32::MIN_POSITIVE,
            "{}: subnormal output {v:e} ({what})",
            spec.token
        );
    }
}

/// (b) Silence in -> silence out (no subnormals, |y| < -100 dBFS); full-scale noise with random
/// parameter automation every block stays finite and below +60 dBFS.
pub fn silence_and_fuzz(t: u16) {
    let spec = TypeSpec::by_number(t).unwrap();
    let mut m = build(t);
    let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
    for _ in 0..200 {
        l.fill(0.0);
        r.fill(0.0);
        m.process(&mut l, &mut r);
        for &v in l.iter().chain(&r) {
            assert!(v.abs() < 1e-5, "{}: {v} out of silence", spec.token);
        }
        subnormal_free(spec, &l, "silence");
        subnormal_free(spec, &r, "silence");
    }
    let mut rng = Noise::new(0x5eed ^ t as u64);
    for blk in 0..600 {
        if !spec.is_empty() {
            let k = (rng.next_u64() % spec.len() as u64) as usize;
            let p = &spec.params[k];
            let (a, b) = p.range();
            let raw = a + (rng.next_u64() % (b - a + 1).max(1) as u64) as i32;
            m.set_param(k as u16, p.value(raw));
            m.commit();
        }
        rng.fill(&mut l, 1.0);
        rng.fill(&mut r, 1.0);
        m.process(&mut l, &mut r);
        for &v in l.iter().chain(&r) {
            assert!(
                v.is_finite() && v.abs() < 1e3,
                "{}: {v} under fuzz (block {blk})",
                spec.token
            );
        }
    }
    // and quiet again: still finite, no subnormals
    for _ in 0..50 {
        l.fill(0.0);
        r.fill(0.0);
        m.process(&mut l, &mut r);
        assert!(l.iter().chain(&r).all(|v| v.is_finite()));
        subnormal_free(spec, &l, "after fuzz");
        subnormal_free(spec, &r, "after fuzz");
    }
}

/// (c) At the neutral setting (`settings` on top of the defaults) the output is the input,
/// bit-exact, on both channels and through `process_mono`.
pub fn dry_at_neutral(t: u16, settings: &[(u16, f32)]) {
    let spec = TypeSpec::by_number(t).unwrap();
    let mut m = build(t);
    for &(p, v) in settings {
        m.set_param(p, v);
    }
    m.commit();
    m.reset();
    let mut rng = Noise::new(7);
    for blk in 0..50 {
        let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
        rng.fill(&mut l, 0.9);
        rng.fill(&mut r, 0.9);
        let (dl, dr) = (l, r);
        m.process(&mut l, &mut r);
        assert!(
            l == dl && r == dr,
            "{}: not bit-exact dry at the neutral setting (block {blk})",
            spec.token
        );
    }
}

/// (d) Dual types: half B's input and parameters never change half A's output, and vice versa.
pub fn dual_independence(t: u16) {
    let spec = TypeSpec::by_number(t).unwrap();
    let map = Registry::half_map(t);
    let run = |feed_l: bool, feed_r: bool, extreme: Option<bool>| {
        let mut m = build(t);
        if let Some(b_side) = extreme {
            for (k, p) in spec.params.iter().enumerate() {
                let hit = match map.route(k as u16) {
                    Route::B(_) => b_side,
                    Route::A(_) => !b_side,
                    _ => false,
                };
                if hit {
                    m.set_param(k as u16, p.value(p.range().1));
                }
            }
            m.commit();
        }
        let mut rng = Noise::new(11);
        let (mut yl, mut yr) = (Vec::new(), Vec::new());
        for _ in 0..100 {
            let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
            rng.fill(&mut l, 0.5);
            let mut tmp = [0.0f32; BLOCK];
            rng.fill(&mut tmp, 0.5);
            if feed_r {
                r = tmp;
            }
            if !feed_l {
                l = [0.0; BLOCK];
            }
            m.process(&mut l, &mut r);
            yl.extend_from_slice(&l);
            yr.extend_from_slice(&r);
        }
        (yl, yr)
    };
    let (l_both, r_both) = run(true, true, None);
    let (l_only, r_silent) = run(true, false, None);
    let (_, r_alone) = run(false, false, None);
    assert_eq!(l_both, l_only, "{}: B's input reaches A", spec.token);
    assert_eq!(r_silent, r_alone, "{}: A's input reaches B", spec.token);
    let (_, r_only) = run(false, true, None);
    assert_eq!(r_both, r_only, "{}: A's input reaches B", spec.token);
    let (l_b_extreme, _) = run(true, true, Some(true));
    assert_eq!(l_both, l_b_extreme, "{}: B's parameters reach A", spec.token);
    let (_, r_a_extreme) = run(true, true, Some(false));
    assert_eq!(r_both, r_a_extreme, "{}: A's parameters reach B", spec.token);
}

/// (e) No heap allocation in any RT entry point of the model, nor in a rack type switch to and
/// from it with an insert running. Needs [`CountingAlloc`] installed.
pub fn no_alloc(t: u16) {
    let spec = TypeSpec::by_number(t).unwrap();
    let mut m = build(t);
    let mut rng = Noise::new(3);
    let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
    let (slot, other) = switch_partner(t);
    let rack = light_rack(t, other);
    let mut ins = rack.insert(StripRef::Ch(0)).unwrap();
    let sel = 1 + 2 * slot as u16;
    let n = count_allocs(|| {
        for blk in 0..200 {
            if blk % 7 == 0 {
                m.load_defaults();
            }
            for (k, p) in spec.params.iter().enumerate() {
                m.set_param(k as u16, p.value(p.range().1 * (blk % 3) as i32 / 2));
            }
            m.commit();
            let _ = (m.param(0), m.latency(), m.max_latency(), m.gain_reduction_db());
            let mut w = [0.0f32; super::METER_WORDS];
            m.meter_words(&mut w);
            rng.fill(&mut l, 0.5);
            rng.fill(&mut r, 0.5);
            m.process(&mut l, &mut r);
            m.process_mono(&mut l);
            if blk == 150 {
                m.reset();
            }
        }
        drive(&rack, &mut ins, slot, sel, &[(0, other), (20, t), (60, other)], 100, |_| 0.25, |_| {});
    });
    assert_eq!(n, 0, "{}: {n} allocations on RT paths", spec.token);
}

/// CPU time per stereo block at the defaults on noise (µs, after a warm-up).
pub fn cpu_us_per_block(t: u16, blocks: usize) -> f64 {
    let mut m = build(t);
    let mut rng = Noise::new(5);
    let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
    let mut src = vec![0.0f32; 2 * BLOCK * 16];
    rng.fill(&mut src, 0.5);
    for _ in 0..50 {
        l.copy_from_slice(&src[..BLOCK]);
        r.copy_from_slice(&src[BLOCK..2 * BLOCK]);
        m.process(&mut l, &mut r);
    }
    let t0 = Instant::now();
    for b in 0..blocks {
        let o = (b % 16) * 2 * BLOCK;
        l.copy_from_slice(&src[o..o + BLOCK]);
        r.copy_from_slice(&src[o + BLOCK..o + 2 * BLOCK]);
        m.process(&mut l, &mut r);
        std::hint::black_box(&l);
    }
    t0.elapsed().as_secs_f64() * 1e6 / blocks as f64
}

/// A slot offering `t` (prefer the insert-only slots) and another type of that slot to switch
/// from.
pub fn switch_partner(t: u16) -> (usize, u16) {
    let spec = TypeSpec::by_number(t).unwrap();
    let slot = if spec.allowed_in(5) { 4 } else { 0 };
    let other = TypeSpec::all()
        .iter()
        .find(|s| s.number != t && s.allowed_in(slot + 1) && !Registry::is_implemented(s.number))
        .or_else(|| {
            TypeSpec::all()
                .iter()
                .find(|s| s.number != t && s.allowed_in(slot + 1))
        })
        .unwrap()
        .number;
    (slot, other)
}

/// A rack holding only types `a` and `b`.
pub fn light_rack(a: u16, b: u16) -> FxRack {
    FxRack::with_filter(FS, BLOCK, move |_, t| t == a || t == b)
}

/// Drive `rack` for `blocks` cycles with insert `ins` (mono strip, on) on half L of `slot`
/// (`sel`), applying `switches` (`(block, type)`) as the pipeline would (`select` + every
/// default + commit), `input(i)` as the signal (sample index), `out` receiving each block.
#[allow(clippy::too_many_arguments)]
pub fn drive(
    rack: &FxRack,
    ins: &mut dyn InsertRack,
    slot: usize,
    sel: u16,
    switches: &[(usize, u16)],
    blocks: usize,
    input: impl Fn(usize) -> f32,
    mut out: impl FnMut(&[f32]),
) {
    ins.configure(true, sel);
    let mut x = [0.0f32; BLOCK];
    for b in 0..blocks {
        for &(at, ty) in switches {
            if at == b {
                rack.select(slot, ty);
                let spec = TypeSpec::by_number(ty).unwrap();
                for (k, p) in spec.params.iter().enumerate() {
                    rack.set_target(slot, k as u16, p.default);
                }
                rack.commit(slot);
            }
        }
        rack.service_all();
        for (i, v) in x.iter_mut().enumerate() {
            *v = input(b * BLOCK + i);
        }
        let ctx = ProcessCtx {
            cycle: b as u64 + 1,
            block_size: BLOCK,
            sample_rate: FS as f32,
        };
        ins.process_insert(true, sel, &ctx, &mut StripAudio::mono(&mut x));
        out(&x);
    }
}

/// (f) Switch an inserted slot from another type to `t` and back on a 100 Hz sine (-12 dBFS):
/// no sample-to-sample step exceeds the largest step of the steady signals around the switch plus
/// the crossfade's own slope (their difference over the fade) plus [`CLICK`].
pub fn click_free_switch(t: u16) {
    let spec = TypeSpec::by_number(t).unwrap();
    let (slot, other) = switch_partner(t);
    let rack = light_rack(t, other);
    let mut ins = rack.insert(StripRef::Ch(0)).unwrap();
    let sel = 1 + 2 * slot as u16;
    let sig = |i: usize| 0.25 * (2.0 * std::f32::consts::PI * 100.0 * i as f32 / FS as f32).sin();
    let mut y = Vec::new();
    // other until block 40, t at 40, other again at 160; steady windows before each switch
    let plan = [(0, other), (40, t), (160, other)];
    drive(&rack, &mut ins, slot, sel, &plan, 280, sig, |b| y.extend_from_slice(b));
    let fade = (super::rack::XFADE_S * FS) as usize;
    let step = |a: usize, b: usize| {
        y[a.max(1)..b]
            .iter()
            .zip(&y[a.max(1) - 1..b - 1])
            .map(|(p, q)| (p - q).abs())
            .fold(0.0f32, f32::max)
    };
    let peak = |a: usize, b: usize| y[a..b].iter().fold(0.0f32, |m, v| m.max(v.abs()));
    for (sw, next) in [(40usize, 160usize), (160, 280)] {
        let (s0, s1) = (sw * BLOCK, next * BLOCK);
        let before = (s0 - 30 * BLOCK, s0);
        let after = (s1 - 30 * BLOCK, s1);
        let steady = step(before.0, before.1).max(step(after.0, after.1));
        let slope = (peak(before.0, before.1) + peak(after.0, after.1)) / fade as f32;
        let window = step(s0, s0 + 4 * fade);
        assert!(
            window <= steady + slope + CLICK,
            "{}: click at the switch (block {sw}): step {window} > {steady} + {slope} + {CLICK}",
            spec.token
        );
    }
}

// ---- allocation counter ----------------------------------------------------------------------

/// Counting global allocator for RT tests: install it in the test binary
/// (`#[global_allocator] static A: CountingAlloc = CountingAlloc;`) and wrap code in
/// [`count_allocs`].
pub struct CountingAlloc;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

fn bump() {
    let _ = ARMED.try_with(|a| {
        if a.get() {
            let _ = COUNT.try_with(|c| c.set(c.get() + 1));
        }
    });
}

// SAFETY: forwards to the system allocator; only counts.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        bump();
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        bump();
        System.alloc_zeroed(layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new: usize) -> *mut u8 {
        bump();
        System.realloc(ptr, layout, new)
    }
}

/// Heap allocations made by `f` on this thread (0 unless [`CountingAlloc`] is installed).
pub fn count_allocs(f: impl FnOnce()) -> usize {
    COUNT.with(|c| c.set(0));
    ARMED.with(|a| a.set(true));
    f();
    ARMED.with(|a| a.set(false));
    COUNT.with(|c| c.get())
}

/// True when [`CountingAlloc`] is the global allocator.
pub fn counting_installed() -> bool {
    count_allocs(|| {
        std::hint::black_box(Box::new(0u64));
    }) > 0
}
