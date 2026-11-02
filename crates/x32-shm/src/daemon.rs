//! Daemon side of the transport: the real-time read/write API.
//!
//! Typical RT loop (one thread, no allocation, no locks):
//!
//! ```no_run
//! # use x32_shm::{DaemonLink, OpenOptions, WakeMode, CHANNELS};
//! # use std::time::Duration;
//! let mut link = DaemonLink::attach(x32_shm::SHM_NAME, &OpenOptions::default(), WakeMode::Auto)?;
//! let mut buf = vec![0.0f32; 512];
//! loop {
//!     link.heartbeat();
//!     link.wait(Duration::from_millis(10));
//!     while let Some(block) = link.next_block(buf.len()) {
//!         for ch in 0..CHANNELS {
//!             let b = &mut buf[..block.frames];
//!             link.read_input(&block, ch, b);
//!             for s in b.iter_mut() { *s *= 0.5; }
//!             link.write_output(&block, ch, b);
//!         }
//!         link.commit(&block);
//!     }
//! }
//! # Ok::<(), x32_shm::Error>(())
//! ```

use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::time::Duration;

use crate::clock;
use crate::layout::{Header, FROM_DAEMON_OFFSET, RING_FRAMES, TO_DAEMON_OFFSET};
use crate::ring::Ring;
use crate::segment::{Error, OpenOptions, Segment};
use crate::wake::{Mechanism, Waiter, WakeMode};

/// If the daemon falls further behind the driver than this, it skips ahead
/// (counted in `to_daemon.overruns`). Must stay below
/// `RING_FRAMES - RING_GUARD_FRAMES`.
pub const MAX_LAG_FRAMES: i64 = RING_FRAMES as i64 / 2;
/// Backlog kept when skipping ahead after an overrun. (Joining an epoch starts at the
/// driver's read position instead, see [`DaemonLink::next_block`].)
pub const RESYNC_BACKLOG_FRAMES: i64 = 512;
/// Consecutive undelivered os_sync wakes before falling back to polling.
pub const MISSED_WAKES_BEFORE_FALLBACK: u32 = 3;
/// Poll interval used after that fallback.
pub const FALLBACK_POLL: Duration = Duration::from_micros(100);

/// A span of device sample time the daemon must produce output for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Block {
    /// Driver IO epoch this block belongs to.
    pub epoch: u32,
    /// First device sample time.
    pub start: i64,
    /// Number of frames.
    pub frames: usize,
    /// Leading frames that have real driver output (`to_daemon`) behind them;
    /// the rest are record-only frames whose input is silence.
    pub input_frames: usize,
}

impl Block {
    /// Exclusive end sample time.
    pub fn end(&self) -> i64 {
        self.start + self.frames as i64
    }
}

/// Counters for monitoring (relaxed snapshot).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    /// Current driver IO epoch.
    pub epoch: u32,
    /// Nominal sample rate published by the driver.
    pub sample_rate: u32,
    /// Times the daemon fell more than [`MAX_LAG_FRAMES`] behind.
    pub overruns: u32,
    /// Times the driver read `from_daemon` data that was not ready.
    pub underruns: u32,
    /// Driver currently in loopback (daemon considered dead).
    pub loopback_active: bool,
    /// Daemon-side cursor (next sample time to produce).
    pub cursor: i64,
}

/// The daemon's handle on the segment. Create and drop it off the RT thread;
/// all other methods are real-time safe (no allocation, locks or syscalls,
/// except the deliberate blocking wait in [`DaemonLink::wait`]).
pub struct DaemonLink {
    seg: Segment,
    to: Ring,
    from: Ring,
    waiter: Waiter,
    epoch: Option<u32>,
    cursor: i64,
    seen_seq: u32,
    input_delay: i64,
    missed_wakes: u32,
    /// The driver's IO ran (`io_running`) in the adopted epoch.
    seen_running: bool,
    /// Epoch published ahead to the driver while its IO is stopped (see
    /// [`DaemonLink::next_block`]).
    prepublished: Option<u32>,
}

impl DaemonLink {
    /// Open (see [`Segment::open`]) and attach as the daemon: publishes our
    /// pid and a first heartbeat, so the driver leaves loopback.
    pub fn attach(name: &str, opts: &OpenOptions, wake: WakeMode) -> Result<Self, Error> {
        Ok(Self::from_segment(Segment::open(name, opts)?, wake))
    }

    /// Like [`attach`](Self::attach), but without the first heartbeat: the driver stays in
    /// loopback until the caller's first [`heartbeat`](Self::heartbeat), i.e. until it is
    /// ready to deliver. For a daemon that does more work between attaching and its first
    /// cycle (X067: the daemon builds its console after attaching; a heartbeat published at
    /// the attach made the driver leave loopback and count an underrun for every IO cycle of
    /// the build). Heartbeat once [`in_current_epoch`](Self::in_current_epoch) holds.
    pub fn attach_quiet(name: &str, opts: &OpenOptions, wake: WakeMode) -> Result<Self, Error> {
        Ok(Self::new(Segment::open(name, opts)?, wake, false))
    }

    /// Attach to an already mapped segment.
    pub fn from_segment(seg: Segment, wake: WakeMode) -> Self {
        Self::new(seg, wake, true)
    }

    fn new(seg: Segment, wake: WakeMode, heartbeat: bool) -> Self {
        // SAFETY: offsets validated by Segment (fixed layout).
        let (to, from) = unsafe {
            (
                Ring::new(seg.base().add(TO_DAEMON_OFFSET)),
                Ring::new(seg.base().add(FROM_DAEMON_OFFSET)),
            )
        };
        let input_delay = seg.header().input_delay_frames as i64;
        let seen_seq = seg.header().cycle_seq.load(Acquire);
        let link = Self {
            seg,
            to,
            from,
            waiter: Waiter::new(wake),
            epoch: None,
            cursor: 0,
            seen_seq,
            input_delay,
            missed_wakes: 0,
            seen_running: false,
            prepublished: None,
        };
        let h = link.header();
        h.daemon_pid.store(std::process::id() as u64, Release);
        if heartbeat {
            link.heartbeat();
        }
        link
    }

    /// Whether the link has adopted the driver's current IO epoch (a [`next_block`]
    /// call since the epoch began). While it has not, the driver finds no output of this
    /// epoch, and a live heartbeat makes it count each of its reads as an underrun.
    ///
    /// [`next_block`]: Self::next_block
    #[inline]
    pub fn in_current_epoch(&self) -> bool {
        self.epoch == Some(self.header().io_epoch.load(Acquire))
    }

    /// The header.
    #[inline]
    pub fn header(&self) -> &Header {
        self.seg.header()
    }

    /// The mapped segment.
    pub fn segment(&self) -> &Segment {
        &self.seg
    }

    /// Wake-up mechanism in use.
    pub fn mechanism(&self) -> Mechanism {
        self.waiter.mechanism()
    }

    /// Driver's input delay (the daemon's processing window beyond one buffer).
    pub fn input_delay_frames(&self) -> u32 {
        self.input_delay as u32
    }

    /// Publish liveness. Call at least every few ms (every cycle is fine).
    #[inline]
    pub fn heartbeat(&self) {
        self.header()
            .daemon_heartbeat
            .store(clock::now_ticks(), Release);
    }

    /// True if the driver ran an IO cycle within `max_age`.
    pub fn driver_alive(&self, max_age: Duration) -> bool {
        let hb = self.header().driver_heartbeat.load(Relaxed);
        hb != 0
            && clock::ticks_to_ns(clock::now_ticks().saturating_sub(hb)) < max_age.as_nanos() as u64
    }

    /// Block until the driver signals a new cycle (or epoch), or `timeout`.
    /// Returns true if woken by the driver. Aligns the daemon to the driver's
    /// IO cycle: call it at the top of each loop iteration.
    ///
    /// If os_sync waits keep running to their timeout although the driver
    /// did bump `cycle_seq` (wake-ups not delivered, e.g. a future sandbox
    /// change), the link switches to polling every [`FALLBACK_POLL`] after
    /// [`MISSED_WAKES_BEFORE_FALLBACK`] consecutive misses.
    #[inline]
    pub fn wait(&mut self, timeout: Duration) -> bool {
        let h = self.seg.header();
        let t0 = clock::now_ticks();
        let woke = self
            .waiter
            .wait(&h.cycle_seq, &h.daemon_waiting, self.seen_seq, timeout);
        self.seen_seq = h.cycle_seq.load(Acquire);
        if woke && self.waiter.mechanism() == Mechanism::OsSync {
            let waited = clock::ticks_to_ns(clock::now_ticks() - t0);
            if waited >= timeout.as_nanos() as u64 {
                self.missed_wakes += 1;
                if self.missed_wakes >= MISSED_WAKES_BEFORE_FALLBACK {
                    self.waiter = Waiter::new(WakeMode::Poll {
                        interval: FALLBACK_POLL,
                    });
                }
            } else {
                self.missed_wakes = 0;
            }
        }
        woke
    }

    /// Next span to process, at most `max_frames` long, or `None` if the
    /// daemon is caught up. Handles epoch changes (sample-time restarts),
    /// record-only clocking and overruns.
    ///
    /// On adopting an epoch (first call, IO restart, or a daemon joining a running driver)
    /// the cursor starts at the driver's next read position (input time - input delay,
    /// clamped to the driver's written output), so the driver's first read of daemon data
    /// is this daemon's fresh output (X068).
    ///
    /// After an IO restart the `to_daemon` ring still holds the previous epoch's DAW output; the
    /// frames of the new epoch below the DAW's first write read as silence because the driver
    /// zero-fills that gap before it publishes the write (`ShmLink::WriteOutput`, modelled by
    /// [`DriverSim::write_output`](crate::sim::DriverSim::write_output)), so the old audio is never
    /// processed (X069). The driver relies on this daemon only from the `from_daemon` write
    /// position it first observes in an epoch (`validFrom_`): adopting the epoch at its wake,
    /// before the first IO cycle (the RT loop's [`wait`](Self::wait) returns on the driver's
    /// `BeginEpoch` signal), lets it rely on the daemon from the first read; adopting it only after
    /// the DAW's first write costs a fallback to loopback until the driver's recovery
    /// ([`RECOVER_FRAMES`](crate::sim::RECOVER_FRAMES) frames, then a crossfade).
    ///
    /// So the daemon does not race the driver's first IO cycle at an IO restart, it adopts the
    /// next epoch ahead (X069): once the driver's IO stops (`io_running` 1 -> 0 within the
    /// adopted epoch, the HAL's StopIO), it publishes `from_daemon` epoch + 1 at write position
    /// 0 and produces nothing more for the stopped epoch. StartIO's `BeginEpoch` makes that the
    /// current epoch, so the driver's first read (entirely before sample time 0) already observes
    /// the daemon at 0 and relies on it from the start, however late the daemon wakes; the
    /// daemon then continues contiguously from 0. If the next epoch turns out to be another one
    /// (two `BeginEpoch`s, e.g. a rate change while stopped), the published one never matches
    /// and the daemon adopts as usual. The first StartIO after an attach (IO never seen running)
    /// relies on the epoch's wake.
    pub fn next_block(&mut self, max_frames: usize) -> Option<Block> {
        let h = self.seg.header();
        let e = h.io_epoch.load(Acquire);
        let w = h.to_daemon.write_time.load(Acquire);
        let it = h.input_time.load(Acquire);
        let record_only = it > w;

        if self.epoch != Some(e) {
            // New driver IO session (or first attach, possibly mid-epoch).
            self.epoch = Some(e);
            self.seen_running = h.io_running.load(Acquire) != 0;
            if self.prepublished.take() == Some(e) {
                // published ahead at write position 0 (the driver may already rely on it)
                self.cursor = 0;
            } else {
                self.cursor = if record_only {
                    w.max(it - self.input_delay)
                } else {
                    join_cursor(w, it, self.input_delay)
                };
                h.from_daemon.write_time.store(self.cursor, Release);
                h.from_daemon.epoch.store(e, Release);
            }
        } else if self.prepublished.is_some() {
            // the stopped epoch is over for us, unless its IO runs again without a new epoch
            // (not something the driver does): then take the publication back
            if h.io_running.load(Acquire) != 0 && h.io_epoch.load(Acquire) == e {
                self.prepublished = None;
                h.from_daemon.write_time.store(self.cursor, Release);
                h.from_daemon.epoch.store(e, Release);
            }
            return None;
        } else if h.io_running.load(Acquire) != 0 {
            self.seen_running = true;
        } else if self.seen_running {
            // StopIO: the next StartIO begins epoch e + 1 at sample time 0
            let next = e.wrapping_add(1);
            h.from_daemon.write_time.store(0, Release);
            h.from_daemon.epoch.store(next, Release);
            self.prepublished = Some(next);
            return None;
        }

        let target = if record_only {
            let nf = h.input_frames.load(Relaxed) as i64;
            w.max(it - self.input_delay + 2 * nf)
        } else {
            w
        };
        if target - self.cursor > MAX_LAG_FRAMES {
            h.to_daemon.overruns.fetch_add(1, Relaxed);
            self.cursor = target - RESYNC_BACKLOG_FRAMES;
        }
        if target <= self.cursor || max_frames == 0 {
            return None;
        }
        let frames = ((target - self.cursor) as usize).min(max_frames);
        let input_frames = (w - self.cursor).clamp(0, frames as i64) as usize;
        Some(Block {
            epoch: e,
            start: self.cursor,
            frames,
            input_frames,
        })
    }

    /// Copy channel `ch` of the driver's output (X32 "card in") for `block`
    /// into `dst` (`dst.len()` frames, at most `block.frames`); record-only
    /// frames read as silence.
    #[inline]
    pub fn read_input(&self, block: &Block, ch: usize, dst: &mut [f32]) {
        let n = dst.len().min(block.frames);
        let real = block.input_frames.min(n);
        self.to.read(ch, block.start, &mut dst[..real]);
        dst[real..n].fill(0.0);
    }

    /// Write channel `ch` of the daemon's output (X32 "card out", what the
    /// DAW records) for `block` from `src` (at most `block.frames`).
    #[inline]
    pub fn write_output(&self, block: &Block, ch: usize, src: &[f32]) {
        let n = src.len().min(block.frames);
        self.from.write(ch, block.start, &src[..n]);
    }

    /// Publish `block` (all channels written) to the driver.
    #[inline]
    pub fn commit(&mut self, block: &Block) {
        if self.epoch != Some(block.epoch) || block.start != self.cursor {
            return; // stale block (epoch changed or resynced meanwhile)
        }
        let h = self.seg.header();
        self.cursor = block.end();
        h.from_daemon.write_time.store(self.cursor, Release);
        h.to_daemon
            .read_time
            .store(block.start + block.input_frames as i64, Relaxed);
    }

    /// Relaxed snapshot of the counters.
    pub fn stats(&self) -> Stats {
        let h = self.header();
        Stats {
            epoch: h.io_epoch.load(Relaxed),
            sample_rate: h.sample_rate.load(Relaxed),
            overruns: h.to_daemon.overruns.load(Relaxed),
            underruns: h.from_daemon.underruns.load(Relaxed),
            loopback_active: h.loopback_active.load(Relaxed) != 0,
            cursor: self.cursor,
        }
    }
}

/// Where the daemon starts producing output when it adopts an epoch whose driver writes
/// `to_daemon` (`w` = its write end, `it` = the end of the driver's latest read, `delay` = the
/// driver's input delay): the driver's next read position, `it - delay` (X068).
///
/// The daemon's output for sample time `s` is its processing of input `s`: engine blocks run
/// in place inside the input-delay window, so the engine latency on the ring is zero (X024)
/// and the read position is also the first output the driver will still read. Starting later
/// (the old `w - 512`) left the driver's next read (one buffer + the input delay before `w`)
/// to zeros or stale ring content that the driver did not count as an underrun; starting
/// earlier only processes frames nobody reads. Clamped to `[w - MAX_LAG_FRAMES, w]` (input
/// still in the ring, no overrun on the first block) and to sample time 0 (an epoch's first
/// read starts there or before it).
fn join_cursor(w: i64, it: i64, delay: i64) -> i64 {
    (it - delay).max(w - MAX_LAG_FRAMES).min(w).max(0)
}

impl Drop for DaemonLink {
    /// Detach: zero heartbeat so the driver switches to loopback immediately.
    fn drop(&mut self) {
        let h = self.header();
        h.daemon_heartbeat.store(0, Release);
        h.daemon_pid.store(0, Release);
    }
}
