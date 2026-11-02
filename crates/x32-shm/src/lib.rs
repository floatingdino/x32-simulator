//! Daemon side of the driver<->daemon shared-memory transport.
//!
//! Forked from wing-simulator wing-shm @ 957b406 (32x32 channels, shm name `/x32sim.audio.v1`,
//! magic `'X32S'`; the C header is `driver/include/x32_shm.h`, X020).
//!
//! The X32 Simulator HAL driver (`driver/`, C++) and the `x32-sim` daemon
//! exchange 32x32 channels of f32 audio through the POSIX shm object
//! [`SHM_NAME`]. The layout is defined in `driver/include/x32_shm.h` and
//! mirrored byte-for-byte in [`layout`] (checked at compile time on both sides
//! and by `tests/layout.rs`, which compiles the C header).
//!
//! - [`Segment`]: attach/create/validate the mapping (non-RT), matching the
//!   driver's `ShmLink::Open` semantics.
//! - [`DaemonLink`]: the real-time API. [`DaemonLink::wait`] aligns the daemon
//!   to the driver's IO cycle; [`DaemonLink::next_block`],
//!   [`DaemonLink::read_input`], [`DaemonLink::write_output`] and
//!   [`DaemonLink::commit`] are wait-free (atomics + memcpy, no allocation,
//!   locks or syscalls).
//! - [`wake`]: cross-process wake-up via `os_sync_wait_on_address` (shared),
//!   with nanosleep polling as fallback.
//! - [`sim::DriverSim`]: Rust port of the driver's ring logic for tests.
//!
//! Run the reference daemon with `cargo run -p x32-shm --example gain_client`.

pub mod clock;
mod daemon;
pub mod layout;
mod ring;
mod segment;
pub mod sim;
pub mod wake;

pub use daemon::{
    Block, DaemonLink, Stats, FALLBACK_POLL, MAX_LAG_FRAMES, MISSED_WAKES_BEFORE_FALLBACK,
    RESYNC_BACKLOG_FRAMES,
};
pub use layout::{Header, LayoutError, CHANNELS, RING_FRAMES, SHM_NAME, VERSION};
pub use segment::{Error, OpenOptions, RingStatus, Segment, Status};
pub use wake::{Mechanism, Waiter, WakeMode};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::{DriverSim, RECOVER_FRAMES};
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering::{Relaxed, SeqCst};
    use std::time::Duration;

    /// Unique shm name, unlinked on drop.
    struct TmpName(String);
    impl TmpName {
        fn new() -> Self {
            static N: AtomicUsize = AtomicUsize::new(0);
            let n = format!("/wst.{}.{}", std::process::id(), N.fetch_add(1, SeqCst));
            let _ = Segment::unlink(&n);
            Self(n)
        }
    }
    impl Drop for TmpName {
        fn drop(&mut self) {
            let _ = Segment::unlink(&self.0);
        }
    }

    fn create() -> OpenOptions {
        OpenOptions {
            create: true,
            ..Default::default()
        }
    }

    const BUF: usize = 128;
    const GAIN: f32 = -0.5;

    fn sig(c: usize, s: i64) -> f32 {
        ((s * 7 + c as i64 * 131) % 1000) as f32 / 1000.0 - 0.5
    }

    fn daemon_process(link: &mut DaemonLink, gain: f32) -> usize {
        let mut buf = [0.0f32; 256];
        let mut n = 0;
        while let Some(b) = link.next_block(buf.len()) {
            for ch in 0..CHANNELS {
                let x = &mut buf[..b.frames];
                link.read_input(&b, ch, x);
                x.iter_mut().for_each(|v| *v *= gain);
                link.write_output(&b, ch, x);
            }
            link.commit(&b);
            n += b.frames;
        }
        n
    }

    /// One simulated HAL cycle at `now`: ReadInput(now-BUF), WriteMix(now+BUF),
    /// then the daemon runs. Returns (checked, mismatched) input frames.
    fn cycle(
        drv: &DriverSim,
        link: Option<&mut DaemonLink>,
        now: i64,
        first_written: i64,
        expect_gain: f32,
        output: bool,
    ) -> (usize, usize) {
        let mut io = vec![0.0f32; BUF * CHANNELS];
        let delay = drv.segment().header().input_delay_frames as i64;
        let ti = now - BUF as i64;
        drv.read_input(ti, &mut io, BUF, CHANNELS);
        let (mut checked, mut bad) = (0, 0);
        for f in 0..BUF {
            let src = ti + f as i64 - delay;
            if src < first_written {
                continue;
            }
            checked += 1;
            let ok = (0..CHANNELS).all(|c| {
                let want = if output {
                    expect_gain * sig(c, src)
                } else {
                    0.0
                };
                (io[f * CHANNELS + c] - want).abs() < 1e-6
            });
            bad += !ok as usize;
        }
        if output {
            let to = now + BUF as i64;
            for f in 0..BUF {
                for c in 0..CHANNELS {
                    io[f * CHANNELS + c] = sig(c, to + f as i64);
                }
            }
            drv.write_output(to, &io, BUF, CHANNELS);
        }
        if let Some(l) = link {
            l.heartbeat();
            daemon_process(l, GAIN);
        }
        (checked, bad)
    }

    #[test]
    fn open_semantics() {
        let name = TmpName::new();
        assert!(matches!(
            Segment::open(&name.0, &OpenOptions::default()),
            Err(Error::NotFound)
        ));
        let a = Segment::open(&name.0, &create()).unwrap();
        assert!(a.created());
        let b = Segment::open(&name.0, &OpenOptions::default()).unwrap();
        assert!(!b.created());
        assert_eq!(a.header().segment_id, b.header().segment_id);
        assert!(b.is_current());
        assert!(matches!(
            Segment::open("/this-name-is-way-too-long-for-pshm", &create()),
            Err(Error::BadName)
        ));

        // Unlink + recreate (what the driver does on a version change):
        // old mappings detect it.
        Segment::unlink(&name.0).unwrap();
        assert!(!b.is_current());
        let c = Segment::open(&name.0, &create()).unwrap();
        assert!(c.created() && c.is_current() && !a.is_current());
    }

    #[test]
    fn incompatible_version_is_rejected_or_replaced() {
        let name = TmpName::new();
        let old = Segment::open(&name.0, &create()).unwrap();
        // Pretend it is a v1 segment.
        // SAFETY: test-only write to the version field of our own mapping.
        unsafe {
            let p = old
                .base()
                .add(std::mem::offset_of!(Header, version))
                .cast::<u32>();
            p.write_volatile(1);
        }
        assert!(matches!(
            Segment::open(&name.0, &create()),
            Err(Error::Incompatible(LayoutError::Version(1)))
        ));
        let opts = OpenOptions {
            replace_incompatible: true,
            ..Default::default()
        };
        let new = Segment::open(&name.0, &opts).unwrap();
        assert!(new.created());
        assert_eq!(new.header().version, VERSION);
        assert!(!old.is_current());
    }

    #[test]
    fn loopback_then_daemon_gain_roundtrip() {
        let name = TmpName::new();
        let drv = DriverSim::new(Segment::open(&name.0, &create()).unwrap(), 48_000);

        // No daemon: loopback.
        let mut tot = (0, 0);
        for k in 0..100 {
            let r = cycle(&drv, None, k * BUF as i64, BUF as i64, 1.0, true);
            tot = (tot.0 + r.0, tot.1 + r.1);
        }
        assert!(tot.0 > 0 && tot.1 == 0, "{tot:?}");

        // Daemon attached (second mapping of the same name).
        let mut link =
            DaemonLink::attach(&name.0, &OpenOptions::default(), WakeMode::Auto).unwrap();
        assert!(drv.daemon_alive());
        drv.begin_epoch(48_000);
        // the epoch's wake: the daemon adopts it before the first IO cycle, so the driver's
        // first observation of it (validFrom_) is at sample time 0
        daemon_process(&mut link, GAIN);
        let mut tot = (0, 0);
        for k in 0..200 {
            let r = cycle(
                &drv,
                Some(&mut link),
                k * BUF as i64,
                BUF as i64,
                GAIN,
                true,
            );
            tot = (tot.0 + r.0, tot.1 + r.1);
        }
        assert!(tot.0 > 0 && tot.1 == 0, "{tot:?}");
        let st = link.stats();
        assert_eq!(
            (st.underruns, st.overruns, st.loopback_active),
            (0, 0, false)
        );

        // IO restart: sample time back to 0, daemon follows (at the epoch's wake).
        drv.begin_epoch(44_100);
        daemon_process(&mut link, GAIN);
        let mut tot = (0, 0);
        for k in 0..100 {
            let r = cycle(
                &drv,
                Some(&mut link),
                k * BUF as i64,
                BUF as i64,
                GAIN,
                true,
            );
            tot = (tot.0 + r.0, tot.1 + r.1);
        }
        assert!(tot.0 > 0 && tot.1 == 0, "{tot:?}");
        assert_eq!(link.stats().sample_rate, 44_100);
        assert_eq!(link.stats().underruns, 0);

        // Detach -> loopback immediately.
        drop(link);
        assert!(!drv.daemon_alive());
    }

    /// X067: a daemon attaching to a running driver (mid-epoch) quietly, building for a few
    /// cycles, then heartbeating only once it adopted the epoch: no underrun at the start
    /// (the old order, heartbeat at the attach / before the first next_block, cost one per
    /// cycle until the daemon's first output).
    #[test]
    fn quiet_attach_mid_epoch_starts_without_underruns() {
        let name = TmpName::new();
        let drv = DriverSim::new(Segment::open(&name.0, &create()).unwrap(), 48_000);
        drv.set_running(true);
        for k in 0..50 {
            cycle(&drv, None, k * BUF as i64, 0, 1.0, true);
        }
        let mut link =
            DaemonLink::attach_quiet(&name.0, &OpenOptions::default(), WakeMode::Auto).unwrap();
        assert!(!drv.daemon_alive(), "quiet: still loopback");
        assert!(!link.in_current_epoch());
        // the console build: the driver keeps cycling in loopback
        for k in 50..60 {
            cycle(&drv, None, k * BUF as i64, 0, 1.0, true);
        }
        assert_eq!(link.stats().underruns, 0);
        // the RT loop: heartbeat only in the current epoch, then process (service
        // heartbeats per block)
        let mut alive_at = None;
        for k in 60..200 {
            if link.in_current_epoch() {
                link.heartbeat();
            }
            if daemon_process(&mut link, GAIN) > 0 {
                link.heartbeat();
            }
            if alive_at.is_none() && drv.daemon_alive() {
                alive_at = Some(k);
            }
            cycle(&drv, None, k * BUF as i64, 0, 1.0, true);
        }
        assert_eq!(alive_at, Some(60), "alive with its first output");
        assert!(link.in_current_epoch());
        let st = link.stats();
        assert_eq!(
            (st.underruns, st.overruns, st.loopback_active),
            (0, 0, false)
        );
        // an IO restart: not in the new epoch until the next next_block
        drv.begin_epoch(48_000);
        assert!(!link.in_current_epoch());
        assert!(link.next_block(64).is_none());
        assert!(link.in_current_epoch());
    }

    /// X068/X069: a daemon joining a running driver epoch (quiet attach, X067) starts at the
    /// driver's read position; with the driver's join semantics (X069: `DriverSim` = ShmLink)
    /// the DAW hears its own playback (loopback, bit-exact) until the daemon has delivered
    /// `RECOVER_FRAMES` frames on time from the first `write_time` the driver saw, then one
    /// `FADE_FRAMES` crossfade, then only the daemon's fresh output, bit-exact; never stale
    /// ring content, no underrun.
    #[test]
    fn mid_epoch_join_crossfades_to_fresh_output() {
        use crate::sim::{FADE_FRAMES, RECOVER_FRAMES};
        for buf in [64usize, 128, 512, 1024] {
            let name = TmpName::new();
            let drv = DriverSim::new(Segment::open(&name.0, &create()).unwrap(), 48_000);
            drv.set_running(true);
            let delay = drv.segment().header().input_delay_frames as i64;
            let n = buf as i64;
            let mut io = vec![0.0f32; buf * CHANNELS];
            // one HAL cycle at `now`: ReadInput(now - buf), WriteMix(now + buf); returns
            // (frames that were the DAW's loopback, frames that were the daemon's output),
            // bit-exact
            let mut cycle = |k: i64| -> (usize, usize) {
                let now = k * n;
                let ti = now - n;
                drv.read_input(ti, &mut io, buf, CHANNELS);
                let (mut lb, mut dm) = (0, 0);
                for f in 0..buf {
                    let src = ti + f as i64 - delay;
                    let v = &io[f * CHANNELS..(f + 1) * CHANNELS];
                    lb += (0..CHANNELS).all(|c| v[c] == sig(c, src)) as usize;
                    dm += (0..CHANNELS).all(|c| v[c] == GAIN * sig(c, src)) as usize;
                }
                let to = now + n;
                for f in 0..buf {
                    for c in 0..CHANNELS {
                        io[f * CHANNELS + c] = sig(c, to + f as i64);
                    }
                }
                drv.write_output(to, &io, buf, CHANNELS);
                (lb, dm)
            };
            for k in 0..40 {
                cycle(k);
            }
            let mut link =
                DaemonLink::attach_quiet(&name.0, &OpenOptions::default(), WakeMode::Auto).unwrap();
            // reads: loopback, then at most FADE_FRAMES mixed frames, then daemon to the end
            let (mut phase, mut mixed, mut switched_at) = (0, 0, None);
            let bound = 40 + 3 + (FADE_FRAMES as i64 + RECOVER_FRAMES as i64 + n - 1) / n;
            for k in 40..bound + 20 {
                if link.in_current_epoch() {
                    link.heartbeat();
                }
                if daemon_process(&mut link, GAIN) > 0 {
                    link.heartbeat();
                }
                let (lb, dm) = cycle(k);
                let mix = buf - lb - dm;
                if phase == 0 && lb < buf {
                    phase = 1;
                    switched_at = Some(k);
                }
                if phase == 1 && lb > 0 && mix == 0 && dm == 0 {
                    panic!("buf {buf}: back to loopback at cycle {k}");
                }
                if phase >= 1 {
                    mixed += mix;
                    if dm == buf {
                        phase = 2;
                    } else {
                        assert!(phase == 1, "buf {buf}: cycle {k} not the daemon's output");
                    }
                }
            }
            assert_eq!(phase, 2, "buf {buf}: never switched to the daemon");
            // the reads the fade spans (the rest of the switching read runs through the
            // crossfade path at gain 1: l + (d - l), within an ulp of the daemon's output)
            assert!(
                mixed <= (FADE_FRAMES as usize).max(buf),
                "buf {buf}: {mixed} crossfade frames"
            );
            let at = switched_at.unwrap();
            assert!(
                at <= bound,
                "buf {buf}: switched at cycle {at}, bound {bound}"
            );
            assert!(drv.daemon_is_source());
            let st = link.stats();
            assert_eq!((st.underruns, st.overruns), (0, 0), "buf {buf}");
            assert_eq!(drv.stats().to_daemon, 1, "buf {buf}");
        }
    }

    /// X069: at an IO restart the to_daemon ring still holds the previous epoch's DAW output
    /// below the new epoch's first write. The driver zero-fills that gap (`ShmLink::WriteOutput`,
    /// ported to `DriverSim::write_output`), so the daemon never processes the old audio and the
    /// DAW never records it, whether the daemon adopts the new epoch at its wake (before the first
    /// IO cycle) or only after the DAW's first write, at any buffer size. Without the gap fill
    /// (`write_output_raw`) the daemon does read it: the protection is the driver's.
    #[test]
    fn io_restart_never_processes_stale_ring_data() {
        const STALE: f32 = 0.875; // outside sig()'s range
                                  // the daemon: gain; returns the number of STALE input samples it processed
        fn process(link: &mut DaemonLink) -> usize {
            let mut x = [0.0f32; 256];
            let mut seen = 0;
            while let Some(b) = link.next_block(x.len()) {
                link.heartbeat();
                for ch in 0..CHANNELS {
                    let x = &mut x[..b.frames];
                    link.read_input(&b, ch, x);
                    seen += x.iter().filter(|&&v| v == STALE).count();
                    x.iter_mut().for_each(|v| *v *= GAIN);
                    link.write_output(&b, ch, x);
                }
                link.commit(&b);
            }
            seen
        }
        for gap_fill in [true, false] {
            for buf in [64usize, 128, 512, 1024] {
                for late in [false, true] {
                    let name = TmpName::new();
                    let drv = DriverSim::new(Segment::open(&name.0, &create()).unwrap(), 48_000);
                    drv.set_running(true);
                    let n = buf as i64;
                    let mut link =
                        DaemonLink::attach(&name.0, &OpenOptions::default(), WakeMode::Auto)
                            .unwrap();
                    let (mut seen, mut heard) = (0usize, 0usize);
                    let mut io = vec![0.0f32; buf * CHANNELS];
                    // epoch 1: the DAW plays STALE long enough to fill the whole ring
                    let stale = vec![STALE; buf * CHANNELS];
                    let mut k = 0;
                    while k * n < 2 * RING_FRAMES as i64 {
                        drv.read_input(k * n - n, &mut io, buf, CHANNELS);
                        drv.write_output(k * n + n, &stale, buf, CHANNELS);
                        process(&mut link);
                        k += 1;
                    }
                    // IO restart: StopIO, new epoch, StartIO
                    drv.begin_epoch(48_000);
                    if !late {
                        seen += process(&mut link);
                    }
                    let mut underruns_at_restart = link.stats().underruns;
                    let fallbacks_at_restart = drv.stats().to_fallback;
                    for k in 0..(4 * RING_FRAMES as i64 / n).max(40) {
                        let ti = k * n - n;
                        drv.read_input(ti, &mut io, buf, CHANNELS);
                        heard += io
                            .iter()
                            .filter(|&&v| v == STALE || v == GAIN * STALE)
                            .count();
                        let to = k * n + n;
                        for f in 0..buf {
                            for c in 0..CHANNELS {
                                io[f * CHANNELS + c] = sig(c, to + f as i64);
                            }
                        }
                        if gap_fill {
                            drv.write_output(to, &io, buf, CHANNELS);
                        } else {
                            drv.write_output_raw(to, &io, buf, CHANNELS);
                        }
                        seen += process(&mut link);
                        if k == 0 {
                            underruns_at_restart = link.stats().underruns;
                        }
                    }
                    let what = format!("buf {buf} late {late} gap fill {gap_fill}");
                    if gap_fill {
                        assert_eq!((seen, heard), (0, 0), "{what}: stale samples");
                        // adopting at the epoch's wake (the real daemon's order), the daemon is
                        // relied on from the first read without a late block; adopting only after
                        // the DAW's first write, it has output beyond the driver's next read when
                        // the driver first sees it (validFrom_), so the driver falls back (an
                        // underrun once a read starts at or after sample 0) and recovers
                        if !late {
                            assert_eq!(link.stats().underruns, underruns_at_restart, "{what}");
                            assert_eq!(drv.stats().to_fallback, fallbacks_at_restart, "{what}");
                        }
                        assert!(drv.daemon_is_source(), "{what}");
                    } else {
                        assert!(seen > 0, "{what}: the daemon reads the old epoch's audio");
                    }
                }
            }
        }
    }

    /// X069: at an IO restart (StopIO, pause, BeginEpoch, StartIO) the driver relies on the
    /// daemon from its first read only if it sees the daemon on the new epoch before its first
    /// read that reaches sample time 0 (validFrom_). The daemon adopts the next epoch ahead when
    /// the IO stops, so even a daemon that wakes only after the DAW's first write of the new
    /// epoch is relied on from the first read: no fallback to loopback, no underrun, the DAW
    /// records the daemon's fresh output bit-exact from sample 0. (Before, a late wake cost a
    /// fallback, and at buffers up to the input delay an underrun.)
    #[test]
    fn io_restart_late_daemon_wake_is_seamless() {
        for buf in [64usize, 128, 512, 1024] {
            let name = TmpName::new();
            let drv = DriverSim::new(Segment::open(&name.0, &create()).unwrap(), 48_000);
            let delay = drv.segment().header().input_delay_frames as i64;
            let n = buf as i64;
            let mut link =
                DaemonLink::attach(&name.0, &OpenOptions::default(), WakeMode::Auto).unwrap();
            let mut io = vec![0.0f32; buf * CHANNELS];
            // one HAL cycle; returns the frames (at sample time >= 0) that were not the
            // daemon's output, bit-exact
            let mut cycle = |link: &mut DaemonLink, k: i64| -> usize {
                let ti = k * n - n;
                drv.read_input(ti, &mut io, buf, CHANNELS);
                let mut bad = 0;
                for f in 0..buf {
                    let src = ti + f as i64 - delay;
                    // the DAW's first write of an epoch starts at sample time n: silence below
                    let want = |c| if src >= n { GAIN * sig(c, src) } else { 0.0 };
                    if src >= 0 {
                        bad += !(0..CHANNELS).all(|c| io[f * CHANNELS + c] == want(c)) as usize;
                    }
                }
                let to = k * n + n;
                for f in 0..buf {
                    for c in 0..CHANNELS {
                        io[f * CHANNELS + c] = sig(c, to + f as i64);
                    }
                }
                drv.write_output(to, &io, buf, CHANNELS);
                link.heartbeat();
                daemon_process(link, GAIN);
                bad
            };
            // a running session, the daemon adopted at the epoch's wake
            drv.begin_epoch(48_000);
            drv.set_running(true);
            daemon_process(&mut link, GAIN);
            for k in 0..40 {
                assert_eq!(
                    cycle(&mut link, k),
                    0,
                    "buf {buf} cycle {k} {:?} {:?}",
                    drv.stats(),
                    link.stats()
                );
            }
            for restart in 0..3 {
                // StopIO; the daemon runs during the pause; BeginEpoch + StartIO; the first IO
                // cycle comes before the daemon wakes (it runs after the cycle's write)
                drv.set_running(false);
                link.heartbeat();
                daemon_process(&mut link, GAIN);
                drv.begin_epoch(48_000);
                drv.set_running(true);
                let mut bad = 0;
                for k in 0..(2 * RECOVER_FRAMES as i64 / n).max(10) {
                    bad += cycle(&mut link, k);
                }
                let what = format!("buf {buf} restart {restart}");
                assert_eq!(
                    bad,
                    0,
                    "{what}: frames not the daemon's output {:?} {:?}",
                    drv.stats(),
                    link.stats()
                );
                assert_eq!(drv.stats().to_fallback, 0, "{what}");
                assert_eq!(link.stats().underruns, 0, "{what}");
                assert!(
                    drv.daemon_is_source() && drv.daemon_weight() == 1.0,
                    "{what}"
                );
            }
            // IO running again without a new epoch (not done by the driver): the publication
            // ahead is taken back and the daemon continues
            drv.set_running(false);
            daemon_process(&mut link, GAIN);
            drv.set_running(true);
            daemon_process(&mut link, GAIN);
            let h = drv.segment().header();
            assert_eq!(
                h.from_daemon.epoch.load(Relaxed),
                h.io_epoch.load(Relaxed),
                "buf {buf}"
            );
        }
    }

    #[test]
    fn record_only_clocks_from_input_time() {
        let name = TmpName::new();
        let drv = DriverSim::new(Segment::open(&name.0, &create()).unwrap(), 48_000);
        let mut link =
            DaemonLink::attach(&name.0, &OpenOptions::default(), WakeMode::Auto).unwrap();
        drv.begin_epoch(48_000);
        let mut tot = (0, 0);
        for k in 0..200 {
            let r = cycle(&drv, Some(&mut link), k * BUF as i64, 0, GAIN, false);
            tot = (tot.0 + r.0, tot.1 + r.1);
        }
        assert!(tot.0 > 0 && tot.1 == 0, "{tot:?}");
        // Only the very first read (before the daemon ever ran) may underrun.
        assert!(link.stats().underruns <= 1, "{:?}", link.stats());
        assert_eq!(link.stats().overruns, 0);
    }

    #[test]
    fn overrun_skips_ahead() {
        let name = TmpName::new();
        let drv = DriverSim::new(Segment::open(&name.0, &create()).unwrap(), 48_000);
        let mut link =
            DaemonLink::attach(&name.0, &OpenOptions::default(), WakeMode::Auto).unwrap();
        assert!(link.next_block(64).is_none());
        let silence = vec![0.0f32; BUF * CHANNELS];
        for k in 0..64 {
            drv.write_output(k * BUF as i64, &silence, BUF, CHANNELS);
        }
        let b = link.next_block(1 << 20).unwrap();
        assert_eq!(link.stats().overruns, 1);
        assert_eq!(b.end(), 64 * BUF as i64);
        assert_eq!(b.frames as i64, RESYNC_BACKLOG_FRAMES);
        link.commit(&b);
        assert_eq!(
            link.header().from_daemon.write_time.load(Relaxed),
            64 * BUF as i64
        );
        assert!(link.next_block(64).is_none());
    }

    #[test]
    fn wait_is_woken_by_driver_cycle() {
        let name = TmpName::new();
        let drv = DriverSim::new(Segment::open(&name.0, &create()).unwrap(), 48_000);
        let mut link =
            DaemonLink::attach(&name.0, &OpenOptions::default(), WakeMode::Auto).unwrap();
        assert!(!link.wait(Duration::from_millis(5)));
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(5));
            drv.write_output(0, &[0.0; CHANNELS * 16], 16, CHANNELS);
            drv
        });
        assert!(link.wait(Duration::from_secs(2)));
        let _drv = t.join().unwrap();
        assert_eq!(link.next_block(64).map(|b| b.frames), Some(16));
    }

    #[test]
    fn falls_back_to_polling_when_wakes_are_not_delivered() {
        let name = TmpName::new();
        let seg = Segment::open(&name.0, &create()).unwrap();
        let mut link =
            DaemonLink::attach(&name.0, &OpenOptions::default(), WakeMode::Auto).unwrap();
        if link.mechanism() != Mechanism::OsSync {
            return;
        }
        // A "driver" that bumps cycle_seq but never calls the wake.
        for _ in 0..MISSED_WAKES_BEFORE_FALLBACK {
            assert_eq!(link.mechanism(), Mechanism::OsSync);
            let seq = &seg.header().cycle_seq;
            std::thread::scope(|s| {
                s.spawn(|| {
                    std::thread::sleep(Duration::from_millis(1));
                    seq.fetch_add(1, SeqCst);
                });
                // generous timeout: the bump must land before it on a loaded CI machine
                assert!(link.wait(Duration::from_millis(50)));
            });
        }
        assert_eq!(link.mechanism(), Mechanism::Poll);
    }
}
