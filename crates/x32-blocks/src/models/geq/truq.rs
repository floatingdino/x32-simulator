//! TruEQ (`TEQ` / `TEQ2`) band-interaction solver and its off-RT plumbing.
//!
//! **What TruEQ does** (public sources, no X32 measurement in hand): the summed response of the 31
//! sections follows the fader positions, i.e. the interaction between neighbouring bands is
//! compensated (Behringer's "TruEQ" / WING "True Curve"; D. Brashler, "Behringer WING True Curve
//! vs Graphic EQ", 2025, Smaart measurements of WING: a 5-band +9 dB plateau measures ~+15 dB at
//! 1 kHz in STD and a flat ~+9 dB in True Curve; a single +15 dB band is "a bit narrower" with
//! "minor ripples on either side" in True Curve). Rane documents the same goal for its "Perfect-Q"
//! graphics (response matches the sliders exactly at the band centres).
//!
//! **Model** [H]: the sections are WING `fx_parchg_geq` TRU sections (constant Q [`Q_TRU`] = 2.069
//! after `hqpeq`'s division, [`tru_band`]). WING drives them with the closed form `g'_i = 1.67 g_i - 0.67 (g_{i-1} +
//! g_{i+1})` ([`estimate`]), which is only approximate (several dB off for a lone +15 dB band). Here
//! the internal gains `g'` are solved so the response at the 31 ISO centres equals the faders
//! ([`solve`]: damped Gauss-Newton / Levenberg-Marquardt on the exact digital magnitudes, starting
//! from the closed form, internal gains bounded to [`MAX_INTERNAL`]). Whether the X32 solves exactly
//! or uses a closed form like WING's is a hardware-verification item (X041a Log).
//!
//! **Threading**: the solve takes ~0.1-1 ms, too much for the driver / audio thread. Each TruEQ
//! instance owns a [`Mailbox`] registered with one process-wide solver thread (spawned on first use,
//! polls every [`POLL`]). The RT side posts the fader set (seqlock, no syscall), applies the closed
//! form at once, and picks up the solved coefficients at the next block start (seqlock read; a torn
//! or stale result is ignored), ramping to them like any other change. Nothing on the RT side
//! allocates, locks or makes syscalls.

use std::sync::atomic::{fence, AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use x32_dsp::biquad::Coeffs;
use x32_dsp::design::peak_orfanidis;

use super::{BANDS, FREQS};

/// TRU band Q (WING `fx_parchg_geq` passes `2.069 * 10^(|g'|/40)` to `hqpeq`, which divides by
/// `10^(|g'|/40)`: constant Q 2.069, about 0.69 octave between the dB-midpoints).
pub const Q_TRU: f64 = 2.069;
/// WING closed form: weight of the band's own fader.
pub const TRU_SELF: f64 = 1.67;
/// WING closed form: weight of each neighbour.
pub const TRU_NEIGH: f64 = -0.67;
/// WING closed form: the missing outer neighbour is this fraction of the edge band.
pub const TRU_EDGE: f64 = 0.5075;
/// Bound of the solved internal gains (dB).
pub const MAX_INTERNAL: f64 = 36.0;
/// Solver convergence target: largest centre error (dB).
pub const TOL_DB: f64 = 0.005;
/// Solver iteration bound.
pub const MAX_ITER: usize = 40;
/// Poll interval of the solver thread.
pub const POLL: Duration = Duration::from_millis(2);

/// TRU section of band `i` for internal gain `g` dB (identity at 0 dB).
pub fn tru_band(fs: f64, i: usize, g: f64) -> Coeffs {
    if g == 0.0 {
        return Coeffs::IDENTITY;
    }
    peak_orfanidis(fs, FREQS[i], super::hf_q(fs, FREQS[i], Q_TRU), g)
}

/// WING's closed-form internal gains for `faders` (dB), bounded to [`MAX_INTERNAL`].
pub fn estimate(faders: &[f32; BANDS]) -> [f64; BANDS] {
    let mut out = [0.0; BANDS];
    for i in 0..BANDS {
        let g = faders[i] as f64;
        let prev = if i == 0 {
            g * TRU_EDGE
        } else {
            faders[i - 1] as f64
        };
        let next = if i + 1 < BANDS {
            faders[i + 1] as f64
        } else {
            g * TRU_EDGE
        };
        out[i] = (TRU_SELF * g + TRU_NEIGH * (prev + next)).clamp(-MAX_INTERNAL, MAX_INTERNAL);
    }
    out
}

/// `sin^2(w/2)` at the 31 centres for `fs`.
fn centre_phi(fs: f64) -> [f64; BANDS] {
    std::array::from_fn(|k| phi(fs, FREQS[k]))
}

/// `sin^2(w/2)` of `f` Hz.
#[inline]
fn phi(fs: f64, f: f64) -> f64 {
    let s = (std::f64::consts::PI * f.min(fs * 0.4999) / fs).sin();
    s * s
}

/// Magnitude (dB) of `c` at `phi = sin^2(w/2)`, in the cancellation-free form (the `cos w` form
/// loses ~0.05 dB at 20 Hz / 48 kHz, enough to stall the solver).
#[inline]
fn mag_db(c: &Coeffs, phi: f64) -> f64 {
    let (b0, b1, b2) = (c.b0, c.b1, c.b2);
    let (a1, a2) = (c.a1, c.a2);
    let sb = b0 + b1 + b2;
    let sa = 1.0 + a1 + a2;
    let num =
        sb * sb - 4.0 * (b0 * b1 + 4.0 * b0 * b2 + b1 * b2) * phi + 16.0 * b0 * b2 * phi * phi;
    let den = sa * sa - 4.0 * (a1 + 4.0 * a2 + a1 * a2) * phi + 16.0 * a2 * phi * phi;
    10.0 * (num / den).log10()
}

/// Accurate magnitude (dB) of section `c` at `f` Hz (see [`mag_db`]).
pub fn section_db(c: &Coeffs, fs: f64, f: f64) -> f64 {
    mag_db(c, phi(fs, f))
}

/// Response (dB) at the 31 centres of the TRU sections driven with internal gains `x`.
pub fn centre_response(fs: f64, x: &[f64; BANDS]) -> [f64; BANDS] {
    let cw = centre_phi(fs);
    let mut r = [0.0; BANDS];
    for (i, &g) in x.iter().enumerate() {
        if g == 0.0 {
            continue;
        }
        let c = tru_band(fs, i, g);
        for (rk, &w) in r.iter_mut().zip(&cw) {
            *rk += mag_db(&c, w);
        }
    }
    r
}

/// Internal gains (dB) whose TRU sections hit `faders` at the 31 centres (see the module docs).
/// Deterministic and allocation-free (~10 KB of stack). All faders at 0 dB give exactly 0.
pub fn solve(fs: f64, faders: &[f32; BANDS]) -> [f64; BANDS] {
    if faders.iter().all(|&g| g == 0.0) {
        return [0.0; BANDS];
    }
    let cw = centre_phi(fs);
    let t: [f64; BANDS] = std::array::from_fn(|k| faders[k] as f64);
    let mut x = estimate(faders);
    // per band: response at every centre for the current gain
    let mut m = [[0.0f64; BANDS]; BANDS];
    let eval = |i: usize, g: f64, out: &mut [f64; BANDS]| {
        if g == 0.0 {
            *out = [0.0; BANDS];
            return;
        }
        let c = tru_band(fs, i, g);
        for (o, &w) in out.iter_mut().zip(&cw) {
            *o = mag_db(&c, w);
        }
    };
    let cost_of = |m: &[[f64; BANDS]; BANDS], r: &mut [f64; BANDS]| -> f64 {
        let mut c = 0.0;
        for k in 0..BANDS {
            let s: f64 = m.iter().map(|row| row[k]).sum();
            r[k] = s - t[k];
            c += r[k] * r[k];
        }
        c
    };
    for (i, row) in m.iter_mut().enumerate() {
        eval(i, x[i], row);
    }
    let mut r = [0.0; BANDS];
    let mut cost = cost_of(&m, &mut r);
    let mut lambda = 1e-3;
    let mut jac = [[0.0f64; BANDS]; BANDS]; // jac[i][k] = d resp_k / d x_i
    let mut tmp = [0.0f64; BANDS];
    for _ in 0..MAX_ITER {
        if r.iter().all(|e| e.abs() < TOL_DB) {
            break;
        }
        // forward difference away from the |g| kink at 0
        for i in 0..BANDS {
            let h = if x[i] >= 0.0 { 1e-4 } else { -1e-4 };
            eval(i, x[i] + h, &mut tmp);
            for k in 0..BANDS {
                jac[i][k] = (tmp[k] - m[i][k]) / h;
            }
        }
        // normal equations: A = J^T J, b = -J^T r  (J[k][i] = jac[i][k])
        let mut ata = [[0.0f64; BANDS]; BANDS];
        let mut atb = [0.0f64; BANDS];
        for i in 0..BANDS {
            for j in i..BANDS {
                let s: f64 = (0..BANDS).map(|k| jac[i][k] * jac[j][k]).sum();
                ata[i][j] = s;
                ata[j][i] = s;
            }
            atb[i] = -(0..BANDS).map(|k| jac[i][k] * r[k]).sum::<f64>();
        }
        let mut improved = false;
        for _ in 0..12 {
            let mut a = ata;
            for (i, row) in a.iter_mut().enumerate() {
                row[i] += lambda * (ata[i][i] + 1e-9);
            }
            let Some(d) = solve_linear(a, atb) else {
                lambda *= 10.0;
                continue;
            };
            let xn: [f64; BANDS] =
                std::array::from_fn(|i| (x[i] + d[i]).clamp(-MAX_INTERNAL, MAX_INTERNAL));
            let mut mn = [[0.0f64; BANDS]; BANDS];
            for (i, row) in mn.iter_mut().enumerate() {
                eval(i, xn[i], row);
            }
            let mut rn = [0.0; BANDS];
            let cn = cost_of(&mn, &mut rn);
            if cn < cost {
                x = xn;
                m = mn;
                r = rn;
                cost = cn;
                lambda = (lambda * 0.2).max(1e-9);
                improved = true;
                break;
            }
            lambda *= 8.0;
        }
        if !improved {
            break;
        }
    }
    x
}

/// Gaussian elimination with partial pivoting; `None` when singular.
fn solve_linear(mut a: [[f64; BANDS]; BANDS], mut b: [f64; BANDS]) -> Option<[f64; BANDS]> {
    for col in 0..BANDS {
        let p = (col..BANDS).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        if a[p][col].abs() < 1e-14 {
            return None;
        }
        a.swap(col, p);
        b.swap(col, p);
        for row in col + 1..BANDS {
            let f = a[row][col] / a[col][col];
            if f != 0.0 {
                let pivot = a[col];
                for (v, &p) in a[row][col..].iter_mut().zip(&pivot[col..]) {
                    *v -= f * p;
                }
                b[row] -= f * b[col];
            }
        }
    }
    let mut x = [0.0; BANDS];
    for row in (0..BANDS).rev() {
        let s: f64 = (row + 1..BANDS).map(|k| a[row][k] * x[k]).sum();
        x[row] = (b[row] - s) / a[row][row];
    }
    x.iter().all(|v| v.is_finite()).then_some(x)
}

/// One TruEQ instance's request / result exchange with the solver thread: two single-writer
/// seqlocks (request: the RT side, result: the solver thread) over plain atomics.
pub struct Mailbox {
    fs: f64,
    req_seq: AtomicU32,
    req: [AtomicU32; BANDS],
    /// Request sequence the solver last answered (solver thread only).
    served: AtomicU32,
    res_seq: AtomicU32,
    res_for: AtomicU32,
    res: [AtomicU64; BANDS],
}

impl Mailbox {
    fn new(fs: f64) -> Self {
        Self {
            fs,
            req_seq: AtomicU32::new(0),
            req: std::array::from_fn(|_| AtomicU32::new(0)),
            served: AtomicU32::new(0),
            res_seq: AtomicU32::new(0),
            res_for: AtomicU32::new(0),
            res: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }

    /// Post a fader set (RT side, the only writer). Returns the request id to wait for.
    pub fn post(&self, faders: &[f32; BANDS]) -> u32 {
        let s = self.req_seq.load(Ordering::Relaxed);
        self.req_seq.store(s.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        for (a, g) in self.req.iter().zip(faders) {
            a.store(g.to_bits(), Ordering::Relaxed);
        }
        let id = s.wrapping_add(2);
        self.req_seq.store(id, Ordering::Release);
        hub_flag().store(true, Ordering::Release);
        id
    }

    /// Latest unanswered request (solver side).
    fn take_request(&self) -> Option<(u32, [f32; BANDS])> {
        let s1 = self.req_seq.load(Ordering::Acquire);
        if s1 & 1 == 1 || s1 == self.served.load(Ordering::Relaxed) {
            return None;
        }
        let g: [f32; BANDS] =
            std::array::from_fn(|k| f32::from_bits(self.req[k].load(Ordering::Relaxed)));
        fence(Ordering::Acquire);
        if self.req_seq.load(Ordering::Relaxed) != s1 {
            return None; // torn: the RT side wrote meanwhile; its newer request is picked up next
        }
        Some((s1, g))
    }

    /// Publish the internal gains answering request `id` (solver side, the only writer).
    fn publish(&self, id: u32, x: &[f64; BANDS]) {
        let s = self.res_seq.load(Ordering::Relaxed);
        self.res_seq.store(s.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        self.res_for.store(id, Ordering::Relaxed);
        for (a, v) in self.res.iter().zip(x) {
            a.store(v.to_bits(), Ordering::Relaxed);
        }
        self.res_seq.store(s.wrapping_add(2), Ordering::Release);
        self.served.store(id, Ordering::Relaxed);
    }

    /// RT side: a result for request `want` newer than `seen` (updated on success).
    pub fn poll(&self, want: u32, seen: &mut u32) -> Option<[f64; BANDS]> {
        let s1 = self.res_seq.load(Ordering::Acquire);
        if s1 == *seen || s1 & 1 == 1 {
            return None;
        }
        let id = self.res_for.load(Ordering::Relaxed);
        let x: [f64; BANDS] =
            std::array::from_fn(|k| f64::from_bits(self.res[k].load(Ordering::Relaxed)));
        fence(Ordering::Acquire);
        if self.res_seq.load(Ordering::Relaxed) != s1 {
            return None; // torn, retry next block
        }
        *seen = s1;
        (id == want).then_some(x)
    }

    /// Serve the pending request now on the calling thread (tests, offline use). Returns whether one
    /// was pending.
    pub fn serve(&self) -> bool {
        match self.take_request() {
            Some((id, g)) => {
                self.publish(id, &solve(self.fs, &g));
                true
            }
            None => false,
        }
    }
}

struct Hub {
    cells: Mutex<Vec<Weak<Mailbox>>>,
}

static HUB: OnceLock<Hub> = OnceLock::new();
static PENDING: AtomicBool = AtomicBool::new(false);

fn hub_flag() -> &'static AtomicBool {
    &PENDING
}

fn hub() -> &'static Hub {
    HUB.get_or_init(|| {
        std::thread::Builder::new()
            .name("x32-truq-solver".into())
            .spawn(solver_loop)
            .expect("spawn TruEQ solver thread");
        Hub {
            cells: Mutex::new(Vec::new()),
        }
    })
}

fn solver_loop() {
    loop {
        std::thread::sleep(POLL);
        if !PENDING.swap(false, Ordering::AcqRel) {
            continue;
        }
        let Some(h) = HUB.get() else {
            PENDING.store(true, Ordering::Release);
            continue;
        };
        // snapshot the live cells, then solve without holding the lock
        let live: Vec<Arc<Mailbox>> = {
            let mut cells = h.cells.lock().unwrap_or_else(|e| e.into_inner());
            cells.retain(|w| w.strong_count() > 0);
            cells.iter().filter_map(Weak::upgrade).collect()
        };
        for mb in &live {
            mb.serve();
        }
    }
}

/// A new mailbox registered with the solver thread (control thread: allocates, may spawn).
pub fn register(fs: f64) -> Arc<Mailbox> {
    let mb = Arc::new(Mailbox::new(fs));
    let h = hub();
    h.cells
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Arc::downgrade(&mb));
    mb
}

#[cfg(test)]
mod tests {
    use super::*;

    fn max_err(fs: f64, f: &[f32; BANDS], x: &[f64; BANDS]) -> f64 {
        let r = centre_response(fs, x);
        r.iter()
            .zip(f)
            .map(|(a, &b)| (a - b as f64).abs())
            .fold(0.0, f64::max)
    }

    #[test]
    fn solver_hits_single_and_adjacent_boosts() {
        let fs = 48_000.0;
        for (bands, g) in [
            (&[17usize][..], 15.0f32),
            (&[17, 18], 12.0),
            (&[0], -15.0),
            (&[30], 15.0),
        ] {
            let mut f = [0.0f32; BANDS];
            for &b in bands {
                f[b] = g;
            }
            let x = solve(fs, &f);
            assert!(
                max_err(fs, &f, &x) < 0.05,
                "{bands:?} {g}: {}",
                max_err(fs, &f, &x)
            );
        }
    }

    #[test]
    fn flat_is_exactly_zero() {
        assert_eq!(solve(48_000.0, &[0.0; BANDS]), [0.0; BANDS]);
    }

    #[test]
    fn mailbox_round_trip() {
        let mb = Mailbox::new(48_000.0);
        let mut f = [0.0f32; BANDS];
        f[5] = 6.0;
        let id = mb.post(&f);
        let mut seen = 0;
        assert!(mb.poll(id, &mut seen).is_none());
        assert!(mb.serve());
        assert!(!mb.serve());
        let x = mb.poll(id, &mut seen).expect("result");
        assert_eq!(x, solve(48_000.0, &f));
        assert!(mb.poll(id, &mut seen).is_none(), "taken once");
        // a stale answer (older request) is not applied
        let id2 = mb.post(&[0.0; BANDS]);
        mb.publish(id, &x);
        assert!(mb.poll(id2, &mut seen).is_none());
    }
}
