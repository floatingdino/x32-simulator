//! Reference track A/B on the control-room outputs (X056): a decoded stereo clip held in memory,
//! looped free-running, which replaces the monitor signal on the `cr` and `phones` host-output
//! lanes only, never the mix outputs (card, local, aux, P16, AES50; the console's own Monitor
//! L/R output-patch sources and meters keep the mix).
//!
//! ```text
//! control thread (daemon)                          RT thread (engine, HostRouter::push_block)
//! ReferenceControl::load(Clip)  ─ clip ptr + gen ─▶ ReferencePlayer::render(frames)
//!   set_on / set_gain / seek    ─ atomics ───────▶   monitor L/R ─┬─ crossfade ─▶ cr / phones lanes
//! ReferenceControl::collect()   ◀── ack gen ──────   clip (looped) ┘
//! ```
//!
//! * **Ownership**: the control side owns every [`Clip`] (boxed). The RT side reads the current
//!   clip through a raw pointer published with a generation number and acknowledges the
//!   generation it used once its block is done; a replaced clip is freed by
//!   [`ReferenceControl::collect`] only after the acknowledgement caught up (or when no player
//!   exists). The RT side never allocates or frees.
//! * **Playback**: free-running loop. The position advances whenever a session runs (on or off),
//!   so switching A/B lands where the track "is", like a second deck playing along; `seek`
//!   restarts it. A clip at another rate than the session plays with linear interpolation (no
//!   pitch change); the daemon re-converts it to the session rate with the polyphase resampler
//!   off-RT ([`Clip::resampled`]), so this only bridges the moment after a rate change.
//! * **Glitch-free**: switching on / off crossfades the monitor and the reference over one
//!   block; the gain (trim, loudness match, monitor level / dim: computed by the daemon) ramps
//!   over one block.

use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering::*};
use std::sync::Arc;

use x32_engine::topology::Topology;
use x32_engine::Port;

use crate::resampler::{Resampler, ResamplerConfig};

/// A stereo clip (planar, equal lengths).
#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    l: Box<[f32]>,
    r: Box<[f32]>,
    rate: u32,
}

impl Clip {
    /// A clip from planar channels (`r` empty: mono, duplicated).
    ///
    /// # Panics
    /// If a non-empty `r` differs in length from `l`, or `rate` is 0.
    pub fn new(l: Vec<f32>, r: Vec<f32>, rate: u32) -> Self {
        assert!(rate > 0, "clip rate");
        let r = if r.is_empty() { l.clone() } else { r };
        assert_eq!(l.len(), r.len(), "planar channels of equal length");
        Self {
            l: l.into_boxed_slice(),
            r: r.into_boxed_slice(),
            rate,
        }
    }

    /// Frames.
    pub fn frames(&self) -> usize {
        self.l.len()
    }

    /// Sample rate.
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Length in seconds.
    pub fn seconds(&self) -> f64 {
        self.frames() as f64 / self.rate as f64
    }

    /// Left channel.
    pub fn left(&self) -> &[f32] {
        &self.l
    }

    /// Right channel.
    pub fn right(&self) -> &[f32] {
        &self.r
    }

    /// The clip converted to `rate` with the bridge's polyphase windowed-sinc resampler
    /// (latency removed). Off-RT; allocates.
    pub fn resampled(&self, rate: u32) -> Clip {
        if rate == self.rate || rate == 0 || self.frames() == 0 {
            return self.clone();
        }
        let step = self.rate as f64 / rate as f64;
        let mut rs = Resampler::new(2, step, ResamplerConfig::default());
        // the kernel centre trails the newest pulled frame by `latency_frames` + 2 input frames
        // (one pulled after each output, one for the window's fractional origin)
        let lat = ((rs.latency_frames() + 2.0) / step).round() as usize;
        let out_len = (self.frames() as f64 / step).floor() as usize;
        let (mut l, mut r) = (Vec::with_capacity(out_len), Vec::with_capacity(out_len));
        let mut idx = 0usize;
        for k in 0..out_len + lat {
            let f = rs.next_frame(step, |inp| {
                if idx < self.frames() {
                    inp[0] = self.l[idx];
                    inp[1] = self.r[idx];
                } else {
                    inp[0] = 0.0;
                    inp[1] = 0.0;
                }
                idx += 1;
            });
            if k >= lat {
                l.push(f[0]);
                r.push(f[1]);
            }
        }
        Clip::new(l, r, rate)
    }

    /// Linear-interpolated frame at `pos` (frames, `0 <= pos < frames`), wrapping at the end.
    #[inline]
    fn at(&self, pos: f64) -> (f32, f32) {
        let n = self.l.len();
        let i = pos as usize % n;
        let j = if i + 1 == n { 0 } else { i + 1 };
        let a = (pos - pos.floor()) as f32;
        (
            self.l[i] + a * (self.l[j] - self.l[i]),
            self.r[i] + a * (self.r[j] - self.r[i]),
        )
    }
}

const NO_SEEK: u64 = u64::MAX;

/// State shared between [`ReferenceControl`] and the [`ReferencePlayer`]s (see module docs).
#[derive(Debug)]
pub struct ReferenceDeck {
    clip: AtomicPtr<Clip>,
    gen: AtomicU64,
    ack: AtomicU64,
    players: AtomicU32,
    on: AtomicBool,
    gain: AtomicU32,
    pos: AtomicU64,
    seek: AtomicU64,
    engaged: AtomicBool,
    rate: AtomicU32,
}

impl ReferenceDeck {
    /// The RT half for a session at `rate` whose monitor node is `topo.monitor`, rendering
    /// blocks of up to `max_block` frames. Control thread; allocates.
    pub fn player(
        self: &Arc<Self>,
        topo: &Topology,
        rate: u32,
        max_block: usize,
    ) -> ReferencePlayer {
        self.players.fetch_add(1, SeqCst);
        self.rate.store(rate, Relaxed);
        ReferencePlayer {
            deck: self.clone(),
            mon: [Port::node(topo.monitor, 0), Port::node(topo.monitor, 1)],
            rate: rate.max(1),
            clip: ptr::null(),
            pos: 0.0,
            x: 0.0,
            g: f32::from_bits(self.gain.load(Relaxed)),
            out_l: vec![0.0; max_block.max(1)].into_boxed_slice(),
            out_r: vec![0.0; max_block.max(1)].into_boxed_slice(),
        }
    }

    /// The reference is switched on (it may still be fading).
    pub fn is_on(&self) -> bool {
        self.on.load(Relaxed)
    }

    /// The cr / phones lanes carry (some of) the reference right now.
    pub fn is_engaged(&self) -> bool {
        self.engaged.load(Relaxed)
    }

    /// Playback position (clip frames).
    pub fn position(&self) -> u64 {
        self.pos.load(Relaxed)
    }

    /// Sample rate of the newest session (0: none yet).
    pub fn session_rate(&self) -> u32 {
        self.rate.load(Relaxed)
    }

    /// Number of live players (sessions).
    pub fn players(&self) -> u32 {
        self.players.load(SeqCst)
    }

    /// Linear gain applied to the reference.
    pub fn gain(&self) -> f32 {
        f32::from_bits(self.gain.load(Relaxed))
    }
}

/// Control half: owns the clips (see the module docs). Never used on the RT thread.
#[derive(Debug)]
pub struct ReferenceControl {
    deck: Arc<ReferenceDeck>,
    current: Option<Box<Clip>>,
    retired: Vec<(u64, Box<Clip>)>,
}

impl Default for ReferenceControl {
    fn default() -> Self {
        Self::new()
    }
}

impl ReferenceControl {
    /// No clip, off, unity gain.
    pub fn new() -> Self {
        Self {
            deck: Arc::new(ReferenceDeck {
                clip: AtomicPtr::new(ptr::null_mut()),
                gen: AtomicU64::new(0),
                ack: AtomicU64::new(0),
                players: AtomicU32::new(0),
                on: AtomicBool::new(false),
                gain: AtomicU32::new(1.0f32.to_bits()),
                pos: AtomicU64::new(0),
                seek: AtomicU64::new(NO_SEEK),
                engaged: AtomicBool::new(false),
                rate: AtomicU32::new(0),
            }),
            current: None,
            retired: Vec::new(),
        }
    }

    /// The shared deck (give it to the host-output manager, which makes the players).
    pub fn deck(&self) -> &Arc<ReferenceDeck> {
        &self.deck
    }

    /// The loaded clip.
    pub fn clip(&self) -> Option<&Clip> {
        self.current.as_deref()
    }

    fn publish(&mut self, new: Option<Box<Clip>>) {
        let p = new
            .as_ref()
            .map_or(ptr::null_mut(), |b| &**b as *const Clip as *mut Clip);
        self.deck.clip.store(p, Release);
        let gen = self.deck.gen.fetch_add(1, AcqRel) + 1;
        if let Some(old) = std::mem::replace(&mut self.current, new) {
            self.retired.push((gen, old));
        }
        self.collect();
    }

    /// Play `clip` from now on (from its start).
    pub fn load(&mut self, clip: Clip) {
        self.publish(Some(Box::new(clip)));
    }

    /// Replace the clip by the same audio at another rate, keeping the position (the daemon's
    /// re-conversion after a session rate change).
    pub fn replace_keeping_position(&mut self, clip: Clip) {
        let old_rate = self.current.as_ref().map_or(clip.rate, |c| c.rate);
        let pos = self.deck.position() as f64 * clip.rate as f64 / old_rate as f64;
        self.publish(Some(Box::new(clip)));
        self.seek(pos as u64);
    }

    /// Remove the clip (the lanes fade back to the monitor).
    pub fn unload(&mut self) {
        self.publish(None);
    }

    /// Free clips the RT side no longer uses. Returns how many are still pending.
    pub fn collect(&mut self) -> usize {
        let ack = self.deck.ack.load(Acquire);
        let idle = self.deck.players() == 0;
        self.retired.retain(|(gen, _)| !(idle || ack >= *gen));
        self.retired.len()
    }

    /// Switch the reference on (replacing the monitor on cr / phones) or off.
    pub fn set_on(&self, on: bool) {
        self.deck.on.store(on, Relaxed);
    }

    /// Linear gain of the reference (trim, loudness match, monitor level: computed by the
    /// caller). Non-finite or negative values are ignored.
    pub fn set_gain(&self, g: f32) {
        if g.is_finite() && g >= 0.0 {
            self.deck.gain.store(g.to_bits(), Relaxed);
        }
    }

    /// Restart playback at `frame` (clip frames).
    pub fn seek(&self, frame: u64) {
        self.deck.seek.store(frame.min(NO_SEEK - 1), Relaxed);
    }
}

impl Drop for ReferenceControl {
    fn drop(&mut self) {
        self.deck.clip.store(ptr::null_mut(), Release);
        self.deck.gen.fetch_add(1, AcqRel);
        if self.deck.players() > 0 {
            // a player may still read them: leak rather than free under it (daemon exit only)
            if let Some(c) = self.current.take() {
                std::mem::forget(c);
            }
            for (_, c) in self.retired.drain(..) {
                std::mem::forget(c);
            }
        }
    }
}

/// RT half (owned by the engine thread's [`crate::HostRouter`]). [`ReferencePlayer::render`] is
/// RT-safe.
pub struct ReferencePlayer {
    deck: Arc<ReferenceDeck>,
    mon: [Port; 2],
    rate: u32,
    clip: *const Clip,
    pos: f64,
    /// Crossfade (0 = monitor, 1 = reference).
    x: f32,
    g: f32,
    out_l: Box<[f32]>,
    out_r: Box<[f32]>,
}

// SAFETY: `clip` is only a cache of the deck's pointer, compared and dereferenced on the thread
// that owns the player, under the deck's generation / acknowledgement protocol.
unsafe impl Send for ReferencePlayer {}

impl std::fmt::Debug for ReferencePlayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReferencePlayer")
            .field("rate", &self.rate)
            .field("pos", &self.pos)
            .field("x", &self.x)
            .finish()
    }
}

impl Drop for ReferencePlayer {
    fn drop(&mut self) {
        self.deck.engaged.store(false, Relaxed);
        self.deck.players.fetch_sub(1, SeqCst);
    }
}

impl ReferencePlayer {
    /// The monitor ports the player reads (cr / phones carry these when the reference is off).
    pub fn monitor_ports(&self) -> [Port; 2] {
        self.mon
    }

    /// Render one block: `None` while the reference is fully off (the lanes keep the monitor
    /// ports), else the cr / phones L / R signal (monitor crossfaded to the reference). Advances
    /// the loop either way. RT-safe: no allocation, locks or syscalls.
    #[inline]
    pub fn render<'p>(
        &mut self,
        frames: usize,
        port: &impl Fn(Port) -> &'p [f32],
    ) -> Option<(&[f32], &[f32])> {
        let deck = &*self.deck;
        let gen = deck.gen.load(Acquire);
        let p = deck.clip.load(Acquire) as *const Clip;
        if p != self.clip {
            self.clip = p;
            self.pos = 0.0;
        }
        // SAFETY: the control side keeps the clip alive until we acknowledge `gen` (below).
        let clip = unsafe { p.as_ref() }.filter(|c| c.frames() > 0);
        let seek = deck.seek.swap(NO_SEEK, Relaxed);
        if let (Some(c), true) = (clip, seek != NO_SEEK) {
            self.pos = (seek % c.frames() as u64) as f64;
        }
        let target_x = if deck.on.load(Relaxed) && clip.is_some() {
            1.0
        } else {
            0.0
        };
        let target_g = f32::from_bits(deck.gain.load(Relaxed));
        let step = clip.map_or(1.0, |c| c.rate as f64 / self.rate as f64);
        let len = clip.map_or(1.0, |c| c.frames() as f64);
        let frames = frames.min(self.out_l.len());
        let out = if self.x == 0.0 && target_x == 0.0 {
            self.g = target_g;
            if clip.is_some() {
                self.pos = (self.pos + frames as f64 * step) % len;
            }
            None
        } else {
            let ml = port(self.mon[0]);
            let mr = port(self.mon[1]);
            let n = frames.min(ml.len()).min(mr.len());
            let inv = 1.0 / n.max(1) as f32;
            let (dx, dg) = ((target_x - self.x) * inv, (target_g - self.g) * inv);
            let (mut x, mut g) = (self.x, self.g);
            for i in 0..n {
                x += dx;
                g += dg;
                let (rl, rr) = match clip {
                    Some(c) => {
                        let s = c.at(self.pos);
                        self.pos += step;
                        if self.pos >= len {
                            self.pos -= len;
                        }
                        s
                    }
                    None => (0.0, 0.0),
                };
                self.out_l[i] = ml[i] + x * (rl * g - ml[i]);
                self.out_r[i] = mr[i] + x * (rr * g - mr[i]);
            }
            self.x = target_x;
            self.g = target_g;
            Some((&self.out_l[..n], &self.out_r[..n]))
        };
        deck.pos.store(self.pos as u64, Relaxed);
        deck.engaged.store(out.is_some(), Relaxed);
        deck.ack.store(gen, Release);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use x32_engine::{Console, ConsoleConfig, EngineConfig};

    fn topo() -> Topology {
        Console::placeholder(ConsoleConfig {
            engine: EngineConfig {
                workers: 0,
                rt_workers: false,
                ..EngineConfig::default()
            },
            ..ConsoleConfig::default()
        })
        .unwrap()
        .topology()
        .clone()
    }

    fn ramp(n: usize) -> Clip {
        Clip::new(
            (0..n).map(|i| i as f32).collect(),
            (0..n).map(|i| -(i as f32)).collect(),
            48_000,
        )
    }

    #[test]
    fn off_passes_monitor_and_free_runs() {
        let t = topo();
        let mut ctl = ReferenceControl::new();
        ctl.load(ramp(1000));
        let mut p = ctl.deck().player(&t, 48_000, 64);
        let mon = vec![0.5f32; 64];
        let port = |_| &mon[..];
        assert!(p.render(64, &port).is_none());
        assert!(p.render(64, &port).is_none());
        assert_eq!(ctl.deck().position(), 128);
        assert!(!ctl.deck().is_engaged());
    }

    #[test]
    fn on_crossfades_then_plays_the_clip_with_gain_and_loops() {
        let t = topo();
        let mut ctl = ReferenceControl::new();
        ctl.load(ramp(100));
        let mut p = ctl.deck().player(&t, 48_000, 64);
        let mon = vec![0.5f32; 64];
        let port = |_| &mon[..];
        ctl.set_on(true);
        let (l, _) = p.render(64, &port).unwrap();
        // first block: fade from the monitor to the clip
        assert!((l[0] - (0.5 + (0.0 - 0.5) / 64.0)).abs() < 1e-6, "{}", l[0]);
        assert_eq!(l[63], 63.0);
        ctl.set_gain(0.5);
        p.render(64, &port).unwrap();
        let (l, r) = p.render(64, &port).unwrap();
        // block 3 starts at clip frame 128 % 100 = 28, gain 0.5
        assert_eq!((l[0], r[0]), (14.0, -14.0));
        assert!(ctl.deck().is_engaged());
        ctl.set_on(false);
        let (l, _) = p.render(64, &port).unwrap();
        assert!((l[63] - 0.5).abs() < 1e-6, "faded back to the monitor");
        assert!(p.render(64, &port).is_none());
        // seek
        ctl.seek(10);
        ctl.set_on(true);
        ctl.set_gain(1.0);
        p.render(64, &port);
        let (l, _) = p.render(64, &port).unwrap();
        assert_eq!(l[0], 74.0);
    }

    #[test]
    fn clip_swap_waits_for_the_rt_ack() {
        let t = topo();
        let mut ctl = ReferenceControl::new();
        ctl.load(ramp(10));
        let mut p = ctl.deck().player(&t, 48_000, 64);
        let mon = vec![0.0f32; 64];
        let port = |_| &mon[..];
        p.render(64, &port);
        ctl.load(ramp(20));
        assert_eq!(
            ctl.collect(),
            1,
            "old clip kept until the player acknowledged"
        );
        p.render(64, &port);
        assert_eq!(ctl.collect(), 0);
        ctl.unload();
        drop(p);
        assert_eq!(ctl.collect(), 0, "no player: freed at once");
        assert_eq!(ctl.deck().players(), 0);
    }

    #[test]
    fn rate_mismatch_plays_at_the_right_speed() {
        let t = topo();
        let mut ctl = ReferenceControl::new();
        let mut c = ramp(48_000);
        c.rate = 24_000;
        ctl.load(c);
        ctl.set_on(true);
        let mut p = ctl.deck().player(&t, 48_000, 64);
        let mon = vec![0.0f32; 64];
        let port = |_| &mon[..];
        p.render(64, &port);
        let (l, _) = p.render(64, &port).unwrap();
        assert_eq!(l[0], 32.0);
        assert_eq!(l[1], 32.5);
    }

    #[test]
    fn resampled_keeps_pitch_level_and_alignment() {
        let f = 1000.0;
        let n = 44_100;
        let x: Vec<f32> = (0..n)
            .map(|i| (0.5 * (std::f64::consts::TAU * f * i as f64 / 44_100.0).sin()) as f32)
            .collect();
        let c = Clip::new(x, Vec::new(), 44_100).resampled(48_000);
        assert_eq!(c.rate(), 48_000);
        assert!((c.frames() as i64 - 48_000).abs() <= 1, "{}", c.frames());
        // compare against the ideal 48 kHz sine away from the edges
        let mut err = 0.0f32;
        for i in 1000..47_000 {
            let want = (0.5 * (std::f64::consts::TAU * f * i as f64 / 48_000.0).sin()) as f32;
            err = err.max((c.left()[i] - want).abs());
        }
        // aligned within a fraction of a sample (the resampler latency is removed)
        assert!(err < 1e-2, "max error {err}");
        assert_eq!(c.left(), c.right());
    }
}
