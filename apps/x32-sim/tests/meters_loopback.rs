//! X013: `/meters/N` subscribed over UDP reflect the engine's levels. Runs `x32-sim` in
//! dummy-clock mode (card in 1-2 carry a 0.1-peak 1 kHz tone, everything else silent; power-on
//! console state with virtual soundcheck, X025) on an ephemeral loopback port and checks the
//! meter blobs X32-Edit subscribes at connect; then the same with `--synthetic-meters` (moving
//! values everywhere).

use std::io::{BufRead, BufReader};
use std::net::UdpSocket;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use x32_proto::{Arg, Message};

struct Sim {
    child: Child,
    port: u16,
    state: std::path::PathBuf,
}

impl Drop for Sim {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.state);
    }
}

fn spawn(tag: &str, extra: &[&str]) -> Sim {
    let state = std::env::temp_dir().join(format!("x32sim-x013-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&state);
    let mut child = Command::new(env!("CARGO_BIN_EXE_x32-sim"))
        .args(["--dummy-clock", "--no-rt", "--seconds", "20", "--no-hostio"])
        .args(["--no-control", "--osc-port", "0", "--osc-bind", "127.0.0.1"])
        .args(["--ip", "127.0.0.1", "--state-dir"])
        .arg(&state)
        .args(extra)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn x32-sim");
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut port = None;
    for line in lines.by_ref().take(20) {
        let line = line.unwrap();
        if let Some(rest) = line.strip_prefix("osc listening on 127.0.0.1:") {
            port = rest.split_whitespace().next().and_then(|p| p.parse().ok());
            break;
        }
    }
    std::thread::spawn(move || for _ in lines {});
    let mut sim = Sim {
        child,
        port: 0,
        state,
    };
    sim.port = port.expect("x32-sim did not report its OSC port");
    sim
}

/// Subscribe like X32-Edit and return the latest blob payload per alias after `wait`.
fn subscribe(sim: &Sim, meters: &[(usize, [i32; 2])], wait: Duration) -> Vec<(String, Vec<u8>)> {
    let s = UdpSocket::bind("127.0.0.1:0").unwrap();
    s.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
    let dst = ("127.0.0.1", sim.port);
    for &(n, [a, b]) in meters {
        let m = Message::new(
            "/batchsubscribe",
            vec![
                Arg::Str(format!("meters/{n}")),
                Arg::Str(format!("/meters/{n}")),
                Arg::Int(a),
                Arg::Int(b),
                Arg::Int(1),
            ],
        );
        s.send_to(&m.to_vec(), dst).unwrap();
    }
    let mut got: Vec<(String, Vec<u8>)> = Vec::new();
    let end = Instant::now() + wait;
    let mut buf = [0u8; 4096];
    while Instant::now() < end {
        let Ok((n, _)) = s.recv_from(&mut buf) else {
            continue;
        };
        let Ok(m) = Message::decode(&buf[..n]) else {
            continue;
        };
        if let Some(Arg::Blob(b)) = m.args.first() {
            got.retain(|(a, _)| *a != m.addr);
            got.push((m.addr.clone(), b.clone()));
        }
    }
    got
}

fn floats(got: &[(String, Vec<u8>)], alias: &str) -> Vec<f32> {
    let b = &got
        .iter()
        .find(|(a, _)| a == alias)
        .unwrap_or_else(|| panic!("no {alias} blob"))
        .1;
    let n = i32::from_le_bytes(b[..4].try_into().unwrap()) as usize;
    assert_eq!(b.len(), 4 * (n + 1), "{alias}");
    b[4..]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes(*c))
        .collect()
}

fn near(x: f32, want: f32) -> bool {
    (x - want).abs() < 0.01
}

/// Set parameters like X32-Edit does (`/path ,f value`).
fn set_floats(sim: &Sim, sets: &[(&str, f32)]) {
    let s = UdpSocket::bind("127.0.0.1:0").unwrap();
    for &(addr, v) in sets {
        let m = Message::new(addr, vec![Arg::Float(v)]);
        s.send_to(&m.to_vec(), ("127.0.0.1", sim.port)).unwrap();
    }
}

#[test]
fn subscribed_meters_reflect_engine_levels() {
    let sim = spawn("engine", &[]);
    // X025: the daemon's console follows its store, which starts at the power-on state (faders
    // down); virtual soundcheck plays card in N into ch N. Push ch 1-2 and main LR to 0 dB.
    set_floats(
        &sim,
        &[
            ("/ch/01/mix/fader", 0.75),
            ("/ch/02/mix/fader", 0.75),
            ("/main/st/mix/fader", 0.75),
        ],
    );
    let got = subscribe(
        &sim,
        &[
            (0, [0, 0]),
            (2, [0, 0]),
            (4, [0, 0]),
            (6, [1, 1]),
            (16, [0, 0]),
        ],
        Duration::from_millis(600),
    );
    // /meters/0: ch 1-2 carry the tone (pre-fader), the rest is silent
    let m0 = floats(&got, "meters/0");
    assert_eq!(m0.len(), 70);
    assert!(near(m0[0], 0.1) && near(m0[1], 0.1), "{:?}", &m0[..4]);
    assert!(m0[2..].iter().all(|&x| x == 0.0), "{m0:?}");
    // /meters/2: main LR (both channels centre-panned into LR, X036 -3 dB pan law) = 0.2 / sqrt 2
    // each side, unity dyn gains
    let m2 = floats(&got, "meters/2");
    let lr = 0.2 * std::f32::consts::FRAC_1_SQRT_2;
    assert!(near(m2[22], lr) && near(m2[23], lr), "{m2:?}");
    assert!(m2[25..].iter().all(|&g| g == 1.0), "{m2:?}");
    // /meters/4: input sources 1-2
    let m4 = floats(&got, "meters/4");
    assert!(
        near(m4[0], 0.1) && near(m4[1], 0.1) && m4[2] == 0.0,
        "{m4:?}"
    );
    // /meters/6 strip 1 (ch 2): pre, gate gain, dyn gain, post
    let m6 = floats(&got, "meters/6");
    assert!(near(m6[0], 0.1) && near(m6[3], 0.1), "{m6:?}");
    assert_eq!((m6[1], m6[2]), (1.0, 1.0));
    // /meters/16: no gain reduction anywhere (int16 32767)
    let b16 = &got.iter().find(|(a, _)| a == "meters/16").unwrap().1;
    assert_eq!(b16.len(), 4 + 4 * 48);
    assert_eq!(i16::from_le_bytes([b16[4], b16[5]]), 32767);
}

#[test]
fn synthetic_meters_move() {
    let sim = spawn("synthetic", &["--synthetic-meters"]);
    let a = subscribe(&sim, &[(0, [0, 0])], Duration::from_millis(300));
    let b = subscribe(&sim, &[(0, [0, 0])], Duration::from_millis(300));
    let (a, b) = (floats(&a, "meters/0"), floats(&b, "meters/0"));
    assert!(a.iter().all(|&x| x > 0.0), "{a:?}");
    assert_ne!(a, b);
}
