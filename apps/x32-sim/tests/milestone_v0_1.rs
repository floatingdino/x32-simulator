//! X014 milestone v0.1 (X32-Edit control loop), end to end against the shipped `x32-sim` binary
//! with `fixtures/Rivers.scn` (dummy clock, temp `--state-dir`, ephemeral loopback OSC port):
//!
//! 1. `tools/protocol-probe/x32edit_client.py` replays X32-Edit 4.4.1's connect sequence and a
//!    full Mixer -> PC sync of every node in X32-Edit's tree (3,442 `/node` requests,
//!    stop-and-wait with its 500 ms re-send); every reply carries values, and every Rivers.scn
//!    line comes back byte-identical.
//! 2. Edits round-trip between two `/xremote` clients (leaf `,f`/`,i`/`,s` sets, `/ ,s` text
//!    sets, multi-arg node sets): the other client gets the push, the sender no echo.
//! 3. Scene save / recall via OSC (`/save scene`, `/load scene`, `/-action/goscene`), pushed to
//!    every `/xremote` client including the one that asked.
//! 4. Persistence: after `quit` and a restart without `--scene`, a full sync returns the same
//!    console state and the show keeps the saved scene.
//!
//! The python part is skipped (with a message) when `python3` is absent; everything else runs.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use x32_model::Schema;
use x32_proto::{Arg, Message};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct Sim {
    child: Child,
    port: u16,
    log: Vec<String>,
}

impl Drop for Sim {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start(state: &Path, extra: &[&str]) -> Sim {
    let mut child = Command::new(env!("CARGO_BIN_EXE_x32-sim"))
        .args([
            "--dummy-clock",
            "--no-rt",
            "--no-hostio",
            "--seconds",
            "120",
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
    for line in lines.by_ref().take(40) {
        let line = line.unwrap();
        if let Some(rest) = line.strip_prefix("osc listening on 127.0.0.1:") {
            port = rest.split_whitespace().next().and_then(|p| p.parse().ok());
            break;
        }
        log.push(line);
    }
    // keep draining stdout so the daemon never blocks on a full pipe
    std::thread::spawn(move || for _ in lines {});
    let port = port.unwrap_or_else(|| panic!("x32-sim did not report its OSC port: {log:?}"));
    Sim { child, port, log }
}

impl Sim {
    fn quit(mut self, state: &Path) {
        let o = Command::new(env!("CARGO_BIN_EXE_x32-sim"))
            .arg("--state-dir")
            .arg(state)
            .args(["--ctl", "quit"])
            .output()
            .expect("x32-sim --ctl quit");
        assert!(o.status.success(), "{o:?}");
        let t0 = Instant::now();
        while self.child.try_wait().unwrap().is_none() {
            assert!(
                t0.elapsed() < Duration::from_secs(15),
                "daemon did not quit"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// One OSC client (one UDP socket = one X32-Edit instance as the console sees it).
struct Client {
    sock: UdpSocket,
    to: SocketAddr,
}

impl Client {
    fn new(sim: &Sim) -> Client {
        let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        sock.set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        Client {
            sock,
            to: SocketAddr::from((Ipv4Addr::LOCALHOST, sim.port)),
        }
    }

    fn send(&self, addr: &str, args: Vec<Arg>) {
        self.sock
            .send_to(&Message::new(addr, args).to_vec(), self.to)
            .unwrap();
    }

    /// Every message received within `d`.
    fn drain(&self, d: Duration) -> Vec<Message> {
        let end = Instant::now() + d;
        let mut buf = [0u8; 65536];
        let mut got = Vec::new();
        while Instant::now() < end {
            if let Ok((n, _)) = self.sock.recv_from(&mut buf) {
                if let Ok(m) = Message::decode(&buf[..n]) {
                    got.push(m);
                }
            }
        }
        got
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

    /// X32-Edit's Mixer -> PC sync of `nodes` (stop-and-wait, 500 ms re-send): path -> reply text.
    fn sync(&self, nodes: &[String]) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        let mut buf = [0u8; 65536];
        for path in nodes {
            let want = format!("/{path}");
            let mut reply = None;
            'tries: for _ in 0..6 {
                self.send("/node", vec![Arg::Str(path.clone())]);
                let end = Instant::now() + Duration::from_millis(500);
                while Instant::now() < end {
                    let Ok((n, _)) = self.sock.recv_from(&mut buf) else {
                        continue;
                    };
                    let Ok(m) = Message::decode(&buf[..n]) else {
                        continue;
                    };
                    if let (true, Some(Arg::Str(t))) = (m.addr == "node", m.args.first()) {
                        if t.starts_with(&want) {
                            reply = Some(t.clone());
                            break 'tries;
                        }
                    }
                }
            }
            let t = reply.unwrap_or_else(|| panic!("/node {path}: no reply"));
            out.insert(want, t.trim_end_matches('\n').to_string());
        }
        out
    }
}

fn s(v: &str) -> Arg {
    Arg::Str(v.into())
}

/// Every node of X32-Edit's tree, as X32-Edit requests it (no leading `/`).
fn all_nodes() -> Vec<String> {
    let sc = Schema::get();
    sc.nodes()
        .map(|n| sc.path(n).trim_start_matches('/').to_string())
        .collect()
}

/// `path -> line` of a scene file (header skipped).
fn scene_lines(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .map(|l| (l.split(' ').next().unwrap().to_string(), l.to_string()))
        .collect()
}

fn has_python() -> bool {
    Command::new("python3")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Messages addressed `addr` among `got`.
fn find<'a>(got: &'a [Message], addr: &str) -> Vec<&'a Message> {
    got.iter().filter(|m| m.addr == addr).collect()
}

#[test]
fn x32_edit_control_loop_rivers() {
    let state = std::env::temp_dir().join(format!("x32sim-x014-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&state);
    std::fs::create_dir_all(&state).unwrap();
    let rivers_path = root().join("fixtures/Rivers.scn");
    let rivers = std::fs::read_to_string(&rivers_path).unwrap();
    let nodes = all_nodes();
    assert_eq!(nodes.len(), 3442);

    let sim = start(&state, &["--scene", rivers_path.to_str().unwrap()]);
    assert!(
        sim.log
            .iter()
            .any(|l| l.contains("Rivers.scn") && l.contains(", 0 rejected")),
        "{:?}",
        sim.log
    );

    // ---- 1. X32-Edit connect sequence + full Mixer -> PC sync (python client) ----
    let synced: BTreeMap<String, String> = if has_python() {
        let list = state.join("nodes.txt");
        let dump = state.join("sync.txt");
        std::fs::write(&list, nodes.join("\n")).unwrap();
        let t0 = Instant::now();
        let out = Command::new("python3")
            .arg(root().join("tools/protocol-probe/x32edit_client.py"))
            .args(["--host", "127.0.0.1", "--port", &sim.port.to_string()])
            .args(["--seconds", "2", "--nodes"])
            .arg(&list)
            .arg("--dump")
            .arg(&dump)
            .output()
            .expect("run x32edit_client.py");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.trim_end().ends_with("OK"),
            "x32edit_client.py failed:\n{stdout}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            stdout.contains("sync: 3442/3442 nodes answered, 0 re-sends"),
            "{stdout}"
        );
        eprintln!(
            "x32edit_client.py: connect + full sync + 2 s of subscriptions in {:.2} s\n{stdout}",
            t0.elapsed().as_secs_f64()
        );
        let text = std::fs::read_to_string(&dump).unwrap();
        let replies: Vec<&str> = text.lines().collect();
        assert_eq!(replies.len(), nodes.len());
        nodes
            .iter()
            .zip(replies)
            .map(|(p, r)| (format!("/{p}"), r.to_string()))
            .collect()
    } else {
        eprintln!("python3 not found: full sync from the Rust client only");
        Client::new(&sim).sync(&nodes)
    };
    // every node is answered with its values (an unknown node would come back as the bare path)
    let bare: Vec<_> = synced.iter().filter(|(p, t)| p == t).collect();
    assert!(
        bare.is_empty(),
        "{} nodes without values: {bare:?}",
        bare.len()
    );
    // the console shows the scene: every Rivers.scn line is the node's reply, byte for byte
    // (the console-written `/-stat/...` tail of Rivers.scn, 6 lines, is not in X32-Edit's tree:
    // X32-Edit never requests it)
    let mut rv = scene_lines(&rivers);
    let total = rv.len();
    rv.retain(|p, _| synced.contains_key(p));
    assert_eq!(total - rv.len(), 6);
    assert!(rv.len() > 2000);
    let differ: Vec<_> = rv
        .iter()
        .filter(|(p, l)| synced.get(*p) != Some(*l))
        .map(|(p, l)| (l, synced.get(p)))
        .collect();
    assert!(
        differ.is_empty(),
        "{} differ: {:?}",
        differ.len(),
        &differ[..differ.len().min(5)]
    );

    // ---- 2. edits round-trip between two X32-Edit clients ----
    let a = Client::new(&sim);
    let b = Client::new(&sim);
    a.send("/xremote", vec![]);
    b.send("/xremote", vec![]);
    std::thread::sleep(Duration::from_millis(50));
    let ch1 = a.get("/ch/01/mix/fader");
    let Arg::Float(f1) = ch1 else {
        panic!("{ch1:?}")
    };
    let new_f = if f1 > 0.5 { 0.25 } else { 0.625 };
    b.drain(Duration::from_millis(30));
    a.send("/ch/01/mix/fader", vec![Arg::Float(new_f)]);
    a.send("/ch/01/mix/on", vec![Arg::Int(0)]);
    a.send("/ch/02/config/name", vec![s("EditA")]);
    let got_b = b.drain(Duration::from_millis(150));
    let got_a = a.drain(Duration::from_millis(20));
    // the console quantises to the fader's 1024 steps; the push carries the stored value
    let q = a.get("/ch/01/mix/fader");
    assert!(
        matches!(q, Arg::Float(v) if (v - new_f).abs() < 1e-3),
        "{q:?}"
    );
    let push = find(&got_b, "/ch/01/mix/fader");
    assert_eq!(push.len(), 1, "{got_b:?}");
    assert_eq!(push[0].args, std::slice::from_ref(&q));
    assert_eq!(find(&got_b, "/ch/01/mix/on")[0].args, [Arg::Int(0)]);
    assert_eq!(find(&got_b, "/ch/02/config/name")[0].args, [s("EditA")]);
    assert!(got_a.is_empty(), "no echo to the sender: {got_a:?}");
    // B edits the way X32-Edit's node editors do: text set and multi-arg node set
    b.send("/", vec![s("/ch/03/mix/fader -10")]);
    assert_eq!(
        b.wait("/").args,
        [s("/ch/03/mix/fader -10")],
        "`/` is echoed"
    );
    b.send(
        "/ch/04/eq/1",
        vec![
            Arg::Int(1),
            Arg::Float(0.265),
            Arg::Float(0.5),
            Arg::Float(0.4648),
        ],
    );
    b.send("/ch/05/mix/01/level", vec![Arg::Float(0.5)]);
    let got_a = a.drain(Duration::from_millis(150));
    let fader3 = find(&got_a, "/ch/03/mix/fader");
    assert_eq!(fader3.len(), 1, "{got_a:?}");
    let eq_type = find(&got_a, "/ch/04/eq/1/type");
    assert_eq!(
        eq_type.first().map(|m| m.args.clone()),
        Some(vec![Arg::Int(1)]),
        "{got_a:?}"
    );
    assert_eq!(find(&got_a, "/ch/04/eq/1/g")[0].args, [Arg::Float(0.5)]);
    assert!(!find(&got_a, "/ch/05/mix/01/level").is_empty());
    // a third client (a fresh X32-Edit) sees all of it
    let c = Client::new(&sim);
    assert_eq!(c.get("/ch/01/mix/fader"), q);
    assert_eq!(c.get("/ch/02/config/name"), s("EditA"));
    let n3 = c.sync(&["ch/03/mix".to_string(), "ch/04/eq/1".to_string()]);
    assert!(
        n3["/ch/03/mix"].starts_with("/ch/03/mix OFF  -10.0")
            || n3["/ch/03/mix"].contains(" -10.0 "),
        "{n3:?}"
    );
    assert!(n3["/ch/04/eq/1"].starts_with("/ch/04/eq/1 LShv"), "{n3:?}");

    // ---- 3. scene save / recall via OSC ----
    a.send(
        "/save",
        vec![s("scene"), Arg::Int(5), s("Edited"), s("x014")],
    );
    assert_eq!(a.wait("/save").args, [s("scene"), Arg::Int(1)]);
    let saved = c.sync(&nodes);
    assert!(state.join("shows/current/005.scn").exists());
    assert_eq!(c.get("/-show/showfile/scene/005/name"), s("Edited"));
    assert_eq!(c.get("/-show/showfile/scene/005/hasdata"), Arg::Int(1));
    // change things after the save
    b.send("/ch/01/mix/fader", vec![Arg::Float(0.0)]);
    b.send("/ch/02/config/name", vec![s("Later")]);
    b.send("/main/st/mix/fader", vec![Arg::Float(0.1)]);
    assert_eq!(c.get("/ch/02/config/name"), s("Later"));
    a.drain(Duration::from_millis(50));
    b.drain(Duration::from_millis(1));
    // A recalls: every /xremote client, A included, gets the recalled values pushed
    a.send("/load", vec![s("scene"), Arg::Int(5)]);
    let got_a = a.drain(Duration::from_millis(300));
    let got_b = b.drain(Duration::from_millis(20));
    assert_eq!(find(&got_a, "/load")[0].args, [s("scene"), Arg::Int(1)]);
    for got in [&got_a, &got_b] {
        assert_eq!(
            find(got, "/ch/01/mix/fader").last().map(|m| m.args.clone()),
            Some(vec![q.clone()]),
            "{got:?}"
        );
        assert_eq!(
            find(got, "/ch/02/config/name")
                .last()
                .map(|m| m.args.clone()),
            Some(vec![s("EditA")])
        );
    }
    assert_eq!(c.get("/ch/02/config/name"), s("EditA"));
    // the recalled console state is the saved one (mix and config; show bookkeeping aside),
    // except the main faders while "Safe Main Levels" (`/-prefs/safe_masterlevels`) is on, as
    // on the console
    let safe_main = c.get("/-prefs/safe_masterlevels") == Arg::Int(1);
    let after = c.sync(&nodes);
    let differ: Vec<_> = saved
        .iter()
        .filter(|(p, t)| !p.starts_with("/-") && after.get(*p) != Some(*t))
        .filter(|(p, _)| !(safe_main && p.as_str() == "/main/st/mix"))
        .collect();
    assert!(
        differ.is_empty(),
        "{} differ after /load: {:?}",
        differ.len(),
        &differ[..differ.len().min(5)]
    );
    // `/-action/goscene` recalls too
    b.send("/ch/02/config/name", vec![s("Again")]);
    assert_eq!(c.get("/ch/02/config/name"), s("Again"));
    b.send("/-action/goscene", vec![Arg::Int(5)]);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(c.get("/ch/02/config/name"), s("EditA"));
    assert_eq!(c.get("/-show/prepos/current"), Arg::Int(5));
    // the scene file is a loadable .scn with the edits
    let file = std::fs::read_to_string(state.join("shows/current/005.scn")).unwrap();
    assert!(
        file.lines()
            .any(|l| l.starts_with("/ch/02/config \"EditA\"")),
        "{file:.200}"
    );

    // ---- 4. persistence across a restart (no --scene) ----
    let before = c.sync(&nodes);
    drop((a, b, c));
    sim.quit(&state);
    assert!(state.join("state.scn").exists());
    let sim = start(&state, &[]);
    assert!(
        sim.log
            .iter()
            .any(|l| l.contains("state.scn") && l.contains(", 0 rejected")),
        "{:?}",
        sim.log
    );
    let d = Client::new(&sim);
    let restarted = d.sync(&nodes);
    // everything but the runtime nodes: `/-action` (setclock, last goscene) and `/-stat`
    // (selected channel, fader banks, solo, ...) start fresh, like after a console power cycle
    // without its scene tail (see docs/milestones/v0.1.md, known gaps)
    let differ: Vec<_> = before
        .iter()
        .filter(|(p, _)| !matches!(p.as_str(), "/-action" | "/-stat"))
        .filter(|(p, t)| restarted.get(*p) != Some(*t))
        .map(|(p, t)| (t, restarted.get(p)))
        .collect();
    eprintln!(
        "after restart: {} of {} nodes differ: {differ:?}",
        differ.len(),
        before.len()
    );
    assert!(
        differ.is_empty(),
        "{} differ after restart: {:?}",
        differ.len(),
        &differ[..differ.len().min(8)]
    );
    assert_eq!(d.get("/-show/showfile/scene/005/name"), s("Edited"));
    d.send("/-action/goscene", vec![Arg::Int(5)]);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(d.get("/ch/01/mix/fader"), q);
    drop(d);
    sim.quit(&state);
    let _ = std::fs::remove_dir_all(&state);
}
