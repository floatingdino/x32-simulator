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
use super::{FxModel, ParamSpec, TypeSpec};
use crate::assembly::InsertRack;

/// Sample rate of the harness.
pub const FS: f64 = 48_000.0;
/// Engine block of the harness.
pub const BLOCK: usize = 64;
/// Default CPU budget per stereo 64-sample block at 48 kHz (µs, release build): ~2 % of the
/// 1333 µs period, so 8 slots stay within the ARCHITECTURE target (< 25 % of a cycle for the full
/// scene) next to the strips (~7.4 %, engine.md X035).
pub const BUDGET_US: f64 = 30.0;
/// Outside the perf suite the CPU check only catches gross regressions (denormal storms, an
/// accidental O(n^2)): the budget times this factor, so `make check` holds on a loaded machine.
pub const FUNCTIONAL_CPU_SLACK: f64 = 8.0;
/// Most values tested per position in the round trip.
pub const ROUND_TRIP_STEPS: usize = 64;
/// Click threshold above the signal's own slope (-60 dBFS).
pub const CLICK: f32 = 1e-3;
/// Shortest crossfade a type switch may use (the click bound allows the slope of a linear fade
/// this long, whatever the rack's [`super::rack::XFADE_S`]).
pub const MIN_FADE_S: f64 = 0.0025;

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
    check_cpu(case.token, cpu_us_per_block(t, 400), case.budget_us);
    click_free_switch(t);
}

/// Whether the strict perf suite is on (`X32_PERF=1`, set by `make perf`): CPU budgets and
/// other timing assertions are then enforced as specified, which needs an idle machine.
pub fn perf_mode() -> bool {
    std::env::var_os("X32_PERF").is_some_and(|v| v != "0" && !v.is_empty())
}

/// Assert `us` (µs per block, from [`cpu_us_per_block`]) against `budget_us` (release). Debug
/// builds get 4x; outside [`perf_mode`] the bound is relaxed by [`FUNCTIONAL_CPU_SLACK`].
pub fn check_cpu(token: &str, us: f64, budget_us: f64) {
    let mut budget = if cfg!(debug_assertions) {
        budget_us * 4.0
    } else {
        budget_us
    };
    let strict = perf_mode();
    if !strict {
        budget *= FUNCTIONAL_CPU_SLACK;
    }
    assert!(
        us <= budget,
        "{token}: {us:.2} µs per block > budget {budget:.1} µs ({})",
        if strict { "perf" } else { "functional" }
    );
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
    param_round_trip_model(TypeSpec::by_number(t).unwrap(), &|| build(t));
}

/// [`param_round_trip`] on instances from `make` (a model before it is registered).
pub fn param_round_trip_model(spec: &TypeSpec, make: &dyn Fn() -> Box<dyn FxModel>) {
    let mut m = make();
    for (k, p) in spec.params.iter().enumerate() {
        let pos = k as u16;
        assert_eq!(
            m.param(pos),
            Some(p.default),
            "{} #{k} {}: default",
            spec.token,
            p.name
        );
        for v in p.values(ROUND_TRIP_STEPS) {
            m.set_param(pos, v);
            m.commit();
            assert_eq!(
                m.param(pos),
                Some(v),
                "{} #{k} {}: round trip",
                spec.token,
                p.name
            );
        }
        m.set_param(pos, p.default);
    }
    m.commit();
    assert_eq!(
        m.param(spec.len() as u16),
        None,
        "{}: unused position",
        spec.token
    );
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
    silence_and_fuzz_model(TypeSpec::by_number(t).unwrap(), &|| build(t));
}

/// [`silence_and_fuzz`] on an instance from `make`.
pub fn silence_and_fuzz_model(spec: &TypeSpec, make: &dyn Fn() -> Box<dyn FxModel>) {
    let mut m = make();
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
    let mut rng = Noise::new(0x5eed ^ spec.number as u64);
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
    dry_at_neutral_model(TypeSpec::by_number(t).unwrap(), &|| build(t), settings);
}

/// [`dry_at_neutral`] on an instance from `make`.
pub fn dry_at_neutral_model(
    spec: &TypeSpec,
    make: &dyn Fn() -> Box<dyn FxModel>,
    settings: &[(u16, f32)],
) {
    let mut m = make();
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
    dual_independence_model(TypeSpec::by_number(t).unwrap(), &|| build(t));
}

/// [`dual_independence`] on instances from `make` (positions routed by the registry's map).
pub fn dual_independence_model(spec: &TypeSpec, make: &dyn Fn() -> Box<dyn FxModel>) {
    let map = Registry::half_map(spec.number);
    let run = |feed_l: bool, feed_r: bool, extreme: Option<bool>| {
        let mut m = make();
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
    assert_eq!(
        l_both, l_b_extreme,
        "{}: B's parameters reach A",
        spec.token
    );
    let (_, r_a_extreme) = run(true, true, Some(false));
    assert_eq!(
        r_both, r_a_extreme,
        "{}: A's parameters reach B",
        spec.token
    );
}

/// (e) No heap allocation in any RT entry point of the model, nor in a rack type switch to and
/// from it with an insert running. Needs [`CountingAlloc`] installed.
pub fn no_alloc(t: u16) {
    let spec = TypeSpec::by_number(t).unwrap();
    no_alloc_model(spec, &|| build(t));
    let (slot, other) = switch_partner(t);
    let rack = light_rack(t, other);
    let mut ins = rack.insert(StripRef::Ch(0)).unwrap();
    let sel = 1 + 2 * slot as u16;
    let plan = [(0, other), (20, t), (60, other)];
    let n = count_allocs(|| {
        drive(
            &rack,
            &mut ins,
            slot,
            sel,
            &plan,
            busy_value,
            100,
            |_| 0.25,
            |_| {},
        );
    });
    assert_eq!(
        n, 0,
        "{}: {n} allocations in a rack type switch",
        spec.token
    );
}

/// The model part of [`no_alloc`] on an instance from `make`.
pub fn no_alloc_model(spec: &TypeSpec, make: &dyn Fn() -> Box<dyn FxModel>) {
    let mut m = make();
    let mut rng = Noise::new(3);
    let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
    let n = count_allocs(|| {
        for blk in 0..200 {
            if blk % 7 == 0 {
                m.load_defaults();
            }
            for (k, p) in spec.params.iter().enumerate() {
                let (a, b) = p.range();
                m.set_param(k as u16, p.value(a + (b - a) * (blk % 3) / 2));
            }
            m.commit();
            let _ = (
                m.param(0),
                m.latency(),
                m.max_latency(),
                m.gain_reduction_db(),
            );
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
    });
    assert_eq!(n, 0, "{}: {n} allocations on RT paths", spec.token);
}

/// CPU time per stereo block at the defaults on noise (µs, after a warm-up; the best of 5
/// batches of `blocks / 5`).
pub fn cpu_us_per_block(t: u16, blocks: usize) -> f64 {
    cpu_us_per_block_model(&|| build(t), blocks)
}

/// [`cpu_us_per_block`] of an instance from `make`.
pub fn cpu_us_per_block_model(make: &dyn Fn() -> Box<dyn FxModel>, blocks: usize) -> f64 {
    let mut m = make();
    let mut rng = Noise::new(5);
    let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
    let mut src = vec![0.0f32; 2 * BLOCK * 16];
    rng.fill(&mut src, 0.5);
    for _ in 0..50 {
        l.copy_from_slice(&src[..BLOCK]);
        r.copy_from_slice(&src[BLOCK..2 * BLOCK]);
        m.process(&mut l, &mut r);
    }
    // best of a few batches: preemption by other tests / processes only ever adds time, so the
    // fastest batch is the block's own cost (X064)
    const BATCHES: usize = 5;
    let per = blocks.div_ceil(BATCHES).max(1);
    let mut best = f64::INFINITY;
    for k in 0..BATCHES {
        let t0 = Instant::now();
        for b in 0..per {
            let o = ((k * per + b) % 16) * 2 * BLOCK;
            l.copy_from_slice(&src[o..o + BLOCK]);
            r.copy_from_slice(&src[o + BLOCK..o + 2 * BLOCK]);
            m.process(&mut l, &mut r);
            std::hint::black_box(&l);
        }
        best = best.min(t0.elapsed().as_secs_f64() * 1e6 / per as f64);
    }
    best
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

/// The default of a parameter (for [`drive`]).
pub fn default_value(p: &ParamSpec) -> f32 {
    p.default
}

/// A "busy" setting: 3/4 up the parameter's range (for [`drive`]).
pub fn busy_value(p: &ParamSpec) -> f32 {
    let (a, b) = p.range();
    p.value(a + (b - a) * 3 / 4)
}

/// Drive `rack` for `blocks` cycles with insert `ins` (mono strip, on) on half L of `slot`
/// (`sel`), applying `switches` (`(block, type)`) as the pipeline would (`select`, every
/// position set to `pick(param)`, commit), `input(i)` as the signal (sample index), `out`
/// receiving each block.
#[allow(clippy::too_many_arguments)]
pub fn drive(
    rack: &FxRack,
    ins: &mut dyn InsertRack,
    slot: usize,
    sel: u16,
    switches: &[(usize, u16)],
    pick: fn(&ParamSpec) -> f32,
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
                    rack.set_target(slot, k as u16, pick(p));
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

/// (f) Switch an inserted slot from another type to `t` and back on a 100 Hz sine (-12 dBFS),
/// every parameter at its [`busy_value`]: [`click_excess_via_dry`] <= 0 at both switches (an
/// inserted slot passes the dry signal between the two types' fades, docs/research/fx-framework.md
/// section 6, so the dry signal is a third steady state of the switch).
pub fn click_free_switch(t: u16) {
    let spec = TypeSpec::by_number(t).unwrap();
    let (slot, other) = switch_partner(t);
    let rack = light_rack(t, other);
    let mut ins = rack.insert(StripRef::Ch(0)).unwrap();
    let sel = 1 + 2 * slot as u16;
    let sig = |i: usize| 0.25 * (2.0 * std::f32::consts::PI * 100.0 * i as f32 / FS as f32).sin();
    let mut y = Vec::new();
    let dry: Vec<f32> = (0..280 * BLOCK).map(sig).collect();
    // other until block 40, t at 40, other again at 160
    let plan = [(0, other), (40, t), (160, other)];
    drive(
        &rack,
        &mut ins,
        slot,
        sel,
        &plan,
        busy_value,
        280,
        sig,
        |b| y.extend_from_slice(b),
    );
    let fade = (MIN_FADE_S * FS) as usize;
    // fade out, one service block, fade in (+ margin)
    let window = 2 * (super::rack::XFADE_S * FS) as usize + 4 * BLOCK;
    for sw in [40usize, 160] {
        let excess = click_excess_via_dry(&y, &dry, sw * BLOCK, 30 * BLOCK, fade, window);
        assert!(
            excess <= 0.0,
            "{}: click at the switch (block {sw}): step exceeds the bound by {excess}",
            spec.token
        );
    }
}

/// [`click_excess`] for a switch that passes through `dry` (the insert's input) between the two
/// steady states, as a rack type switch on an insert does: the bound takes the largest step of
/// the steady windows and of `dry` over the switch window, plus the slope of the steeper of the two
/// crossfades (before -> dry, dry -> after), plus [`CLICK`]. Before X041l every type had a
/// pass-through stub partner, so the dry passage was never louder than both sides; switching
/// from a wet-only reverb to a mostly-wet combination it is (X041g). `<= 0`: no click.
pub fn click_excess_via_dry(
    y: &[f32],
    dry: &[f32],
    at: usize,
    steady: usize,
    fade: usize,
    window: usize,
) -> f32 {
    let step = |s: &[f32], a: usize, b: usize| {
        let b = b.min(s.len());
        (a.max(1)..b)
            .map(|i| (s[i] - s[i - 1]).abs())
            .fold(0.0f32, f32::max)
    };
    let peak = |s: &[f32], a: usize, b: usize| {
        s[a.min(s.len())..b.min(s.len())]
            .iter()
            .fold(0.0f32, |m, v| m.max(v.abs()))
    };
    let end = at + window;
    let (b0, b1) = (at.saturating_sub(steady), at);
    let (a0, a1) = (end, end + steady);
    let steps = step(y, b0, b1).max(step(y, a0, a1)).max(step(dry, at, end));
    let pd = peak(dry, at, end);
    let slope = (peak(y, b0, b1).max(peak(y, a0, a1)) + pd) / fade as f32;
    step(y, at, end) - (steps + slope + CLICK)
}

/// How far the largest sample-to-sample step of `y` in the `window` samples after `at` exceeds
/// the click bound: the largest step of the `steady` samples before `at` and of the `steady`
/// samples after the window, plus the slope of a linear crossfade of `fade` samples between them
/// (sum of both windows' peaks over `fade`), plus [`CLICK`]. `<= 0`: no click.
pub fn click_excess(y: &[f32], at: usize, steady: usize, fade: usize, window: usize) -> f32 {
    let step = |a: usize, b: usize| {
        let b = b.min(y.len());
        (a.max(1)..b)
            .map(|i| (y[i] - y[i - 1]).abs())
            .fold(0.0f32, f32::max)
    };
    let peak = |a: usize, b: usize| {
        y[a..b.min(y.len())]
            .iter()
            .fold(0.0f32, |m, v| m.max(v.abs()))
    };
    let end = at + window;
    let (b0, b1) = (at.saturating_sub(steady), at);
    let (a0, a1) = (end, end + steady);
    let bound =
        step(b0, b1).max(step(a0, a1)) + (peak(b0, b1) + peak(a0, a1)) / fade as f32 + CLICK;
    step(at, end) - bound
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

#[cfg(test)]
mod tests {
    //! The harness must fail broken models (each check against a deliberately broken one).
    use super::*;
    use crate::fx::ParamBank;

    #[derive(Clone, Copy, PartialEq)]
    enum Bug {
        None,
        Quantise,
        Dc,
        Gain,
        Crosstalk,
        Alloc,
    }

    struct Broken(ParamBank, Bug);
    impl FxModel for Broken {
        fn load_defaults(&mut self) {
            self.0.load_defaults();
        }
        fn set_param(&mut self, pos: u16, v: f32) {
            let v = if self.1 == Bug::Quantise {
                v.round()
            } else {
                v
            };
            self.0.set(pos, v);
        }
        fn param(&self, pos: u16) -> Option<f32> {
            self.0.param(pos)
        }
        fn commit(&mut self) {}
        fn reset(&mut self) {}
        fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
            match self.1 {
                Bug::Dc => l.iter_mut().for_each(|x| *x += 1e-3),
                Bug::Gain => l.iter_mut().for_each(|x| *x *= 1.0001),
                Bug::Crosstalk => {
                    for (a, b) in l.iter_mut().zip(r.iter()) {
                        *a += 0.01 * b;
                    }
                }
                Bug::Alloc => {
                    std::hint::black_box(vec![0.0f32; 4]);
                }
                Bug::None | Bug::Quantise => {}
            }
        }
    }

    fn spec() -> &'static TypeSpec {
        TypeSpec::by_token("GEQ2").unwrap() // dual, float positions with half steps
    }

    fn make(bug: Bug) -> impl Fn() -> Box<dyn FxModel> {
        move || Box::new(Broken(ParamBank::new(spec()), bug)) as Box<dyn FxModel>
    }

    fn fails(f: impl FnOnce() + std::panic::UnwindSafe) -> bool {
        std::panic::catch_unwind(f).is_err()
    }

    #[test]
    fn checks_catch_broken_models() {
        let s = spec();
        param_round_trip_model(s, &make(Bug::None));
        assert!(fails(|| param_round_trip_model(
            spec(),
            &make(Bug::Quantise)
        )));
        silence_and_fuzz_model(s, &make(Bug::None));
        assert!(fails(|| silence_and_fuzz_model(spec(), &make(Bug::Dc))));
        dry_at_neutral_model(s, &make(Bug::None), &[]);
        assert!(fails(|| dry_at_neutral_model(
            spec(),
            &make(Bug::Gain),
            &[]
        )));
        dual_independence_model(s, &make(Bug::None));
        assert!(fails(|| dual_independence_model(
            spec(),
            &make(Bug::Crosstalk)
        )));
        // allocation counting needs the counting allocator (installed in tests/fx_harness.rs)
        assert!(cpu_us_per_block_model(&make(Bug::Alloc), 10) >= 0.0);
    }

    #[test]
    fn click_metric_flags_steps_not_fades() {
        let fade = 240;
        let sine =
            |i: usize| 0.25 * (2.0 * std::f32::consts::PI * 100.0 * i as f32 / 48_000.0).sin();
        let n = 20_000;
        let at = 8_000;
        // a linear crossfade between the sine and half of it: no click
        let y: Vec<f32> = (0..n)
            .map(|i| {
                let w = ((i as f32 - at as f32) / fade as f32).clamp(0.0, 1.0);
                sine(i) * (1.0 - 0.5 * w)
            })
            .collect();
        assert!(click_excess(&y, at, 1920, fade, 4 * fade) <= 0.0);
        // a hard switch to half: a click of ~0.06 at the zero-crossing-free point
        let mut z: Vec<f32> = (0..n).map(sine).collect();
        let at2 = 8_120; // near a sine peak
        z[at2 + 10..].iter_mut().for_each(|v| *v *= 0.5);
        assert!(click_excess(&z, at2, 1920, fade, 4 * fade) > 0.0);
        // through dry: silence -> fade to dry -> fade to a quarter of it is no click, a hard cut
        // from dry to the quarter still is
        let dry: Vec<f32> = (0..n).map(sine).collect();
        let w = |i: usize, a: usize| ((i as f32 - a as f32) / fade as f32).clamp(0.0, 1.0);
        let y: Vec<f32> = (0..n)
            .map(|i| {
                let up = w(i, at);
                let down = w(i, at + 2 * fade);
                sine(i) * up * (1.0 - 0.75 * down)
            })
            .collect();
        assert!(
            click_excess(&y, at, 1920, fade, 4 * fade) > 0.0,
            "dry louder than both"
        );
        assert!(click_excess_via_dry(&y, &dry, at, 1920, fade, 4 * fade) <= 0.0);
        let mut h = y.clone();
        h[at2 + 10..]
            .iter_mut()
            .zip(&dry[at2 + 10..])
            .for_each(|(v, d)| *v = 0.25 * d);
        h[at..at2 + 10].copy_from_slice(&dry[at..at2 + 10]);
        assert!(click_excess_via_dry(&h, &dry, at, 1920, fade, 4 * fade) > 0.0);
    }
}
