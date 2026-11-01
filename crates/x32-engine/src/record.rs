//! Record capture (X051): copies selected engine ports into lock-free rings on the RT thread so
//! a non-RT writer (the daemon's recorder, `x32_sim::record`) can bounce them to WAV.
//!
//! ```text
//!  control thread (x32_sim::record::Recorder)           RT thread (Console::cycle, end of cycle)
//!  RecordTap::new(ports, ring)  ─ Arc ─▶ RecordFeed::install(slot) ─ AtomicPtr ─▶ RecordFeed::capture
//!  writer thread ◀── RecordTap::drain ◀── SPSC ring (interleaved f32 frames) ◀── one block per tap
//!  RecordFeed::remove(slot): clears the pointer, waits for an in-flight capture, hands the Arc back
//! ```
//!
//! * The [`RecordFeed`] lives in the [`crate::meters::LevelBank`] (like the RTA and loudness
//!   feeds), so every console the daemon builds for any audio session captures into the same
//!   feed; [`crate::Console::set_meters`] records the console's rate, block and topology
//!   ([`RecordFeed::attach`]) so taps can be resolved to ports on the control side.
//! * **RT cost** with nothing recording: one relaxed load. While recording: two `SeqCst`
//!   atomics (the `busy` guard), and per tap one block copy into its ring. No allocation, no
//!   lock, no syscall; the RT side never frees anything (taps are `Arc`s owned by the control
//!   side, see [`RecordFeed::remove`]).
//! * **Never blocks**: a block that does not fit the ring (the writer fell behind by more than
//!   the ring) is dropped whole and counted ([`RecordTap::dropped_frames`],
//!   [`RecordTap::overruns`]); the recording keeps its block alignment.
//! * **Bit-exact**: samples are stored as their `f32` bits; a tap's lanes share one ring, so a
//!   multi-channel file is sample-aligned, and every tap installed in the same feed sees the
//!   same cycles.
//! * [`RECORD_SLOTS`] independent recordings can run at once (the control-socket recorder and
//!   the X32 USB recorder emulation).

use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex};

use crate::graph::Port;
use crate::sched::Engine;
use crate::topology::Topology;

/// Independent recordings a feed carries at once.
pub const RECORD_SLOTS: usize = 2;

/// Lock-free single-producer single-consumer ring of interleaved `f32` frames.
pub struct RecordRing {
    buf: Box<[AtomicU32]>,
    channels: usize,
    capacity: usize,
    /// Frames written (producer).
    write: AtomicU64,
    /// Frames read (consumer).
    read: AtomicU64,
}

impl RecordRing {
    /// A ring of at least `min_frames` frames of `channels` lanes. Allocates.
    pub fn new(channels: usize, min_frames: usize) -> Self {
        let channels = channels.max(1);
        let capacity = min_frames.max(1);
        Self {
            buf: (0..channels * capacity)
                .map(|_| AtomicU32::new(0))
                .collect(),
            channels,
            capacity,
            write: AtomicU64::new(0),
            read: AtomicU64::new(0),
        }
    }

    /// Lanes per frame.
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Capacity in frames.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Frames waiting for the consumer.
    pub fn len(&self) -> usize {
        (self.write.load(Acquire) - self.read.load(Acquire)) as usize
    }

    /// Nothing waiting.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Producer: append `n` frames, lane `c` from `lane(c)` (`None`: silence). Returns `false`
    /// (and writes nothing) when they do not fit. RT-safe.
    #[inline]
    pub fn push_with<'a>(&self, n: usize, lane: impl Fn(usize) -> Option<&'a [f32]>) -> bool {
        let w = self.write.load(Relaxed);
        let r = self.read.load(Acquire);
        if self.capacity - ((w - r) as usize) < n {
            return false;
        }
        let ch = self.channels;
        for c in 0..ch {
            let src = lane(c);
            for i in 0..n {
                let pos = ((w + i as u64) % self.capacity as u64) as usize;
                let v = src.and_then(|s| s.get(i)).copied().unwrap_or(0.0);
                self.buf[pos * ch + c].store(v.to_bits(), Relaxed);
            }
        }
        self.write.store(w + n as u64, Release);
        true
    }

    /// Consumer: append up to `max_frames` frames (interleaved) to `out`. Returns the frames
    /// read. One consumer thread only.
    pub fn pop(&self, out: &mut Vec<f32>, max_frames: usize) -> usize {
        let r = self.read.load(Relaxed);
        let w = self.write.load(Acquire);
        let n = ((w - r) as usize).min(max_frames);
        let ch = self.channels;
        out.reserve(n * ch);
        for i in 0..n {
            let pos = ((r + i as u64) % self.capacity as u64) as usize;
            out.extend(
                self.buf[pos * ch..(pos + 1) * ch]
                    .iter()
                    .map(|x| f32::from_bits(x.load(Relaxed))),
            );
        }
        self.read.store(r + n as u64, Release);
        n
    }
}

/// One recording's capture: the engine ports of its lanes and its ring (built on the control
/// side, shared with the writer thread).
pub struct RecordTap {
    ring: RecordRing,
    ports: Box<[Option<Port>]>,
    paused: AtomicBool,
    pushed: AtomicU64,
    dropped: AtomicU64,
    overruns: AtomicU64,
}

impl RecordTap {
    /// A tap whose lane `c` carries `ports[c]` (`None`: silence), with a ring of `ring_frames`
    /// frames. Allocates.
    pub fn new(ports: Vec<Option<Port>>, ring_frames: usize) -> Arc<Self> {
        Arc::new(Self {
            ring: RecordRing::new(ports.len(), ring_frames),
            ports: ports.into_boxed_slice(),
            paused: AtomicBool::new(false),
            pushed: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            overruns: AtomicU64::new(0),
        })
    }

    /// Lanes.
    pub fn channels(&self) -> usize {
        self.ports.len()
    }

    /// The ports per lane.
    pub fn ports(&self) -> &[Option<Port>] {
        &self.ports
    }

    /// The ring.
    pub fn ring(&self) -> &RecordRing {
        &self.ring
    }

    /// Pause (`true`) or resume capturing: paused cycles are skipped, not recorded as silence.
    pub fn set_paused(&self, on: bool) {
        self.paused.store(on, Release);
    }

    /// Whether capturing is paused.
    pub fn is_paused(&self) -> bool {
        self.paused.load(Acquire)
    }

    /// Frames captured into the ring.
    pub fn pushed_frames(&self) -> u64 {
        self.pushed.load(Relaxed)
    }

    /// Frames dropped because the ring was full (the writer fell behind).
    pub fn dropped_frames(&self) -> u64 {
        self.dropped.load(Relaxed)
    }

    /// Blocks dropped because the ring was full.
    pub fn overruns(&self) -> u64 {
        self.overruns.load(Relaxed)
    }

    /// Writer side: append up to `max_frames` captured frames to `out` (interleaved).
    pub fn drain(&self, out: &mut Vec<f32>, max_frames: usize) -> usize {
        self.ring.pop(out, max_frames)
    }

    /// RT: capture one block of `n` frames.
    #[inline]
    fn capture(&self, engine: &Engine, n: usize) {
        if self.paused.load(Relaxed) {
            return;
        }
        let ports = &self.ports;
        if self.ring.push_with(n, |c| ports[c].map(|p| engine.port(p))) {
            self.pushed.fetch_add(n as u64, Relaxed);
        } else {
            self.dropped.fetch_add(n as u64, Relaxed);
            self.overruns.fetch_add(1, Relaxed);
        }
    }
}

/// Why a tap could not be installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallError {
    /// No such slot (`>= RECORD_SLOTS`).
    BadSlot,
    /// The slot is recording; remove its tap first.
    Busy,
}

/// The lock-free hand-over of [`RecordTap`]s to the RT thread (see the module docs).
pub struct RecordFeed {
    slots: [AtomicPtr<RecordTap>; RECORD_SLOTS],
    /// Control side: the taps behind `slots` (keeps them alive while the RT side may read them).
    owners: Mutex<[Option<Arc<RecordTap>>; RECORD_SLOTS]>,
    armed: AtomicU32,
    busy: AtomicBool,
    sample_rate: AtomicU32,
    block: AtomicU32,
    attaches: AtomicU64,
    topo: Mutex<Option<Topology>>,
}

impl Default for RecordFeed {
    fn default() -> Self {
        Self {
            slots: std::array::from_fn(|_| AtomicPtr::new(std::ptr::null_mut())),
            owners: Mutex::new(std::array::from_fn(|_| None)),
            armed: AtomicU32::new(0),
            busy: AtomicBool::new(false),
            sample_rate: AtomicU32::new(0),
            block: AtomicU32::new(0),
            attaches: AtomicU64::new(0),
            topo: Mutex::new(None),
        }
    }
}

impl RecordFeed {
    /// A console with this rate, block and topology captures into the feed from now on
    /// (control thread; called by [`crate::Console::set_meters`]).
    pub fn attach(&self, sample_rate: u32, block: usize, topo: &Topology) {
        *self.topo.lock().unwrap_or_else(|e| e.into_inner()) = Some(topo.clone());
        self.sample_rate.store(sample_rate, Relaxed);
        self.block.store(block as u32, Relaxed);
        self.attaches.fetch_add(1, Relaxed);
    }

    /// Rate of the last attached console (0: none yet).
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate.load(Relaxed)
    }

    /// Block of the last attached console (0: none yet).
    pub fn block(&self) -> usize {
        self.block.load(Relaxed) as usize
    }

    /// Consoles attached so far (a change means the audio session was rebuilt).
    pub fn attaches(&self) -> u64 {
        self.attaches.load(Relaxed)
    }

    /// Topology of the last attached console.
    pub fn topology(&self) -> Option<Topology> {
        self.topo.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Start capturing `tap` in `slot` from the next cycle (control thread).
    pub fn install(&self, slot: usize, tap: Arc<RecordTap>) -> Result<(), InstallError> {
        let mut owners = self.owners.lock().unwrap_or_else(|e| e.into_inner());
        let o = owners.get_mut(slot).ok_or(InstallError::BadSlot)?;
        if o.is_some() {
            return Err(InstallError::Busy);
        }
        self.slots[slot].store(Arc::as_ptr(&tap).cast_mut(), SeqCst);
        *o = Some(tap);
        self.armed.fetch_add(1, SeqCst);
        Ok(())
    }

    /// Stop capturing `slot` and hand its tap back (control thread). Every block captured
    /// before this returns is in the tap's ring; none after. Waits (microseconds) for a capture
    /// in progress on the RT thread.
    pub fn remove(&self, slot: usize) -> Option<Arc<RecordTap>> {
        let mut owners = self.owners.lock().unwrap_or_else(|e| e.into_inner());
        let tap = owners.get_mut(slot)?.take()?;
        self.slots[slot].store(std::ptr::null_mut(), SeqCst);
        // the RT side sets `busy` before it loads a slot (both SeqCst): once `busy` reads false
        // after the store above, no capture can still hold the pointer
        while self.busy.load(SeqCst) {
            std::hint::spin_loop();
            std::thread::yield_now();
        }
        self.armed.fetch_sub(1, SeqCst);
        Some(tap)
    }

    /// The tap recording in `slot`, if any (control side).
    pub fn tap(&self, slot: usize) -> Option<Arc<RecordTap>> {
        self.owners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(slot)?
            .clone()
    }

    /// RT, after each cycle: push the cycle's block of every installed tap. One relaxed load
    /// when nothing records. A second console capturing into the same feed concurrently skips
    /// the cycle instead of racing. RT-safe.
    #[inline]
    pub fn capture(&self, engine: &Engine, block: usize) {
        if self.armed.load(Relaxed) == 0 {
            return;
        }
        if self.busy.swap(true, SeqCst) {
            return;
        }
        for s in &self.slots {
            let p = s.load(SeqCst);
            if !p.is_null() {
                // SAFETY: `p` comes from an `Arc` held in `owners`; `remove` clears the slot and
                // waits for `busy` to drop before it releases that `Arc`, so the tap outlives
                // this use. Only shared (atomic) access is made through it.
                unsafe { &*p }.capture(engine, block);
            }
        }
        self.busy.store(false, SeqCst);
    }
}

impl std::fmt::Debug for RecordFeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecordFeed")
            .field("armed", &self.armed.load(Relaxed))
            .field("sample_rate", &self.sample_rate())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_is_fifo_and_drops_whole_blocks() {
        let r = RecordRing::new(2, 8);
        let a = [1.0f32, 2.0, 3.0];
        let b = [-1.0f32, -2.0, -3.0];
        assert!(r.push_with(3, |c| Some(if c == 0 { &a[..] } else { &b[..] })));
        assert!(r.push_with(3, |c| (c == 0).then_some(&a[..])));
        assert_eq!(r.len(), 6);
        assert!(!r.push_with(3, |_| Some(&a[..])), "2 free < 3: dropped");
        assert_eq!(r.len(), 6);
        let mut out = Vec::new();
        assert_eq!(r.pop(&mut out, 4), 4);
        assert_eq!(out, [1.0, -1.0, 2.0, -2.0, 3.0, -3.0, 1.0, 0.0]);
        // wrap around
        assert!(r.push_with(3, |_| Some(&b[..])));
        out.clear();
        assert_eq!(r.pop(&mut out, 100), 5);
        assert_eq!(
            out,
            [2.0, 0.0, 3.0, 0.0, -1.0, -1.0, -2.0, -2.0, -3.0, -3.0]
        );
        assert!(r.is_empty());
    }

    #[test]
    fn feed_installs_and_removes() {
        let f = RecordFeed::default();
        let t = RecordTap::new(vec![None], 16);
        assert_eq!(f.install(9, t.clone()), Err(InstallError::BadSlot));
        f.install(1, t.clone()).unwrap();
        assert_eq!(f.install(1, t.clone()), Err(InstallError::Busy));
        assert!(f.tap(1).is_some() && f.tap(0).is_none());
        assert!(Arc::ptr_eq(&f.remove(1).unwrap(), &t));
        assert!(f.remove(1).is_none());
        assert_eq!(Arc::strong_count(&t), 1);
    }
}
