//! X024 milestone v0.2 (audio passthrough), end to end against the shipped `x32-sim` binary in
//! driver mode: the test plays the HAL driver's part on a private shared-memory segment
//! (`x32_shm::sim::DriverSim`, the Rust port of the driver's ring logic; never the installed
//! driver, never a sound device) and the DAW's part (32 tracks, real-time 256-frame cycles).
//!
//! With `fixtures/unity-passthrough.scn` (card in N -> ch N -> Out / P16 N at the strip's PRE
//! tap -> card out N) every card out returns its card in **bit-exact**, exactly the driver's
//! input delay later (the latency the driver reports to the HAL); an OSC edit while audio
//! runs (X32-Edit moving the routing) changes the audio within a few blocks.
//!
//! The daemon runs `--no-rt` next to the test suite, so on a loaded machine it can miss a
//! cycle: the driver then reports an underrun and hands the DAW silence for that block (X064).
//! Such holes are tolerated (only silent frames of blocks the driver counted as underruns; the
//! test runs until the daemon has served [`SERVED_BLOCKS`]); any other mismatch fails. Under
//! `X32_PERF=1` (`make perf`, idle machine) the underruns are bounded as well.

#![cfg(target_os = "macos")]

use std::io::{BufRead, BufReader};
use std::net::{Ipv4Addr, UdpSocket};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use x32_proto::{Arg, Message};
use x32_shm::sim::DriverSim;
use x32_shm::{OpenOptions, Segment, CHANNELS};

struct Sim {
    child: Child,
    port: u16,
    shm: String,
}

impl Drop for Sim {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = Segment::unlink(&self.shm);
    }
}

/// DAW track `c` at sample `s` (distinct per channel, never zero, period 1000 frames).
fn sig(c: usize, s: i64) -> f32 {
    (((s * 7 + c as i64 * 131) % 1000) as f32 / 1000.0 - 0.5)
        + if s % 1000 == 0 { 0.25 } else { 0.0 }
}

const BUF: usize = 256;
/// Blocks the daemon must serve (no underrun, no driver loopback) in the checked window.
const SERVED_BLOCKS: usize = 160;
/// Most underrun blocks in that window under `X32_PERF=1` (idle machine; X064).
const MAX_UNDERRUN_BLOCKS: usize = 8;

/// A recorded HAL cycle: input time, block, whether the driver counted an underrun for it,
/// whether the driver looped the DAW back itself (daemon heartbeat stale), the daemon's overrun
/// count (times it fell more than half a ring behind and skipped ahead) at that point.
type Rec = (i64, Vec<f32>, bool, bool, u32);

/// The strict perf suite is on (`make perf`): timing assertions as on an idle machine.
fn perf_mode() -> bool {
    std::env::var_os("X32_PERF").is_some_and(|v| v != "0" && !v.is_empty())
}

/// Frame `f` of `block` is silent on all channels (an underrun hole).
fn silent(block: &[f32], f: usize) -> bool {
    block[f * CHANNELS..(f + 1) * CHANNELS]
        .iter()
        .all(|&x| x == 0.0)
}

fn underruns(drv: &DriverSim) -> u64 {
    drv.segment()
        .header()
        .from_daemon
        .underruns
        .load(std::sync::atomic::Ordering::Relaxed) as u64
}

/// One simulated HAL IO cycle at `now` (as the driver orders it: ReadInput(now - BUF) for the
/// DAW's recording, WriteMix(now + BUF) of the DAW's playback). Returns the recorded block.
fn hal_cycle(drv: &DriverSim, now: i64, io: &mut [f32]) -> Vec<f32> {
    let ti = now - BUF as i64;
    drv.read_input(ti, io, BUF, CHANNELS);
    let rec = io.to_vec();
    let to = now + BUF as i64;
    for f in 0..BUF {
        for c in 0..CHANNELS {
            io[f * CHANNELS + c] = sig(c, to + f as i64);
        }
    }
    drv.write_output(to, io, BUF, CHANNELS);
    rec
}

#[test]
fn daemon_driver_mode_unity_passthrough_bit_exact() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let shm = format!("/x32m2.{}", std::process::id());
    let _ = Segment::unlink(&shm);
    let create = OpenOptions {
        create: true,
        ..Default::default()
    };
    let drv = DriverSim::new(Segment::open(&shm, &create).unwrap(), 48_000);
    drv.set_running(true);
    let delay = drv.segment().header().input_delay_frames as i64;
    let state = std::env::temp_dir().join(format!("x32sim-x024-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&state);
    let mut child = Command::new(env!("CARGO_BIN_EXE_x32-sim"))
        .args(["--shm", &shm, "--no-rt", "--no-hostio", "--seconds", "120"])
        .args([
            "--osc-port",
            "0",
            "--osc-bind",
            "127.0.0.1",
            "--ip",
            "127.0.0.1",
        ])
        .arg("--state-dir")
        .arg(&state)
        .arg("--scene")
        .arg(root.join("fixtures/unity-passthrough.scn"))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn x32-sim");
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut port = None;
    let mut log = Vec::new();
    for line in lines.by_ref().take(40) {
        let line = line.unwrap();
        if let Some(rest) = line.strip_prefix("osc listening on 127.0.0.1:") {
            port = rest.split_whitespace().next().and_then(|p| p.parse().ok());
            break;
        }
        log.push(line);
    }
    std::thread::spawn(move || for _ in lines {});
    let sim = Sim {
        child,
        port: port.unwrap_or_else(|| panic!("no OSC port: {log:?}")),
        shm: shm.clone(),
    };
    assert!(
        log.iter()
            .any(|l| l.contains("unity-passthrough.scn") && l.contains(", 0 rejected")),
        "{log:?}"
    );

    // real-time HAL cycles until the daemon is attached (it retries every second), then until
    // enough blocks were served by the daemon
    let mut io = vec![0.0f32; BUF * CHANNELS];
    let t0 = Instant::now();
    let mut k = 0i64;
    let mut cycle = || -> Rec {
        let now = k * BUF as i64;
        let u0 = underruns(&drv);
        // the driver crossfades from and to its loopback: only a block read with the daemon's
        // weight at 1 before and after is the daemon's alone (`loopback_active` clears as soon
        // as the fade back starts)
        let pure = drv.daemon_weight() >= 1.0;
        let block = hal_cycle(&drv, now, &mut io);
        let loopback = !pure || drv.daemon_weight() < 1.0;
        let underrun = underruns(&drv) != u0;
        let overruns = drv
            .segment()
            .header()
            .to_daemon
            .overruns
            .load(std::sync::atomic::Ordering::Relaxed);
        k += 1;
        let due = t0 + Duration::from_secs_f64(k as f64 * BUF as f64 / 48_000.0);
        if let Some(d) = due.checked_duration_since(Instant::now()) {
            std::thread::sleep(d);
        }
        (now - BUF as i64, block, underrun, loopback, overruns)
    };
    let mut attached_at = 0;
    while !drv.daemon_alive() {
        cycle();
        attached_at += 1;
        assert!(
            t0.elapsed() < Duration::from_secs(30),
            "daemon never attached"
        );
    }
    // the session's console warm-up and the first full blocks
    for _ in 0..40 {
        cycle();
    }
    // every recorded frame is the DAW's playback `delay` frames earlier, all 32 channels, bit for
    // bit, except underrun holes (silence the driver counted)
    let (mut checked, mut bad, mut first_bad) = (0usize, 0usize, None);
    let (mut served, mut dropped, mut total) = (0usize, 0usize, 0usize);
    let mut probe = None;
    let (mut resyncs, mut last_overruns) = (0, None);
    let t1 = Instant::now();
    while served < SERVED_BLOCKS {
        assert!(
            t1.elapsed() < Duration::from_secs(60),
            "only {served} of {total} blocks served by the daemon ({dropped} underruns, \
             {resyncs} resyncs)"
        );
        let (ti, block, underrun, loopback, overruns) = cycle();
        total += 1;
        if last_overruns
            .replace(overruns)
            .is_some_and(|o| o != overruns)
        {
            // the daemon fell half a ring behind and skipped ahead (only on a starved machine):
            // the audio around the skip is legitimately broken, start the window again
            resyncs += 1;
            (checked, bad, first_bad, served, probe) = (0, 0, None, 0, None);
            continue;
        }
        if loopback && !perf_mode() {
            // the daemon stalled (loaded machine): while the driver fades to its loopback the
            // frames the daemon never delivered are its last sample held, so a fading block is
            // not bit-exact; the strict perf suite still checks every block
            continue;
        }
        let mut hole = false;
        for f in 0..BUF {
            if underrun && silent(&block, f) {
                hole = true;
                continue;
            }
            let src = ti + f as i64 - delay;
            checked += 1;
            let ok = (0..CHANNELS).all(|c| block[f * CHANNELS + c] == sig(c, src));
            if !ok && first_bad.is_none() {
                first_bad = Some((src, block[f * CHANNELS], sig(0, src)));
            }
            bad += !ok as usize;
        }
        dropped += hole as usize;
        if !underrun && !loopback {
            served += 1;
            probe.get_or_insert((ti, block));
        }
    }
    assert_eq!(
        bad, 0,
        "of {checked}: first {first_bad:?} (attached after {attached_at} cycles, \
         {dropped} underrun blocks skipped)"
    );
    if perf_mode() {
        assert!(
            dropped <= MAX_UNDERRUN_BLOCKS && resyncs == 0,
            "{dropped} underrun blocks of {total}, {resyncs} resyncs"
        );
    }
    // the measured shift is exactly the driver's input delay, not one engine block more
    let (ti, block) = probe.unwrap();
    let shifted = (0..BUF).all(|f| block[f * CHANNELS] == sig(0, ti + f as i64 - delay - 64));
    assert!(!shifted);
    let h = drv.segment().header();
    let underruns = h
        .from_daemon
        .underruns
        .load(std::sync::atomic::Ordering::Relaxed);

    // X32-Edit switches ch 5's direct output tap to POST and pulls its fader down while audio
    // runs: card out 5 goes silent, the others stay bit-exact
    let s = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    for (addr, arg) in [
        ("/outputs/main/05/pos", Arg::Int(8)),
        ("/ch/05/mix/fader", Arg::Float(0.0)),
    ] {
        s.send_to(
            &Message::new(addr, vec![arg]).to_vec(),
            ("127.0.0.1", sim.port),
        )
        .unwrap();
    }
    // wait for the edit to take effect (a loaded machine may delay the OSC thread), then check
    let t2 = Instant::now();
    loop {
        let (_, block, underrun, loopback, _) = cycle();
        if !underrun && !loopback && (0..BUF).all(|f| block[f * CHANNELS + 4] == 0.0) {
            break;
        }
        assert!(
            t2.elapsed() < Duration::from_secs(30),
            "fader edit never applied"
        );
    }
    let (mut served2, mut dropped2, mut bad2) = (0, 0, Vec::new());
    let mut last_overruns = None;
    let t3 = Instant::now();
    while served2 < 20 {
        assert!(
            t3.elapsed() < Duration::from_secs(30),
            "only {served2} blocks served after the edit"
        );
        let (ti, block, underrun, loopback, overruns) = cycle();
        if last_overruns
            .replace(overruns)
            .is_some_and(|o| o != overruns)
        {
            (served2, bad2) = (0, Vec::new()); // daemon skipped ahead: start again
            resyncs += 1;
            continue;
        }
        dropped2 += underrun as usize;
        served2 += (!underrun && !loopback) as usize;
        if loopback {
            continue; // the driver's own loopback (daemon stalled) bypasses the console
        }
        for f in 0..BUF {
            if underrun && silent(&block, f) {
                continue;
            }
            let src = ti + f as i64 - delay;
            let (y4, y5) = (block[f * CHANNELS + 4], block[f * CHANNELS + 5]);
            if y4 != 0.0 || y5 != sig(5, src) {
                bad2.push((src, y4, y5, sig(5, src)));
            }
        }
    }
    assert!(
        bad2.is_empty(),
        "card out 5 muted by the fader, 6 bit-exact: {} bad frames, first {:?}",
        bad2.len(),
        bad2.first()
    );
    if perf_mode() {
        assert!(
            dropped2 <= MAX_UNDERRUN_BLOCKS && resyncs == 0,
            "{dropped2} underrun blocks, {resyncs} resyncs"
        );
    }
    eprintln!(
        "x32-sim driver mode: {checked} frames x 32 ch bit-exact, round trip {delay} frames \
         ({:.2} ms at 48 kHz), {underruns} driver-side underruns ({dropped} underrun blocks skipped, {resyncs} resyncs)",
        delay as f64 / 48.0
    );
    drop(sim);
    let _ = std::fs::remove_dir_all(&state);
}
