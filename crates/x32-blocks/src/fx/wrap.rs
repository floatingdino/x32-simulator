//! Generic two-half wrappers: [`Dual`] (two independent mono processors, A on the left input /
//! output and B on the right, each with its own parameter half) and [`MidSide`] (one processor on
//! the mid signal, one on the side, e.g. `FAC1M`). A [`HalfMap`] routes the type's positions to the
//! halves (contiguous A-then-B for most dual types, a table for interleaved ones like `DES2` or for
//! shared switches like `FAC1M`'s `On`).
//!
//! In the rack a dual type is not run through [`Dual`]: its two halves are separate instances so
//! each can be inserted on a different strip ([`crate::fx::rack`]); [`Dual`] is the same thing as
//! one stereo model for standalone use (harness, offline renders) and both share [`HalfMap`].

use super::{FxModel, TypeSpec};

/// Where a type's parameter position goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// Half A (left / mid) at this position.
    A(u16),
    /// Half B (right / side) at this position.
    B(u16),
    /// Both halves at this position (a shared switch).
    Both(u16),
    /// Not used.
    None,
}

/// Position routing of a two-half type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HalfMap {
    /// Positions `0..n` are half A's `0..n`, `n..2n` half B's `0..n` (GEQ2, SUB, FAC2, ...).
    Split(u16),
    /// Explicit route per position.
    Table(&'static [Route]),
}

impl HalfMap {
    /// Route of position `pos`.
    #[inline]
    pub fn route(&self, pos: u16) -> Route {
        match *self {
            HalfMap::Split(n) if pos < n => Route::A(pos),
            HalfMap::Split(n) if pos < 2 * n => Route::B(pos - n),
            HalfMap::Split(_) => Route::None,
            HalfMap::Table(t) => t.get(pos as usize).copied().unwrap_or(Route::None),
        }
    }

    /// Number of type positions.
    pub fn len(&self) -> usize {
        match *self {
            HalfMap::Split(n) => 2 * n as usize,
            HalfMap::Table(t) => t.len(),
        }
    }

    /// True if no position is routed.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Stage type position `pos` into the halves. RT-safe.
    #[inline]
    pub fn set(&self, a: &mut dyn FxModel, b: &mut dyn FxModel, pos: u16, v: f32) {
        match self.route(pos) {
            Route::A(p) => a.set_param(p, v),
            Route::B(p) => b.set_param(p, v),
            Route::Both(p) => {
                a.set_param(p, v);
                b.set_param(p, v);
            }
            Route::None => {}
        }
    }

    /// Staged value of type position `pos`.
    pub fn get(&self, a: &dyn FxModel, b: &dyn FxModel, pos: u16) -> Option<f32> {
        match self.route(pos) {
            Route::A(p) | Route::Both(p) => a.param(p),
            Route::B(p) => b.param(p),
            Route::None => None,
        }
    }

    /// Load both halves' defaults, then the type's own defaults through the map (the halves'
    /// defaults may differ from the dual type's). RT-safe.
    pub fn load_defaults(&self, spec: &TypeSpec, a: &mut dyn FxModel, b: &mut dyn FxModel) {
        a.load_defaults();
        b.load_defaults();
        for (pos, p) in spec.params.iter().enumerate() {
            self.set(a, b, pos as u16, p.default);
        }
    }
}

/// Two independent halves as one stereo model: left -> A, right -> B.
pub struct Dual {
    halves: [Box<dyn FxModel>; 2],
    map: HalfMap,
    spec: &'static TypeSpec,
}

impl Dual {
    /// Halves `a` and `b` of type `spec`, positions routed by `map`. Loads the type defaults.
    pub fn new(
        spec: &'static TypeSpec,
        a: Box<dyn FxModel>,
        b: Box<dyn FxModel>,
        map: HalfMap,
    ) -> Self {
        let mut d = Self {
            halves: [a, b],
            map,
            spec,
        };
        d.load_defaults();
        d.commit();
        d
    }

    /// Half `h` (0 = A, 1 = B).
    pub fn half(&self, h: usize) -> &dyn FxModel {
        &*self.halves[h]
    }
}

impl FxModel for Dual {
    fn load_defaults(&mut self) {
        let [a, b] = &mut self.halves;
        self.map.load_defaults(self.spec, &mut **a, &mut **b);
    }
    fn set_param(&mut self, pos: u16, value: f32) {
        let [a, b] = &mut self.halves;
        self.map.set(&mut **a, &mut **b, pos, value);
    }
    fn param(&self, pos: u16) -> Option<f32> {
        self.map.get(&*self.halves[0], &*self.halves[1], pos)
    }
    fn commit(&mut self) {
        self.halves.iter_mut().for_each(|h| h.commit());
    }
    fn reset(&mut self) {
        self.halves.iter_mut().for_each(|h| h.reset());
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        self.halves[0].process_mono(l);
        self.halves[1].process_mono(r);
    }
    fn latency(&self) -> usize {
        self.halves[0].latency().max(self.halves[1].latency())
    }
    fn max_latency(&self) -> usize {
        self.halves[0]
            .max_latency()
            .max(self.halves[1].max_latency())
    }
    fn gain_reduction_db(&self) -> f32 {
        self.halves[0]
            .gain_reduction_db()
            .max(self.halves[1].gain_reduction_db())
    }
    fn meter_words(&self, out: &mut [f32]) -> usize {
        dual_meter_words(&*self.halves[0], &*self.halves[1], out)
    }
    fn is_stub(&self) -> bool {
        self.halves[0].is_stub() && self.halves[1].is_stub()
    }
}

/// Meter words of a dual type from its halves: each half's first words go to its half of each
/// bank (`/meters/10` words 0-1 = A, 2-3 = B; `/meters/14` 0-4 = A, 5-9 = B) [L: the per-type
/// layouts are an open question, protocol.md 12.6]. RT-safe.
pub fn dual_meter_words(a: &dyn FxModel, b: &dyn FxModel, out: &mut [f32]) -> usize {
    use x32_engine::meters::{FX10_WORDS, FX14_WORDS};
    let mut wa = [0.0f32; super::METER_WORDS];
    let mut wb = [0.0f32; super::METER_WORDS];
    let na = a.meter_words(&mut wa);
    let nb = b.meter_words(&mut wb);
    if na == 0 && nb == 0 {
        return 0;
    }
    let (h10, h14) = (FX10_WORDS / 2, FX14_WORDS / 2);
    let n = out.len().min(super::METER_WORDS);
    for (i, o) in out[..n].iter_mut().enumerate() {
        *o = if i < FX10_WORDS {
            if i < h10 {
                wa[i]
            } else {
                wb[i - h10]
            }
        } else {
            let j = i - FX10_WORDS;
            if j < h14 {
                wa[FX10_WORDS + j]
            } else {
                wb[FX10_WORDS + j - h14]
            }
        };
    }
    n
}

/// Mid/side wrapper: `M = (L + R) / 2`, `S = (L - R) / 2` -> half A on M, half B on S ->
/// `L = M + S`, `R = M - S` (identity when both halves pass through).
pub struct MidSide {
    halves: [Box<dyn FxModel>; 2],
    map: HalfMap,
    spec: &'static TypeSpec,
}

impl MidSide {
    /// Mid processor `m`, side processor `s`, positions routed by `map`. Loads the type defaults.
    pub fn new(
        spec: &'static TypeSpec,
        m: Box<dyn FxModel>,
        s: Box<dyn FxModel>,
        map: HalfMap,
    ) -> Self {
        let mut w = Self {
            halves: [m, s],
            map,
            spec,
        };
        w.load_defaults();
        w.commit();
        w
    }
}

impl FxModel for MidSide {
    fn load_defaults(&mut self) {
        let [a, b] = &mut self.halves;
        self.map.load_defaults(self.spec, &mut **a, &mut **b);
    }
    fn set_param(&mut self, pos: u16, value: f32) {
        let [a, b] = &mut self.halves;
        self.map.set(&mut **a, &mut **b, pos, value);
    }
    fn param(&self, pos: u16) -> Option<f32> {
        self.map.get(&*self.halves[0], &*self.halves[1], pos)
    }
    fn commit(&mut self) {
        self.halves.iter_mut().for_each(|h| h.commit());
    }
    fn reset(&mut self) {
        self.halves.iter_mut().for_each(|h| h.reset());
    }
    fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        // encode in place: l = M, r = S
        for (a, b) in l.iter_mut().zip(r.iter_mut()) {
            let (m, s) = (0.5 * (*a + *b), 0.5 * (*a - *b));
            *a = m;
            *b = s;
        }
        self.halves[0].process_mono(l);
        self.halves[1].process_mono(r);
        for (a, b) in l.iter_mut().zip(r.iter_mut()) {
            let (m, s) = (*a, *b);
            *a = m + s;
            *b = m - s;
        }
    }
    fn latency(&self) -> usize {
        self.halves[0].latency().max(self.halves[1].latency())
    }
    fn max_latency(&self) -> usize {
        self.halves[0]
            .max_latency()
            .max(self.halves[1].max_latency())
    }
    fn gain_reduction_db(&self) -> f32 {
        self.halves[0]
            .gain_reduction_db()
            .max(self.halves[1].gain_reduction_db())
    }
    fn meter_words(&self, out: &mut [f32]) -> usize {
        dual_meter_words(&*self.halves[0], &*self.halves[1], out)
    }
    fn is_stub(&self) -> bool {
        self.halves[0].is_stub() && self.halves[1].is_stub()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fx::{ParamBank, StubModel};

    /// Mono gain half: position 0 = gain (linear), 1 = on.
    struct Gain(ParamBank, f32);
    impl FxModel for Gain {
        fn load_defaults(&mut self) {
            self.0.load_defaults();
        }
        fn set_param(&mut self, pos: u16, v: f32) {
            self.0.set(pos, v);
        }
        fn param(&self, pos: u16) -> Option<f32> {
            self.0.param(pos)
        }
        fn commit(&mut self) {
            self.0.take_dirty();
            self.1 = if self.0.on(1) { self.0.get(0) } else { 1.0 };
        }
        fn reset(&mut self) {}
        fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
            l.iter_mut().chain(r.iter_mut()).for_each(|x| *x *= self.1);
        }
        fn gain_reduction_db(&self) -> f32 {
            self.1
        }
    }
    fn gain() -> Box<dyn FxModel> {
        Box::new(Gain(ParamBank::from_defaults([1.0, 1.0]), 1.0))
    }

    #[test]
    fn split_and_table_routes() {
        let m = HalfMap::Split(5);
        assert_eq!(m.route(0), Route::A(0));
        assert_eq!(m.route(7), Route::B(2));
        assert_eq!(m.route(10), Route::None);
        assert_eq!(m.len(), 10);
        // DES2: LowA HighA LowB HighB MaleA MaleB
        const DES2: [Route; 6] = [
            Route::A(0),
            Route::A(1),
            Route::B(0),
            Route::B(1),
            Route::A(4),
            Route::B(4),
        ];
        let t = HalfMap::Table(&DES2);
        assert_eq!(t.route(3), Route::B(1));
        assert_eq!(t.route(6), Route::None);
    }

    #[test]
    fn dual_halves_are_independent() {
        let spec = TypeSpec::by_token("SUB").unwrap(); // 5 + 5 positions
        let mut d = Dual::new(spec, gain(), gain(), HalfMap::Split(2));
        d.set_param(0, 2.0); // A gain
        d.set_param(2, 3.0); // B gain
        d.set_param(3, 1.0); // B on
        d.set_param(1, 1.0); // A on
        d.commit();
        assert_eq!(d.param(2), Some(3.0));
        let (mut l, mut r) = ([1.0f32; 4], [1.0f32; 4]);
        d.process(&mut l, &mut r);
        assert_eq!((l[0], r[0]), (2.0, 3.0));
        assert_eq!(d.gain_reduction_db(), 3.0);
        let (mut l, mut r) = ([1.0f32; 4], [0.0f32; 4]);
        d.process(&mut l, &mut r);
        assert_eq!(r, [0.0; 4], "B never sees A's input");
    }

    #[test]
    fn mid_side_round_trips_and_routes_both() {
        let spec = TypeSpec::by_token("FAC1M").unwrap();
        const MAP: [Route; 3] = [Route::Both(1), Route::A(0), Route::B(0)];
        let mut w = MidSide::new(spec, gain(), gain(), HalfMap::Table(&MAP));
        let (mut l, mut r) = ([0.75f32; 4], [0.25f32; 4]);
        // stub-like defaults: on (pos 0 of the type) = spec default ON
        w.set_param(1, 1.0); // M gain 1
        w.set_param(2, 1.0); // S gain 1
        w.commit();
        w.process(&mut l, &mut r);
        assert_eq!((l[0], r[0]), (0.75, 0.25));
        w.set_param(2, 0.0); // kill the side: L = R = M
        w.commit();
        let (mut l, mut r) = ([0.75f32; 4], [0.25f32; 4]);
        w.process(&mut l, &mut r);
        assert_eq!((l[0], r[0]), (0.5, 0.5));
        let stub = Dual::new(
            TypeSpec::by_token("GEQ2").unwrap(),
            Box::new(StubModel::half(27)),
            Box::new(StubModel::half(27)),
            HalfMap::Split(32),
        );
        assert!(stub.is_stub());
    }
}
