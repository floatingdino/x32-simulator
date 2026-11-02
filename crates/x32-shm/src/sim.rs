//! Rust port of the driver's `ShmLink` real-time logic, for tests, benches
//! and the wake-latency measurement without the C++ driver. Behaviour must
//! match `driver/src/ShmLink.cpp`; the cross-process test
//! (`tests/cpp_selftest.rs`) exercises the real C++ code against
//! [`crate::DaemonLink`], and `tests/driversim_equiv.rs` runs one deterministic script
//! (joins, stalls, resyncs, IO restarts) through both and compares every input sample.
//!
//! Modelled since X069 (before, `read_input` switched to the daemon's ring the moment the
//! daemon was alive on the epoch, and `write_output` left gaps holding old ring content):
//!
//! - `WriteOutput` zero-fills the gap since its last write, so at an IO restart the frames
//!   below the DAW's first write of the new epoch read as silence, never the previous epoch's
//!   audio; channels the HAL did not supply are zeroed.
//! - `ReadInput` source selection: on (re)connecting to a daemon (first observation on the
//!   epoch, other pid, `write_time` going back or jumping more than [`MAX_DAEMON_JUMP_FRAMES`]
//!   plus one buffer) only daemon data from its `write_time` at that moment counts
//!   (`validFrom_`); a block is the daemon's only if all of it is valid and written. Once
//!   relied on, a failing block falls back to loopback (counted as an underrun when the daemon
//!   is alive and the block is at or after sample 0); falling back is only undone after
//!   [`RECOVER_FRAMES`] consecutive good frames. Switches are linear [`FADE_FRAMES`]-frame
//!   crossfades; frames the daemon never delivered hold its last sample while fading out.
//!   At an epoch's first read the source is the daemon if it is alive then (gain 1), else
//!   loopback.
//!
//! Not modelled: the per-cycle read cache for a second HAL client (one client per cycle here)
//! and the delay sweep's slack statistics beyond [`DriverStats::min_slack`].

use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64};

use crate::clock;
use crate::layout::{
    CHANNELS, FROM_DAEMON_OFFSET, HEARTBEAT_TIMEOUT_NS, RING_FRAMES, RING_GUARD_FRAMES,
    TO_DAEMON_OFFSET,
};
use crate::ring::Ring;
use crate::segment::Segment;
use crate::wake;

/// `ShmLink::kFadeFrames`: crossfade length between daemon and fallback input.
pub const FADE_FRAMES: u32 = 128;
/// `ShmLink::kRecoverFrames`: consecutive on-time daemon frames before fading back to it.
pub const RECOVER_FRAMES: u64 = 1024;
/// `ShmLink::kMaxDaemonJumpFrames`: a larger `from_daemon.write_time` jump (plus one IO
/// buffer) between two reads is a daemon resync.
pub const MAX_DAEMON_JUMP_FRAMES: i64 = 2048;

/// `ShmLink::Stats`: the driver's own counters (relaxed snapshot).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DriverStats {
    /// Crossfades daemon -> fallback.
    pub to_fallback: u64,
    /// Crossfades fallback -> daemon.
    pub to_daemon: u64,
    /// Blocks the daemon was relied on but late (also in `from_daemon.underruns`).
    pub underrun_blocks: u64,
    /// Daemon data discontinuities detected (reconnects after the first).
    pub resyncs: u64,
    /// Output gaps zero-filled in `to_daemon`.
    pub gap_fills: u64,
    /// Smallest margin (frames) of daemon data beyond a read while the daemon was the source
    /// (`i64::MAX` if not measured).
    pub min_slack: i64,
}

/// The IO thread's input-selection state (`ShmLink`'s `stateEpoch_ .. held_`). Kept in
/// atomics (relaxed, one writer: the IO thread) so a [`DriverSim`] can be shared between
/// threads; loaded into a [`State`] for a read and stored back after it.
struct StateCell {
    epoch: AtomicU32,
    valid: AtomicBool,
    connected: AtomicBool,
    target: AtomicBool,
    gain: AtomicU32,
    healthy: AtomicU64,
    valid_from: AtomicI64,
    last_wt: AtomicI64,
    last_pid: AtomicU64,
    held: [AtomicU32; CHANNELS],
}

#[derive(Clone, Copy)]
struct State {
    epoch: u32,
    valid: bool,
    connected: bool,
    target: bool,
    gain: f32,
    healthy: u64,
    valid_from: i64,
    last_wt: i64,
    last_pid: u64,
    held: [f32; CHANNELS],
}

impl StateCell {
    fn new() -> Self {
        Self {
            epoch: AtomicU32::new(0),
            valid: AtomicBool::new(false),
            connected: AtomicBool::new(false),
            target: AtomicBool::new(false),
            gain: AtomicU32::new(0),
            healthy: AtomicU64::new(0),
            valid_from: AtomicI64::new(0),
            last_wt: AtomicI64::new(0),
            last_pid: AtomicU64::new(0),
            held: std::array::from_fn(|_| AtomicU32::new(0)),
        }
    }

    fn load(&self) -> State {
        State {
            epoch: self.epoch.load(Relaxed),
            valid: self.valid.load(Relaxed),
            connected: self.connected.load(Relaxed),
            target: self.target.load(Relaxed),
            gain: f32::from_bits(self.gain.load(Relaxed)),
            healthy: self.healthy.load(Relaxed),
            valid_from: self.valid_from.load(Relaxed),
            last_wt: self.last_wt.load(Relaxed),
            last_pid: self.last_pid.load(Relaxed),
            held: std::array::from_fn(|c| f32::from_bits(self.held[c].load(Relaxed))),
        }
    }

    fn store(&self, s: &State) {
        self.epoch.store(s.epoch, Relaxed);
        self.valid.store(s.valid, Relaxed);
        self.connected.store(s.connected, Relaxed);
        self.target.store(s.target, Relaxed);
        self.gain.store(s.gain.to_bits(), Relaxed);
        self.healthy.store(s.healthy, Relaxed);
        self.valid_from.store(s.valid_from, Relaxed);
        self.last_wt.store(s.last_wt, Relaxed);
        self.last_pid.store(s.last_pid, Relaxed);
        for (a, v) in self.held.iter().zip(s.held) {
            a.store(v.to_bits(), Relaxed);
        }
    }
}

#[derive(Default)]
struct Counters {
    to_fallback: AtomicU64,
    to_daemon: AtomicU64,
    underrun_blocks: AtomicU64,
    resyncs: AtomicU64,
    gap_fills: AtomicU64,
    min_slack: AtomicI64,
}

/// Driver role on a [`Segment`].
pub struct DriverSim {
    seg: Segment,
    to: Ring,
    from: Ring,
    timeout_ticks: u64,
    state: StateCell,
    counters: Counters,
}

impl DriverSim {
    /// Take the driver role on `seg` and start epoch 1.
    pub fn new(seg: Segment, sample_rate: u32) -> Self {
        // SAFETY: fixed layout offsets inside the segment.
        let (to, from) = unsafe {
            (
                Ring::new(seg.base().add(TO_DAEMON_OFFSET)),
                Ring::new(seg.base().add(FROM_DAEMON_OFFSET)),
            )
        };
        let sim = Self {
            seg,
            to,
            from,
            timeout_ticks: clock::ns_to_ticks(HEARTBEAT_TIMEOUT_NS),
            state: StateCell::new(),
            counters: Counters::default(),
        };
        sim.counters.min_slack.store(i64::MAX, Relaxed);
        sim.seg
            .header()
            .driver_pid
            .store(std::process::id() as u64, Release);
        sim.begin_epoch(sample_rate);
        sim
    }

    /// The segment.
    pub fn segment(&self) -> &Segment {
        &self.seg
    }

    /// `ShmLink::GetStats`.
    pub fn stats(&self) -> DriverStats {
        let c = &self.counters;
        DriverStats {
            to_fallback: c.to_fallback.load(Relaxed),
            to_daemon: c.to_daemon.load(Relaxed),
            underrun_blocks: c.underrun_blocks.load(Relaxed),
            resyncs: c.resyncs.load(Relaxed),
            gap_fills: c.gap_fills.load(Relaxed),
            min_slack: c.min_slack.load(Relaxed),
        }
    }

    /// Whether the last read's target source is the daemon (`ShmLink::target_`; the header's
    /// `loopback_active` is its negation).
    pub fn daemon_is_source(&self) -> bool {
        self.state.target.load(Relaxed)
    }

    /// The daemon's weight in the input after the last read (`ShmLink::gain_`: 1 = daemon only,
    /// 0 = loopback only, in between while crossfading).
    pub fn daemon_weight(&self) -> f32 {
        f32::from_bits(self.state.gain.load(Relaxed))
    }

    /// `ShmLink::BeginEpoch`.
    pub fn begin_epoch(&self, sample_rate: u32) {
        let h = self.seg.header();
        h.sample_rate.store(sample_rate, Relaxed);
        h.to_daemon.write_time.store(0, Relaxed);
        h.input_time.store(0, Relaxed);
        let next = h.io_epoch.load(Relaxed).wrapping_add(1);
        h.to_daemon.epoch.store(next, Release);
        h.io_epoch.store(next, Release);
        self.signal();
    }

    /// `ShmLink::SetRunning`.
    pub fn set_running(&self, running: bool) {
        self.seg.header().io_running.store(running as u32, Release);
    }

    fn signal(&self) {
        let h = self.seg.header();
        wake::signal(&h.cycle_seq, &h.daemon_waiting);
    }

    /// `ShmLink::DaemonAlive`.
    pub fn daemon_alive(&self) -> bool {
        let hb = self.seg.header().daemon_heartbeat.load(Acquire);
        if hb == 0 {
            return false;
        }
        let now = clock::now_ticks();
        now < hb || now - hb < self.timeout_ticks
    }

    /// `ShmLink::WriteOutput`: DAW output (interleaved) for `[t, t+frames)`. A gap since the
    /// previous write (IO start, skipped cycles) is zero-filled first, so neither loopback nor
    /// the daemon reads stale audio there.
    pub fn write_output(&self, t: i64, interleaved: &[f32], frames: usize, channels: usize) {
        if frames == 0 {
            return;
        }
        let wt = self.seg.header().to_daemon.write_time.load(Relaxed);
        if t > wt {
            let gap = (t - wt).min(RING_FRAMES as i64);
            for s in t - gap..t {
                for c in 0..CHANNELS {
                    self.to.set(c, s, 0.0);
                }
            }
            self.counters.gap_fills.fetch_add(1, Relaxed);
        }
        self.write_output_raw(t, interleaved, frames, channels);
    }

    /// [`write_output`](Self::write_output) without the gap fill: a driver that leaves old
    /// ring content below its writes (tests of the daemon's own stale-data guard).
    pub(crate) fn write_output_raw(
        &self,
        t: i64,
        interleaved: &[f32],
        frames: usize,
        channels: usize,
    ) {
        if frames == 0 {
            return;
        }
        let h = self.seg.header();
        let wt = h.to_daemon.write_time.load(Relaxed);
        let chans = channels.min(CHANNELS);
        // frames beyond the ring length would overwrite themselves: keep the tail
        let skip = frames.saturating_sub(RING_FRAMES);
        for f in skip..frames {
            let s = t + f as i64;
            for c in 0..CHANNELS {
                let v = if c < chans {
                    interleaved[f * channels + c]
                } else {
                    0.0
                };
                self.to.set(c, s, v);
            }
        }
        let end = t + frames as i64;
        if end > wt {
            h.to_daemon.write_time.store(end, Release);
        }
        h.driver_heartbeat.store(clock::now_ticks(), Relaxed);
        self.signal();
    }

    /// Copy frames `[s0, s0 + frames)` whose sample time lies in `[lo, hi)` from `ring`, zero
    /// the others (`RingToInterleavedClipped`).
    #[allow(clippy::too_many_arguments)]
    fn copy_clipped(
        ring: &Ring,
        lo: i64,
        hi: i64,
        s0: i64,
        frames: usize,
        out: &mut [f32],
        channels: usize,
        chans: usize,
    ) {
        for f in 0..frames {
            let s = s0 + f as i64;
            let dst = &mut out[f * channels..(f + 1) * channels];
            if s < lo || s >= hi {
                dst.fill(0.0);
                continue;
            }
            for (c, d) in dst.iter_mut().enumerate() {
                *d = if c < chans { ring.get(c, s) } else { 0.0 };
            }
        }
    }

    /// `ShmLink::ResetInputState`: sample time restarted; the first `delay` frames of input
    /// are silence in both sources, so the starting source is chosen without a fade.
    fn reset_input_state(&self, epoch: u32) -> State {
        let alive = self.daemon_alive();
        State {
            epoch,
            valid: true,
            connected: false,
            target: alive,
            gain: if alive { 1.0 } else { 0.0 },
            healthy: if alive { RECOVER_FRAMES } else { 0 },
            valid_from: i64::MAX,
            last_wt: 0,
            last_pid: 0,
            held: [0.0; CHANNELS],
        }
    }

    /// `ShmLink::ReadInput`: DAW input (interleaved) for `[t, t+frames)`: the daemon's output
    /// or the loopback fallback, crossfaded (see the module doc).
    pub fn read_input(&self, t: i64, out: &mut [f32], frames: usize, channels: usize) {
        let h = self.seg.header();
        let out = &mut out[..frames * channels];
        let epoch = h.io_epoch.load(Acquire);
        let delay = h.input_delay_frames as i64;
        let src = t - delay;
        let end = t + frames as i64;
        let src_end = src + frames as i64;
        h.input_frames.store(frames as u32, Relaxed);
        h.input_time.store(end, Release);

        let mut st = self.state.load();
        if !st.valid || epoch != st.epoch {
            st = self.reset_input_state(epoch);
        }
        let ctr = &self.counters;

        // ---- observe the daemon ----
        let alive = self.daemon_alive();
        let mut ready = false;
        let mut dwt = 0i64;
        if alive && h.from_daemon.epoch.load(Acquire) == epoch {
            dwt = h.from_daemon.write_time.load(Acquire);
            let pid = h.daemon_pid.load(Relaxed);
            if !st.connected
                || pid != st.last_pid
                || dwt < st.last_wt
                || dwt - st.last_wt > MAX_DAEMON_JUMP_FRAMES + frames as i64
            {
                // (re)connected, restarted or resynced: only data written from now on is
                // known to be contiguous
                if st.connected {
                    ctr.resyncs.fetch_add(1, Relaxed);
                }
                st.valid_from = dwt;
                st.connected = true;
            }
            st.last_wt = dwt;
            st.last_pid = pid;
            ready = true;
        } else {
            st.connected = false;
        }
        let d_lo = st
            .valid_from
            .max(dwt - RING_FRAMES as i64 + RING_GUARD_FRAMES as i64)
            .max(0);
        let block_ok = ready && src.max(0) >= d_lo && src_end <= dwt;

        // ---- choose the target source ----
        if src_end > 0 {
            st.healthy = if block_ok {
                st.healthy + frames as u64
            } else {
                0
            };
            if st.target && !block_ok {
                st.target = false;
                ctr.to_fallback.fetch_add(1, Relaxed);
                if alive && src >= 0 {
                    h.from_daemon.underruns.fetch_add(1, Relaxed);
                    ctr.underrun_blocks.fetch_add(1, Relaxed);
                }
            } else if !st.target && block_ok && st.healthy >= RECOVER_FRAMES {
                st.target = true;
                ctr.to_daemon.fetch_add(1, Relaxed);
            }
        }
        h.loopback_active.store(u32::from(!st.target), Relaxed);
        if st.target && block_ok && src >= 0 {
            ctr.min_slack.fetch_min(dwt - src_end, Relaxed);
        }

        // ---- render ----
        let lwt = h.to_daemon.write_time.load(Acquire);
        let l_lo = (lwt - RING_FRAMES as i64 + RING_GUARD_FRAMES as i64).max(0);
        let chans = channels.min(CHANNELS);
        if st.target && st.gain >= 1.0 {
            // steady daemon: block_ok holds, straight copy
            Self::copy_clipped(&self.from, d_lo, dwt, src, frames, out, channels, chans);
            if frames > 0 {
                let last = &out[(frames - 1) * channels..];
                st.held[..chans].copy_from_slice(&last[..chans]);
            }
        } else if !st.target && st.gain <= 0.0 {
            // steady fallback: loopback where the DAW wrote output, else silence
            Self::copy_clipped(&self.to, l_lo, lwt, src, frames, out, channels, chans);
        } else {
            // crossfade, per frame
            let step = 1.0f32 / FADE_FRAMES as f32;
            let mut g = st.gain;
            for f in 0..frames {
                let s = src + f as i64;
                let d_ok = ready && s >= d_lo && s < dwt;
                let l_ok = s >= l_lo && s < lwt;
                g = if st.target {
                    (g + step).min(1.0)
                } else {
                    (g - step).max(0.0)
                };
                let o = &mut out[f * channels..(f + 1) * channels];
                for (c, (oc, held)) in o.iter_mut().zip(st.held.iter_mut()).enumerate().take(chans)
                {
                    if d_ok {
                        *held = self.from.get(c, s);
                    }
                    let l = if l_ok { self.to.get(c, s) } else { 0.0 };
                    *oc = l + g * (*held - l);
                }
                o[chans..].fill(0.0);
            }
            st.gain = g;
        }

        if ready {
            h.from_daemon.read_time.store(src_end, Relaxed);
        }
        // record-only (no output IO feeding to_daemon): our reads are the daemon's clock
        if alive && lwt < end {
            self.signal();
        }
        h.driver_heartbeat.store(clock::now_ticks(), Relaxed);
        self.state.store(&st);
    }
}
