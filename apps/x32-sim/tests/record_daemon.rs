//! X051: the daemon binary in dummy-clock mode records outputs bit-exactly through the `record`
//! control command (card out 1-2 = the dummy tone through a unity console), reports the
//! recording in `status.json`, and X32-Edit's Recorder panel flow (`/-stat/tape/state` over
//! OSC: REC, RPAUSE, REC, STOP) records `/outputs/rec` to `<state-dir>/recordings/usb` with the
//! elapsed time reported back. Own state dir, ephemeral loopback OSC port.

use std::net::UdpSocket;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use x32_proto::{Arg, Message};
use x32_sim::wav::read_all;

fn ctl(state: &Path, cmd: &str) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_x32-sim"))
        .arg("--state-dir")
        .arg(state)
        .args(["--ctl", cmd])
        .output()
        .expect("x32-sim --ctl");
    assert!(o.status.success(), "{cmd}: {o:?}");
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// A command the daemon refuses: its error text.
fn ctl_err(state: &Path, cmd: &str) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_x32-sim"))
        .arg("--state-dir")
        .arg(state)
        .args(["--ctl", cmd])
        .output()
        .expect("x32-sim --ctl");
    assert!(!o.status.success(), "{cmd}: {o:?}");
    String::from_utf8_lossy(&o.stderr).trim().to_string()
}

fn status(state: &Path) -> Option<Value> {
    std::fs::read_to_string(state.join("status.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
}

fn wait_status(state: &Path, what: &str, f: impl Fn(&Value) -> bool) -> Value {
    let t0 = Instant::now();
    loop {
        if let Some(v) = status(state).filter(|v| f(v)) {
            return v;
        }
        assert!(t0.elapsed() < Duration::from_secs(20), "timeout: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// X024 unity console: PLAY routing, card in N -> ch N -> Out / P16 N (PRE) -> card out N.
fn unity_scene() -> String {
    let mut l = vec![
        "/config/routing PLAY".to_string(),
        "/config/routing/PLAY CARD1-8 CARD9-16 CARD17-24 CARD25-32 AUX1-4".into(),
        "/config/routing/CARD OUT1-8 OUT9-16 P161-8 P169-16".into(),
    ];
    for n in 1..=32 {
        l.push(format!("/ch/{n:02}/config \"\" 1 RD {n}"));
        l.push(format!("/ch/{n:02}/mix/on ON"));
    }
    for n in 1..=16 {
        l.push(format!("/outputs/main/{n:02} {} PRE OFF", 25 + n));
        l.push(format!("/outputs/p16/{n:02} {} PRE OFF", 41 + n));
    }
    format!("#4.0# \"Unity\" \"\" %000000000 1\n{}\n", l.join("\n"))
}

/// The dummy clock's tone on card in 1-2, sample `n` of the run (block 64 at 48 kHz).
fn tone(n: u64) -> f32 {
    let w = 2.0 * std::f32::consts::PI * 1000.0 / 48_000.0;
    0.1 * (w * (n % 48_000) as f32).sin()
}

struct Osc {
    sock: UdpSocket,
    to: String,
}

impl Osc {
    fn send(&self, addr: &str, args: Vec<Arg>) {
        let mut b = Vec::new();
        Message::new(addr, args).encode(&mut b);
        self.sock.send_to(&b, &self.to).unwrap();
    }

    /// Get a leaf's value.
    fn get_int(&self, addr: &str) -> i32 {
        self.send(addr, vec![]);
        let mut buf = [0u8; 2048];
        let t0 = Instant::now();
        loop {
            assert!(t0.elapsed() < Duration::from_secs(5), "no reply to {addr}");
            let Ok(n) = self.sock.recv(&mut buf) else {
                continue;
            };
            let m = Message::decode(&buf[..n]).unwrap();
            if m.addr == addr {
                match m.args.first() {
                    Some(Arg::Int(v)) => return *v,
                    a => panic!("{addr}: {a:?}"),
                }
            }
        }
    }
}

#[test]
fn daemon_records_bit_exact_and_follows_the_usb_recorder_panel() {
    let state = std::env::temp_dir().join(format!("x32sim-x051-daemon-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&state);
    std::fs::create_dir_all(&state).unwrap();
    let scene = state.join("unity.scn");
    std::fs::write(&scene, unity_scene()).unwrap();
    let mut sim = Command::new(env!("CARGO_BIN_EXE_x32-sim"))
        .args(["--dummy-clock", "--no-rt", "--seconds", "40", "--no-hostio"])
        .args([
            "--osc-port",
            "0",
            "--osc-bind",
            "127.0.0.1",
            "--ip",
            "127.0.0.1",
        ])
        .args(["--fresh", "--no-midi"])
        .arg("--state-dir")
        .arg(&state)
        .arg("--scene")
        .arg(&scene)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn x32-sim");
    let st = wait_status(&state, "attached", |v| v["routing"]["attached"] == true);
    assert_eq!(st["routing"]["switch"], "PLAY", "{st}");
    assert_eq!(st["record"]["state"], "off", "{st}");
    assert_eq!(st["record"]["usb"]["state"], "STOP", "{st}");

    // ---- control command, bit-exact against the live card outputs ----
    let out = state.join("bounce");
    let r = ctl(
        &state,
        &format!("record start card/1-2 mainlr f32 {}", out.display()),
    );
    assert!(
        r.contains("recording card/1-2 mainlr (f32, 48000 Hz)"),
        "{r}"
    );
    assert!(ctl_err(&state, "record start mainlr").contains("already recording"));
    let st = wait_status(&state, "recording 1 s", |v| {
        v["record"]["seconds"].as_f64().unwrap_or(0.0) > 1.0
    });
    assert_eq!(st["record"]["state"], "recording");
    assert_eq!(st["record"]["taps"][1], "mainlr");
    let r = ctl(&state, "record stop");
    assert!(r.starts_with("recorded "), "{r}");
    assert!(!r.contains("DROPPED"), "{r}");
    assert!(ctl(&state, "record status").starts_with("rec off (last: recorded"));
    let (info, data) = read_all(&out.join("card-1-2.wav")).unwrap();
    assert_eq!(
        (info.channels, info.sample_rate, info.float),
        (2, 48_000, true)
    );
    let frames = data.len() / 2;
    assert!(frames >= 48_000, "{frames}");
    assert_eq!(frames % 64, 0, "whole blocks");
    // the recording starts at some block of the run: find it from the first block
    let first: Vec<f32> = data
        .as_chunks::<2>()
        .0
        .iter()
        .take(64)
        .map(|f| f[0])
        .collect();
    let start = (0..48_000u64 / 64)
        .map(|k| k * 64)
        .find(|&o| (0..64).all(|i| tone(o + i).to_bits() == first[i as usize].to_bits()))
        .expect("first block is a block of the tone");
    for (i, f) in data.as_chunks::<2>().0.iter().enumerate() {
        let want = tone(start + i as u64);
        assert!(
            f[0].to_bits() == want.to_bits() && f[1].to_bits() == want.to_bits(),
            "frame {i}: {f:?} != {want}"
        );
    }
    let (minfo, mdata) = read_all(&out.join("mainlr.wav")).unwrap();
    assert_eq!(
        (minfo.channels, mdata.len() / 2),
        (2, frames),
        "taps aligned"
    );

    // ---- X32-Edit Recorder panel over OSC ----
    let addr = st["osc"]["addr"].as_str().unwrap().to_string();
    let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    sock.set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    let osc = Osc { sock, to: addr };
    assert_eq!(osc.get_int("/-stat/usbmounted"), 1);
    osc.send("/-stat/tape/state", vec![Arg::Int(4)]); // REC
    let st = wait_status(&state, "usb REC", |v| v["record"]["usb"]["state"] == "REC");
    let file = PathBuf::from(st["record"]["usb"]["file"].as_str().unwrap());
    assert!(file.starts_with(state.join("recordings/usb")), "{file:?}");
    let t0 = Instant::now();
    while osc.get_int("/-stat/tape/etime") < 1 {
        assert!(t0.elapsed() < Duration::from_secs(10), "etime does not run");
        std::thread::sleep(Duration::from_millis(100));
    }
    osc.send("/-stat/tape/state", vec![Arg::Int(3)]); // RPAUSE
    wait_status(&state, "usb PAUSE", |v| {
        v["record"]["usb"]["state"] == "PAUSE"
    });
    osc.send("/-stat/tape/state", vec![Arg::Int(4)]);
    wait_status(&state, "usb REC again", |v| {
        v["record"]["usb"]["state"] == "REC"
    });
    osc.send("/-stat/tape/state", vec![Arg::Int(0)]); // STOP
    let st = wait_status(&state, "usb STOP", |v| {
        v["record"]["usb"]["state"] == "STOP"
    });
    assert!(
        st["record"]["usb"]["last"]
            .as_str()
            .unwrap()
            .starts_with("recorded"),
        "{st}"
    );
    assert_eq!(osc.get_int("/-stat/tape/etime"), 0);
    let (uinfo, udata) = read_all(&file).unwrap();
    assert_eq!((uinfo.channels, uinfo.bits), (2, 24));
    assert!(udata.len() / 2 >= 48_000, "at least the 1 s shown");

    // a recording running at quit is finalized
    ctl(&state, "record start rec");
    ctl(&state, "quit");
    let t0 = Instant::now();
    while sim.try_wait().unwrap().is_none() {
        assert!(
            t0.elapsed() < Duration::from_secs(10),
            "daemon did not quit"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let last = status(&state).unwrap();
    assert_eq!(last["running"], false);
    assert_eq!(last["record"]["state"], "off", "{last}");
    let rec_dirs = std::fs::read_dir(state.join("recordings"))
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name() != "usb")
        .count();
    assert_eq!(rec_dirs, 1, "the default directory");
    let _ = std::fs::remove_dir_all(&state);
}
