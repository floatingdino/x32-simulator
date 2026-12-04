//! Side-chain keys shared by the gate (X032) and the dynamics (X034): the `keysrc` routing bank
//! ([`KeyBank`], [`KeyOut`], [`KeyIn`]) and the X32 key filter ([`KeyFilter`], `.../filter
//! {on type f}`).
//!
//! Adapted from wing-simulator wing-engine `mix/keys.rs` and wing-blocks `sidechain.rs` @ 957b406.
//!
//! # `keysrc` (`/ch/xx/gate`, `/ch/xx/dyn`, `/bus/xx/dyn`)
//!
//! One int `0..=64`: `0` = OFF (the strip keys itself), `1..=32` In01-32, `33..=38` Aux1-6,
//! `39/40` USB L/R, `41..=48` Fx1L..Fx4R, `49..=64` Bus01-16 (models.md §3). These are exactly
//! the engine's 48 input strips in [`x32_engine::topology::StripRef::input_index`] order (ch 1-32,
//! aux in 1-8 with USB = aux in 7/8, FX returns 1L..4R) followed by the 16 mix busses, so source
//! index = `keysrc - 1` ([`source_index`]).
//!
//! **Tap \[I]**: a source publishes what its Input slot outputs ([`crate::input::InputBlock`] calls
//! [`KeyOut::publish`]): `IN/LC` on input strips (after headamp/trim, polarity, delay and low
//! cut), the send sum (pre-processing) on busses. X32 documentation only says "key source"; which
//! tap the console uses (e.g. bus post-fader) is a hardware check (proposed follow-up).
//!
//! # Bank
//!
//! The routing lives in a shared bank instead of graph edges, so the graph stays static while the
//! user re-points keys at any time, and keys may form cycles (ch 1 keyed by ch 2 and vice versa,
//! a channel keyed by a bus it feeds):
//!
//! * **One block late.** A consumer reads what its source published in the *previous* cycle,
//!   whatever order the scheduler runs the two strips in, so an external key is exactly one
//!   engine block (64 samples = 1.33 ms at 48 kHz) late. A self key (`keysrc` 0) has no latency.
//! * **Double buffered** by cycle parity: writers fill half `cycle & 1`, readers read half
//!   `(cycle - 1) & 1`. Strips of one level run concurrently but never touch the same half; the
//!   engine's level barrier orders cycles. Samples are `AtomicU32` bits (relaxed loads/stores),
//!   so the bank is safe Rust and RT-safe (no locks, no allocation).
//! * **Demand driven.** A source writes only while at least one consumer holds it
//!   ([`KeyIn::route`] keeps reference counts, changed between cycles on the RT thread); unused
//!   sources cost one relaxed load per block.
//!
//! # Key filter (X007, `CenvCurve::setCoeffs`, `data/reference-curves/keyfilter.json`)
//!
//! `type` LC6 / HC6 = 1st-order high/low-pass, LC12 / HC12 = 2nd-order Butterworth, `1.0`..`10.0` =
//! band-pass with 0 dB peak and that Q, `(s/Q)/(s^2 + s/Q + 1)`. Bilinear, prewarped at `f`
//! (X32-Edit designs the same prototypes at 96 kHz for display; we design at the engine rate).
//! `on` OFF passes the key unfiltered.

use std::sync::atomic::{AtomicU16, AtomicU32, Ordering::Relaxed};
use std::sync::Arc;

use x32_dsp::{BiquadF64, Coeffs};
use x32_engine::topology::{StripRef, BUSES, INPUT_STRIPS};

/// Number of key sources (`keysrc` 1..=64).
pub const KEY_SOURCES: usize = INPUT_STRIPS + BUSES;

/// Bank source index of a strip (inputs 0..48, busses 48..64), `None` if it cannot be a key.
pub fn source_index(s: StripRef) -> Option<usize> {
    match s {
        StripRef::Bus(b) if (b as usize) < BUSES => Some(INPUT_STRIPS + b as usize),
        s => s.input_index(),
    }
}

/// Bank source index of a `keysrc` value (`0` = self / OFF and out-of-range values -> `None`).
pub fn keysrc_index(keysrc: i32) -> Option<usize> {
    (1..=KEY_SOURCES as i32)
        .contains(&keysrc)
        .then(|| keysrc as usize - 1)
}

struct Shared {
    block: usize,
    /// `[source][parity][block]` sample bits.
    data: Box<[AtomicU32]>,
    /// Consumers per source.
    demand: Box<[AtomicU16]>,
}

/// Shared key storage of every key source (see the module docs). Clone = another handle.
#[derive(Clone)]
pub struct KeyBank(Arc<Shared>);

impl KeyBank {
    /// Storage for blocks of up to `block` samples (allocates; control thread).
    pub fn new(block: usize) -> Self {
        let block = block.max(1);
        Self(Arc::new(Shared {
            block,
            data: (0..KEY_SOURCES * 2 * block)
                .map(|_| AtomicU32::new(0))
                .collect(),
            demand: (0..KEY_SOURCES).map(|_| AtomicU16::new(0)).collect(),
        }))
    }

    /// Samples per stored block.
    pub fn block_size(&self) -> usize {
        self.0.block
    }

    #[inline]
    fn at(&self, src: usize, parity: u64) -> usize {
        (src * 2 + (parity & 1) as usize) * self.0.block
    }

    /// Whether any consumer holds source `src`. RT-safe.
    #[inline]
    pub fn wanted(&self, src: usize) -> bool {
        self.0.demand.get(src).is_some_and(|d| d.load(Relaxed) != 0)
    }

    /// Number of consumers of `src` (tests, diagnostics).
    pub fn demand(&self, src: usize) -> u16 {
        self.0.demand.get(src).map_or(0, |d| d.load(Relaxed))
    }

    /// A consumer starts reading `src` (between cycles). The first consumer clears the source's
    /// storage so it never reads stale samples. RT-safe.
    fn acquire(&self, src: usize) {
        let Some(d) = self.0.demand.get(src) else {
            return;
        };
        if d.fetch_add(1, Relaxed) == 0 {
            let s = self.at(src, 0);
            for v in &self.0.data[s..s + 2 * self.0.block] {
                v.store(0, Relaxed);
            }
        }
    }

    fn release(&self, src: usize) {
        if let Some(d) = self.0.demand.get(src) {
            // saturating decrement (a CAS loop: `fetch_update` is deprecated in favour of
            // `try_update`, which older stable toolchains lack)
            let mut n = d.load(Relaxed);
            while n > 0 {
                match d.compare_exchange_weak(n, n - 1, Relaxed, Relaxed) {
                    Ok(_) => break,
                    Err(cur) => n = cur,
                }
            }
        }
    }

    /// Store `x` as source `src`'s key for `cycle` (only if wanted). RT-safe.
    #[inline]
    pub fn write(&self, src: usize, cycle: u64, x: &[f32]) {
        if src >= KEY_SOURCES || !self.wanted(src) {
            return;
        }
        let s = self.at(src, cycle);
        let n = x.len().min(self.0.block);
        for (d, &v) in self.0.data[s..s + n].iter().zip(x) {
            d.store(v.to_bits(), Relaxed);
        }
    }

    /// Read source `src`'s key published in cycle `cycle - 1` into `out` (zeros past the stored
    /// block). RT-safe.
    #[inline]
    pub fn read(&self, src: usize, cycle: u64, out: &mut [f32]) {
        if src >= KEY_SOURCES {
            out.fill(0.0);
            return;
        }
        let s = self.at(src, cycle.wrapping_sub(1));
        let n = out.len().min(self.0.block);
        for (o, d) in out[..n].iter_mut().zip(&self.0.data[s..s + n]) {
            *o = f32::from_bits(d.load(Relaxed));
        }
        out[n..].fill(0.0);
    }
}

/// A key source's publishing handle (held by the source strip's Input slot block).
#[derive(Clone)]
pub struct KeyOut {
    bank: KeyBank,
    src: usize,
}

impl KeyOut {
    /// Publish as source index `src` ([`source_index`]).
    pub fn new(bank: KeyBank, src: usize) -> Self {
        Self { bank, src }
    }

    /// Source index.
    pub fn source(&self) -> usize {
        self.src
    }

    /// Publish this cycle's key block (no-op while no consumer holds the source). RT-safe.
    #[inline]
    pub fn publish(&self, cycle: u64, x: &[f32]) {
        self.bank.write(self.src, cycle, x);
    }
}

/// A key consumer's handle (gate / dynamics slot): the currently routed source, if any.
pub struct KeyIn {
    bank: KeyBank,
    src: Option<usize>,
}

impl KeyIn {
    /// Unrouted (self key).
    pub fn new(bank: KeyBank) -> Self {
        Self { bank, src: None }
    }

    /// Route to bank source `src` (`None` = self). Updates the bank's demand counts; RT-safe.
    pub fn route(&mut self, src: Option<usize>) {
        let src = src.filter(|&s| s < KEY_SOURCES);
        if src == self.src {
            return;
        }
        if let Some(old) = self.src {
            self.bank.release(old);
        }
        if let Some(new) = src {
            self.bank.acquire(new);
        }
        self.src = src;
    }

    /// Routed source.
    pub fn source(&self) -> Option<usize> {
        self.src
    }

    /// Read the routed source's previous-cycle key into `out`; false (and `out` untouched) when
    /// unrouted. RT-safe.
    #[inline]
    pub fn read(&self, cycle: u64, out: &mut [f32]) -> bool {
        match self.src {
            Some(s) => {
                self.bank.read(s, cycle, out);
                true
            }
            None => false,
        }
    }
}

impl Drop for KeyIn {
    fn drop(&mut self) {
        if let Some(s) = self.src.take() {
            self.bank.release(s);
        }
    }
}

/// Key filter `type` (enum index order of the schema: `LC6 LC12 HC6 HC12 1.0 2.0 3.0 5.0 10.0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum KeyFilterType {
    /// 1st-order high-pass.
    Lc6,
    /// 2nd-order Butterworth high-pass.
    Lc12,
    /// 1st-order low-pass.
    Hc6,
    /// 2nd-order Butterworth low-pass.
    Hc12,
    /// Band-pass, 0 dB peak, Q 1.
    Bp1,
    /// Band-pass Q 2.
    Bp2,
    /// Band-pass Q 3 (X32 scene default `/ch/xx/gate/filter OFF 3.0 ...`).
    #[default]
    Bp3,
    /// Band-pass Q 5.
    Bp5,
    /// Band-pass Q 10.
    Bp10,
}

impl KeyFilterType {
    /// All types in enum index order.
    pub const ALL: [KeyFilterType; 9] = [
        Self::Lc6,
        Self::Lc12,
        Self::Hc6,
        Self::Hc12,
        Self::Bp1,
        Self::Bp2,
        Self::Bp3,
        Self::Bp5,
        Self::Bp10,
    ];

    /// From the schema enum index (out of range -> `None`).
    pub fn from_index(i: u32) -> Option<Self> {
        Self::ALL.get(i as usize).copied()
    }

    /// The `.scn` token.
    pub fn token(self) -> &'static str {
        [
            "LC6", "LC12", "HC6", "HC12", "1.0", "2.0", "3.0", "5.0", "10.0",
        ][self as usize]
    }

    /// Band-pass Q (`None` for the cuts).
    pub fn q(self) -> Option<f64> {
        match self {
            Self::Bp1 => Some(1.0),
            Self::Bp2 => Some(2.0),
            Self::Bp3 => Some(3.0),
            Self::Bp5 => Some(5.0),
            Self::Bp10 => Some(10.0),
            _ => None,
        }
    }

    /// The single biquad section at `fs` (bilinear, prewarped at `f`).
    pub fn coeffs(self, f: f64, fs: f64) -> Coeffs {
        let f = f.clamp(20.0, 20_000.0).min(fs * 0.49);
        match self {
            Self::Lc6 => Coeffs::highpass1(fs, f),
            Self::Lc12 => Coeffs::highpass(fs, f, core::f64::consts::FRAC_1_SQRT_2),
            Self::Hc6 => Coeffs::lowpass1(fs, f),
            Self::Hc12 => Coeffs::lowpass(fs, f, core::f64::consts::FRAC_1_SQRT_2),
            bp => Coeffs::bandpass(fs, f, bp.q().unwrap_or(1.0)),
        }
    }
}

/// Mono key filter (one f64 biquad on the detector input). Coefficient changes are block-rate and
/// keep the state (the key path is never heard except on key solo).
#[derive(Clone, Copy, Debug)]
pub struct KeyFilter {
    on: bool,
    kind: KeyFilterType,
    freq: f32,
    fs: f64,
    f: BiquadF64,
}

impl KeyFilter {
    /// Off, type 3.0 at 1 kHz (scene defaults) for `fs`.
    pub fn new(fs: f64) -> Self {
        let mut k = Self {
            on: false,
            kind: KeyFilterType::default(),
            freq: 1000.0,
            fs,
            f: BiquadF64::default(),
        };
        k.update();
        k
    }

    fn update(&mut self) {
        self.f
            .set_coeffs(self.kind.coeffs(self.freq as f64, self.fs));
    }

    /// `filter/on`.
    pub fn set_on(&mut self, on: bool) {
        if on && !self.on {
            self.f.reset();
        }
        self.on = on;
    }

    /// `filter/type`.
    pub fn set_type(&mut self, t: KeyFilterType) {
        if t != self.kind {
            self.kind = t;
            self.update();
        }
    }

    /// `filter/f` (20..20000 Hz).
    pub fn set_freq(&mut self, f: f32) {
        if f.is_finite() && f != self.freq {
            self.freq = f.clamp(20.0, 20_000.0);
            self.update();
        }
    }

    pub fn is_on(&self) -> bool {
        self.on
    }

    pub fn kind(&self) -> KeyFilterType {
        self.kind
    }

    pub fn freq(&self) -> f32 {
        self.freq
    }

    /// Current section (for response checks).
    pub fn coeffs(&self) -> Coeffs {
        self.kind.coeffs(self.freq as f64, self.fs)
    }

    /// Filter `buf` in place (pass-through when off).
    #[inline]
    pub fn process(&mut self, buf: &mut [f32]) {
        if self.on {
            self.f.process_block(buf);
            self.f.flush_denormals();
        }
    }

    pub fn reset(&mut self) {
        self.f.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keysrc_maps_to_strip_order() {
        assert_eq!(keysrc_index(0), None);
        assert_eq!(keysrc_index(65), None);
        assert_eq!(keysrc_index(-1), None);
        assert_eq!(keysrc_index(1), source_index(StripRef::Ch(0)));
        assert_eq!(keysrc_index(32), source_index(StripRef::Ch(31)));
        assert_eq!(keysrc_index(33), source_index(StripRef::AuxIn(0))); // Aux1
        assert_eq!(keysrc_index(39), source_index(StripRef::AuxIn(6))); // USB L
        assert_eq!(keysrc_index(41), source_index(StripRef::FxRtn(0))); // Fx1L
        assert_eq!(keysrc_index(48), source_index(StripRef::FxRtn(7))); // Fx4R
        assert_eq!(keysrc_index(49), source_index(StripRef::Bus(0)));
        assert_eq!(keysrc_index(64), source_index(StripRef::Bus(15)));
        assert_eq!(source_index(StripRef::Main), None);
        assert_eq!(source_index(StripRef::Mtx(0)), None);
    }

    #[test]
    fn bank_is_one_block_late_and_demand_driven() {
        let bank = KeyBank::new(4);
        let out = KeyOut::new(bank.clone(), 5);
        let mut a = KeyIn::new(bank.clone());
        let mut buf = [9.0f32; 4];
        assert!(!a.read(1, &mut buf));
        // Not wanted yet: nothing stored.
        out.publish(1, &[1.0; 4]);
        a.route(Some(5));
        assert_eq!(bank.demand(5), 1);
        assert!(a.read(2, &mut buf));
        assert_eq!(buf, [0.0; 4], "cleared on first acquire");
        out.publish(2, &[1.0, 2.0, 3.0, 4.0]);
        a.read(2, &mut buf);
        assert_eq!(buf, [0.0; 4], "same cycle reads the previous half");
        a.read(3, &mut buf);
        assert_eq!(buf, [1.0, 2.0, 3.0, 4.0]);
        // Longer reader: zero padded.
        let mut long = [7.0f32; 6];
        a.read(3, &mut long);
        assert_eq!(long, [1.0, 2.0, 3.0, 4.0, 0.0, 0.0]);
        let mut b = KeyIn::new(bank.clone());
        b.route(Some(5));
        assert_eq!(bank.demand(5), 2);
        b.route(None);
        a.route(Some(70)); // out of range = self
        assert_eq!(bank.demand(5), 0);
        assert!(!bank.wanted(5));
        let mut c = KeyIn::new(bank.clone());
        c.route(Some(1));
        drop(c);
        assert_eq!(bank.demand(1), 0);
    }

    #[test]
    fn key_filter_shapes() {
        let fs = 48_000.0;
        let db = |t: KeyFilterType, f: f64| t.coeffs(1000.0, fs).magnitude_db(fs, f);
        for t in [
            KeyFilterType::Lc6,
            KeyFilterType::Lc12,
            KeyFilterType::Hc6,
            KeyFilterType::Hc12,
        ] {
            assert!((db(t, 1000.0) + 3.0103).abs() < 1e-3, "{t:?}");
        }
        assert!((db(KeyFilterType::Lc6, 125.0) + 18.2).abs() < 0.1);
        assert!((db(KeyFilterType::Lc12, 125.0) + 36.1).abs() < 0.1);
        for t in &KeyFilterType::ALL[4..] {
            assert!(db(*t, 1000.0).abs() < 1e-9, "{t:?} 0 dB peak");
            assert_eq!(KeyFilterType::from_index(*t as u32), Some(*t));
        }
        // Q 10 one octave away (X007 sanity value -23.5 dB at 96 kHz).
        assert!((db(KeyFilterType::Bp10, 2000.0) + 23.5).abs() < 0.2);
        assert_eq!(KeyFilterType::from_index(9), None);
        assert_eq!(KeyFilterType::Bp10.token(), "10.0");
        let mut k = KeyFilter::new(fs);
        let mut x = [1.0f32; 8];
        k.process(&mut x);
        assert_eq!(x, [1.0; 8], "off passes");
        k.set_on(true);
        k.set_type(KeyFilterType::Lc12);
        k.process(&mut x);
        assert!(x[7] < 0.9, "DC is cut");
    }
}
