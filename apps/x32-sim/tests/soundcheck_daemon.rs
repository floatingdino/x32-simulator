//! X025: the daemon binary with `--scene Rivers.scn` reports virtual soundcheck (default on) in
//! `status.json` and the `soundcheck` control command switches it, without touching the scene.
//! Dummy clock, own state dir, ephemeral loopback OSC port.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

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

#[test]
fn daemon_virtual_soundcheck_status_and_command() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let state = std::env::temp_dir().join(format!("x32sim-x025-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&state);
    let mut sim = Command::new(env!("CARGO_BIN_EXE_x32-sim"))
        .args(["--dummy-clock", "--no-rt", "--seconds", "20", "--no-hostio"])
        .args([
            "--osc-port",
            "0",
            "--osc-bind",
            "127.0.0.1",
            "--ip",
            "127.0.0.1",
        ])
        .args(["--dummy-tone", "28"])
        .arg("--state-dir")
        .arg(&state)
        .arg("--scene")
        .arg(root.join("fixtures/Rivers.scn"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn x32-sim");
    let status = state.join("status.json");
    let t0 = Instant::now();
    let st = loop {
        let v: Option<serde_json::Value> = std::fs::read_to_string(&status)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok());
        if let Some(v) = v.filter(|v| v["routing"]["attached"] == true) {
            break v;
        }
        if t0.elapsed() > Duration::from_secs(15) {
            let _ = sim.kill();
            panic!("no status.json with an attached console");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(st["virtual_soundcheck"], true, "{st}");
    assert_eq!(st["routing"]["switch"], "REC");
    assert_eq!(st["routing"]["soundcheck_strips"], 32);
    let r = ctl(&state, "soundcheck off");
    assert!(
        r.starts_with("virtual soundcheck off, /config/routing REC"),
        "{r}"
    );
    assert!(r.contains("0 strips from card in"), "{r}");
    // persisted for the next start (X054)
    assert_eq!(
        std::fs::read_to_string(state.join("virtual-soundcheck")).unwrap(),
        "off\n"
    );
    let r = ctl(&state, "soundcheck");
    assert!(r.starts_with("virtual soundcheck off"), "{r}");
    let r = ctl(&state, "soundcheck on");
    assert!(
        r.contains("32 strips from card in (32 by virtual soundcheck)"),
        "{r}"
    );
    let st: serde_json::Value = serde_json::from_str(&ctl(&state, "status")).unwrap();
    assert_eq!(st["routing"]["switch"], "REC", "the scene keeps REC");
    // X054: the start scene and the show are reported
    assert!(
        st["scene_file"].as_str().unwrap().ends_with("Rivers.scn"),
        "{st}"
    );
    assert_eq!(st["show"]["position"], -1, "{st}");
    ctl(&state, "quit");
    let t0 = Instant::now();
    while sim.try_wait().unwrap().is_none() {
        assert!(
            t0.elapsed() < Duration::from_secs(10),
            "daemon did not quit"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = std::fs::remove_dir_all(&state);
}
