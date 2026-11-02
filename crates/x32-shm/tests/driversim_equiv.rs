//! X069: `x32_shm::sim::DriverSim` against the real driver code. One deterministic ring script
//! (a daemon joining mid-epoch, a stall, a pid change, the daemon dying and coming back with
//! stale ring data, IO restarts at 512 / 64 / 256 frames with the daemon adopting the epoch
//! before or after the DAW's first write or published ahead at StopIO, a record-only epoch, 32 / 34-channel IO) runs
//! through `driver/src/ShmLink.cpp` (compiled with the system C++ compiler, as
//! `cpp_selftest` does; `tests/driversim_equiv.cpp` executes the script) and through the Rust
//! port; every input sample the DAW receives and the driver's counters after every read must
//! match. The daemon is played by hand (header / ring pokes), so nothing depends on timing.
//!
//! Also checks what the user hears at those points with the real code: input never carries
//! the previous epoch's to_daemon audio after an IO restart (the driver zero-fills below the
//! DAW's first write), and the daemon's output only after the driver's recovery hysteresis.
//!
//! macOS only (the driver code uses mach time and os_sync).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};

use x32_shm::layout::{CHANNELS, FROM_DAEMON_OFFSET, RING_FRAMES};
use x32_shm::sim::DriverSim;
use x32_shm::{clock, OpenOptions, Segment};

/// Test value of DAW output (`seed` = per epoch / source) or daemon output; the same integer
/// formula as the C++ side, so both produce identical floats.
fn val(seed: i64, c: i64, s: i64) -> f32 {
    (s * 7 + c * 131 + seed * 389).rem_euclid(1000) as f32 / 1000.0 - 0.5
}

/// Seeds of the DAW's output in each epoch (to tell epochs apart in the input).
const DAW_SEEDS: [i64; 10] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];

struct Script {
    ops: Vec<String>,
    epoch: usize,
    reads: Vec<ReadInfo>,
    /// Reads `[a, b)` of the epochs the daemon published ahead.
    ahead: (usize, usize),
}

/// What a read in the script is, for the semantic checks.
#[derive(Clone, Copy)]
struct ReadInfo {
    epoch: usize,
    t: i64,
    frames: usize,
    channels: usize,
}

impl Script {
    fn op(&mut self, s: String) {
        self.ops.push(s);
    }
    fn begin(&mut self) {
        self.epoch += 1;
        self.op("B 48000".into());
    }
    fn read(&mut self, t: i64, n: usize, ch: usize) {
        self.reads.push(ReadInfo {
            epoch: self.epoch,
            t,
            frames: n,
            channels: ch,
        });
        self.op(format!("R {t} {n} {ch}"));
    }
    fn write(&mut self, t: i64, n: usize, ch: usize) {
        let seed = DAW_SEEDS[self.epoch];
        self.op(format!("W {t} {n} {ch} {seed}"));
    }
    /// One HAL cycle as the driver orders it: ReadInput(now - n), WriteMix(now + n), then
    /// (optionally) the daemon catches up with output seeded `q`.
    fn cycle(&mut self, k: i64, n: usize, ch: usize, q: Option<i64>) {
        let now = k * n as i64;
        self.read(now - n as i64, n, ch);
        self.write(now + n as i64, n, ch);
        if let Some(seed) = q {
            self.op(format!("Q {seed}"));
        }
    }
}

fn script() -> Script {
    let mut s = Script {
        ops: Vec::new(),
        epoch: 0,
        reads: Vec::new(),
        ahead: (0, 0),
    };
    let ch = 4;
    // epoch 1 (opening the segment): no daemon, loopback
    for k in 0..16 {
        s.cycle(k, 128, ch, None);
    }
    // a daemon joins mid-epoch at the driver's next read position (X068): fallback until
    // RECOVER_FRAMES good frames from its first observed write_time, then a crossfade
    s.op("H 1 101".into());
    s.op(format!("D {}", 16 * 128 - 128));
    s.op("Q 50".into());
    for k in 16..48 {
        s.cycle(k, 128, ch, Some(50));
    }
    // a stall: three cycles without output, fallback holding its last samples, recovery
    for k in 48..51 {
        s.cycle(k, 128, ch, None);
    }
    for k in 51..80 {
        s.cycle(k, 128, ch, Some(50));
    }
    // a restarted daemon (other pid): resync
    s.op("H 1 102".into());
    for k in 80..100 {
        s.cycle(k, 128, ch, Some(51));
    }
    // the daemon dies, then comes back without adopting anew (stale from_daemon data)
    s.op("H 0 0".into());
    for k in 100..110 {
        s.cycle(k, 128, ch, None);
    }
    s.op("H 1 103".into());
    for k in 110..140 {
        s.cycle(k, 128, ch, Some(52));
    }
    // IO restart at 512 frames, the daemon adopts at the epoch's wake (before the first cycle)
    s.begin();
    s.op("D 0".into());
    for k in 0..20 {
        s.cycle(k, 512, ch, Some(53));
    }
    // IO restart at 64 frames, early adoption
    s.begin();
    s.op("D 0".into());
    for k in 0..40 {
        s.cycle(k, 64, ch, Some(54));
    }
    // IO restart at 512, the daemon adopts only after the DAW's first write (and produces
    // up to it before the driver observes it)
    s.begin();
    s.cycle(0, 512, ch, None);
    s.op("D 0".into());
    s.op("Q 55".into());
    for k in 1..20 {
        s.cycle(k, 512, ch, Some(55));
    }
    // the same at 64 frames (first reads entirely before sample 0)
    s.begin();
    s.cycle(0, 64, ch, None);
    s.op("D 0".into());
    s.op("Q 56".into());
    for k in 1..40 {
        s.cycle(k, 64, ch, Some(56));
    }
    // IO restarts at 512 and 64 with the daemon publishing the next epoch ahead at StopIO
    // (X069) and waking only after the DAW's first write: relied on from the first read
    s.ahead = (s.reads.len(), 0);
    for (n, seed) in [(512usize, 60), (64, 61)] {
        s.op("N".into());
        s.begin();
        s.cycle(0, n, ch, Some(seed));
        for k in 1..(4096 / n as i64) {
            s.cycle(k, n, ch, Some(seed));
        }
    }
    s.ahead.1 = s.reads.len();
    // record-only epoch (input IO, no output): the daemon clocks from input_time
    s.begin();
    s.op("D 0".into());
    for k in 0..30 {
        s.read(k * 256 - 256, 256, ch);
        s.op("Q 57".into());
    }
    // all channels: the DAW writes 32 and reads 34 (two beyond the ring's channels)
    s.begin();
    s.op("D 0".into());
    for k in 0..12 {
        let now = k * 256;
        s.read(now - 256, 256, 34);
        s.write(now + 256, 256, 32);
        s.op("Q 58".into());
    }
    // the daemon gone, IO restart: loopback from the first read
    s.op("H 0 0".into());
    s.begin();
    for k in 0..10 {
        s.cycle(k, 128, ch, None);
    }
    s
}

/// The script through the Rust port: (input samples, one stats line per read).
fn run_rust(script: &[String]) -> (Vec<f32>, Vec<String>) {
    let name = format!("/x32eqr.{}", std::process::id());
    let _ = Segment::unlink(&name);
    let create = OpenOptions {
        create: true,
        ..Default::default()
    };
    let drv = DriverSim::new(Segment::open(&name, &create).unwrap(), 48_000);
    let h = drv.segment().header();
    let from = unsafe { drv.segment().base().add(FROM_DAEMON_OFFSET) }.cast::<f32>();
    let delay = h.input_delay_frames as i64;
    let mut alive = false;
    let (mut out, mut stats) = (Vec::new(), Vec::new());
    for line in script {
        let a: Vec<&str> = line.split(' ').collect();
        let n = |i: usize| a[i].parse::<i64>().unwrap();
        match a[0] {
            "B" => drv.begin_epoch(n(1) as u32),
            "H" => {
                alive = n(1) != 0;
                h.daemon_pid.store(n(2) as u64, Release);
                h.daemon_heartbeat
                    .store(if alive { clock::now_ticks() } else { 0 }, Release);
            }
            "D" => {
                h.from_daemon.write_time.store(n(1), Release);
                h.from_daemon.epoch.store(h.io_epoch.load(Acquire), Release);
            }
            "N" => {
                h.from_daemon.write_time.store(0, Release);
                h.from_daemon
                    .epoch
                    .store(h.io_epoch.load(Acquire).wrapping_add(1), Release);
            }
            "Q" => {
                let w = h.to_daemon.write_time.load(Acquire);
                let it = h.input_time.load(Acquire);
                let nf = h.input_frames.load(Relaxed) as i64;
                let target = if it > w {
                    w.max(it - delay + 2 * nf)
                } else {
                    w
                };
                let dwt = h.from_daemon.write_time.load(Acquire);
                for s in dwt.max(target - RING_FRAMES as i64)..target {
                    let i = (s as u64 & (RING_FRAMES as u64 - 1)) as usize;
                    for c in 0..CHANNELS {
                        // SAFETY: inside the from_daemon ring of the mapping.
                        unsafe { from.add(c * RING_FRAMES + i).write(val(n(1), c as i64, s)) };
                    }
                }
                if target > dwt {
                    h.from_daemon.write_time.store(target, Release);
                }
            }
            "W" => {
                let (t, frames, chans, seed) = (n(1), n(2) as usize, n(3) as usize, n(4));
                let buf: Vec<f32> = (0..frames * chans)
                    .map(|i| val(seed, (i % chans) as i64, t + (i / chans) as i64))
                    .collect();
                drv.write_output(t, &buf, frames, chans);
            }
            "R" => {
                let (t, frames, chans) = (n(1), n(2) as usize, n(3) as usize);
                if alive {
                    h.daemon_heartbeat.store(clock::now_ticks(), Release);
                }
                let mut buf = vec![f32::NAN; frames * chans];
                drv.read_input(t, &mut buf, frames, chans);
                out.extend_from_slice(&buf);
                let st = drv.stats();
                stats.push(format!(
                    "{} {} {} {} {} {} {} {}",
                    h.from_daemon.underruns.load(Relaxed),
                    h.loopback_active.load(Relaxed),
                    st.to_fallback,
                    st.to_daemon,
                    st.underrun_blocks,
                    st.resyncs,
                    st.gap_fills,
                    st.min_slack
                ));
            }
            op => panic!("unknown op {op}"),
        }
    }
    drop(drv);
    let _ = Segment::unlink(&name);
    (out, stats)
}

/// The script through the real `ShmLink.cpp`.
fn run_cpp(script: &[String]) -> (Vec<f32>, Vec<String>) {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let driver = manifest.join("../../driver");
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let exe = dir.join("x32_driversim_equiv");
    let status = Command::new("c++")
        .args(["-std=c++17", "-O2", "-Wall", "-Wextra", "-Werror"])
        .args(["-Wno-unused-parameter"])
        .arg("-I")
        .arg(driver.join("include"))
        .arg("-I")
        .arg(driver.join("src"))
        .arg(manifest.join("tests/driversim_equiv.cpp"))
        .arg(driver.join("src/ShmLink.cpp"))
        .arg("-o")
        .arg(&exe)
        .status()
        .expect("run c++ (Xcode command line tools)");
    assert!(status.success(), "compiling driversim_equiv.cpp failed");
    let pid = std::process::id();
    let (sp, op, stp) = (
        dir.join(format!("equiv-{pid}.txt")),
        dir.join(format!("equiv-{pid}.f32")),
        dir.join(format!("equiv-{pid}.stats")),
    );
    std::fs::write(&sp, script.join("\n") + "\n").unwrap();
    let st = Command::new(&exe)
        .arg(format!("/x32eqc.{pid}"))
        .args([&sp, &op, &stp])
        .status()
        .unwrap();
    assert!(st.success(), "driversim_equiv failed");
    let bytes = std::fs::read(&op).unwrap();
    let out = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    let stats = std::fs::read_to_string(&stp)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    for p in [sp, op, stp] {
        let _ = std::fs::remove_file(p);
    }
    (out, stats)
}

#[test]
fn driversim_matches_shmlink_cpp() {
    if !cfg!(target_os = "macos") {
        eprintln!("driversim_equiv: skipped (macOS only)");
        return;
    }
    let s = script();
    let (cpp, cpp_stats) = run_cpp(&s.ops);
    let (rust, rust_stats) = run_rust(&s.ops);
    assert_eq!(cpp.len(), rust.len());
    assert_eq!(cpp_stats.len(), s.reads.len());
    eprintln!("final counters (C++): {}", cpp_stats.last().unwrap());
    // the script exercises every mechanism: underruns, fallbacks and recoveries, resyncs and
    // gap fills
    let last: Vec<i64> = cpp_stats
        .last()
        .unwrap()
        .split(' ')
        .map(|v| v.parse().unwrap())
        .collect();
    assert!(last[0] > 0 && last[2] > 2 && last[3] > 2 && last[4] > 0 && last[5] > 0 && last[6] > 0);

    // sample by sample (crossfade frames may differ by an FMA contraction in the C++ build)
    let mut at = 0;
    for (r, info) in s.reads.iter().enumerate() {
        let n = info.frames * info.channels;
        for i in at..at + n {
            assert!(
                (cpp[i] - rust[i]).abs() <= 1e-6,
                "read {r} (epoch {} t {} frame {} ch {}): C++ {} Rust {}",
                info.epoch,
                info.t,
                (i - at) / info.channels,
                (i - at) % info.channels,
                cpp[i],
                rust[i]
            );
        }
        assert_eq!(
            cpp_stats[r], rust_stats[r],
            "read {r} (epoch {} t {}): counters (underruns loopback to_fallback to_daemon \
             underrun_blocks resyncs gap_fills min_slack)",
            info.epoch, info.t
        );
        at += n;
    }

    // the real driver relies on a daemon that published the epoch ahead from the first read:
    // no fallback, no underrun across those restarts
    let (a, b) = s.ahead;
    assert!(a > 0 && b > a);
    // (all counters but the gap fills, one per epoch)
    let no_gaps = |l: &str| {
        let mut v: Vec<&str> = l.split(' ').collect();
        v.remove(6);
        v.join(" ")
    };
    assert_eq!(
        no_gaps(&cpp_stats[a - 1]),
        no_gaps(&cpp_stats[b - 1]),
        "counters changed across the restarts with the epoch published ahead"
    );
    assert!(
        cpp_stats[b - 1].split(' ').nth(1) == Some("0"),
        "ends on the daemon"
    );

    // what the DAW hears with the real driver code after an IO restart without a daemon
    // (the last epoch, first write at 128): never the earlier epochs' audio still in the ring
    // below the DAW's first write (the driver zero-fills that gap), the new epoch's loopback
    // from there on
    let last = s.epoch;
    let mut at = 0;
    let (mut checked, mut bad) = (0, Vec::new());
    for info in &s.reads {
        if info.epoch == last {
            for f in 0..info.frames {
                let src = info.t + f as i64 - 128;
                for c in 0..info.channels {
                    let v = cpp[at + f * info.channels + c];
                    let want = if (128..).contains(&src) {
                        val(DAW_SEEDS[last], c as i64, src)
                    } else {
                        0.0
                    };
                    checked += 1;
                    if v != want && bad.len() < 5 {
                        bad.push((src, c, v, want));
                    }
                }
            }
        }
        at += info.frames * info.channels;
    }
    assert!(checked > 1000);
    assert!(bad.is_empty(), "stale or wrong loopback input: {bad:?}");
}
