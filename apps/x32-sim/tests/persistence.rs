//! X015: console state, show and libraries survive a daemon restart. Runs `x32-sim` twice on an
//! ephemeral loopback port with a temp `--state-dir` (never the user's real state dir or 10023):
//! the first run takes edits and a scene save over OSC and exits (flushing the autosave); the
//! second run must come up with the same values and recall the scene.

use std::io::{BufRead, BufReader};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use x32_proto::{Arg, Message};

struct Sim {
    child: Child,
    addr: SocketAddr,
    sock: UdpSocket,
    log: Vec<String>,
}

impl Drop for Sim {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start(state: &Path, seconds: &str, extra: &[&str]) -> Sim {
    let mut child = Command::new(env!("CARGO_BIN_EXE_x32-sim"))
        .args([
            "--dummy-clock",
            "--no-rt",
            "--no-hostio",
            "--seconds",
            seconds,
        ])
        .arg("--state-dir")
        .arg(state)
        .args([
            "--osc-port",
            "0",
            "--osc-bind",
            "127.0.0.1",
            "--ip",
            "127.0.0.1",
        ])
        .args(extra)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn x32-sim");
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut log = Vec::new();
    let mut port = None;
    for line in lines.by_ref().take(30) {
        let line = line.unwrap();
        if let Some(rest) = line.strip_prefix("osc listening on 127.0.0.1:") {
            port = rest
                .split_whitespace()
                .next()
                .and_then(|p| p.parse::<u16>().ok());
            break;
        }
        log.push(line);
    }
    std::thread::spawn(move || for _ in lines {});
    let port = port.unwrap_or_else(|| panic!("no OSC port: {log:?}"));
    let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    sock.set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    Sim {
        child,
        addr: SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        sock,
        log,
    }
}

impl Sim {
    fn send(&self, addr: &str, args: Vec<Arg>) {
        self.sock
            .send_to(&Message::new(addr, args).to_vec(), self.addr)
            .unwrap();
    }

    fn wait(&self, addr: &str) -> Message {
        let end = Instant::now() + Duration::from_secs(3);
        let mut buf = [0u8; 65536];
        while Instant::now() < end {
            if let Ok((n, _)) = self.sock.recv_from(&mut buf) {
                let m = Message::decode(&buf[..n]).unwrap();
                if m.addr == addr {
                    return m;
                }
            }
        }
        panic!("no {addr} reply");
    }

    fn get(&self, path: &str) -> Arg {
        self.send(path, vec![]);
        self.wait(path).args[0].clone()
    }

    fn wait_exit(mut self) {
        let end = Instant::now() + Duration::from_secs(30);
        while Instant::now() < end {
            if self.child.try_wait().unwrap().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("x32-sim did not exit");
    }
}

fn s(v: &str) -> Arg {
    Arg::Str(v.into())
}

#[test]
fn state_persists_across_restart() {
    let state = std::env::temp_dir().join(format!("x32sim-x015-restart-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&state);

    let a = start(&state, "3", &[]);
    a.send("/ch/03/mix/fader", vec![Arg::Float(0.25)]);
    a.send("/ch/03/config/name", vec![s("Vox")]);
    let fader = a.get("/ch/03/mix/fader");
    a.send(
        "/save",
        vec![s("scene"), Arg::Int(2), s("Kept"), s("restart")],
    );
    assert_eq!(a.wait("/save").args, [s("scene"), Arg::Int(1)]);
    a.send(
        "/save",
        vec![s("libchan"), Arg::Int(4), s("VoxPre"), Arg::Int(2)],
    );
    assert_eq!(a.wait("/save").args, [s("libchan"), Arg::Int(1)]);
    a.send("/add", vec![s("cue"), Arg::Int(120), s("Go")]);
    assert_eq!(a.wait("/add").args, [s("cue"), Arg::Int(1)]);
    // changed after the scene save: the restart must keep this, not the scene
    a.send("/ch/04/mix/fader", vec![Arg::Float(0.5)]);
    let fader4 = a.get("/ch/04/mix/fader");
    a.wait_exit();
    assert!(state.join("state.scn").exists());
    assert!(state.join("shows/current/002.scn").exists());
    assert!(state.join("libs/ch/005.chn").exists());

    let b = start(&state, "3", &[]);
    assert!(
        b.log
            .iter()
            .any(|l| l.contains("state.scn") && l.contains(", 0 rejected")),
        "{:?}",
        b.log
    );
    assert_eq!(b.get("/ch/03/mix/fader"), fader);
    assert_eq!(b.get("/ch/03/config/name"), s("Vox"));
    assert_eq!(b.get("/ch/04/mix/fader"), fader4);
    assert_eq!(b.get("/-show/showfile/scene/002/name"), s("Kept"));
    assert_eq!(b.get("/-show/showfile/scene/002/hasdata"), Arg::Int(1));
    assert_eq!(b.get("/-libs/ch/005/name"), s("VoxPre"));
    assert_eq!(b.get("/-show/showfile/cue/000/numb"), Arg::Int(120));
    b.send("/ch/03/mix/fader", vec![Arg::Float(0.0)]);
    b.send("/load", vec![s("scene"), Arg::Int(2)]);
    assert_eq!(b.wait("/load").args, [s("scene"), Arg::Int(1)]);
    assert_eq!(b.get("/ch/03/mix/fader"), fader);
    drop(b);

    // --fresh starts from power-on but keeps the show files (entries come back from them)
    let c = start(&state, "1", &["--fresh"]);
    assert_eq!(c.get("/ch/03/config/name"), s(""));
    assert_eq!(c.get("/-show/showfile/scene/002/name"), s("Kept"));
    drop(c);
    let _ = std::fs::remove_dir_all(&state);
}
