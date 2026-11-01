//! Runs `tools/protocol-probe/x32edit_client.py` (X32-Edit 4.4.1's connect sequence, protocol.md
//! section 3) against `x32-sim` on an ephemeral loopback port. Skipped when `python3` is absent.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};

#[test]
fn x32edit_client_passes_against_x32_sim() {
    if Command::new("python3")
        .arg("--version")
        .output()
        .map(|o| !o.status.success())
        .unwrap_or(true)
    {
        eprintln!("python3 not found: skipping");
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    // own state dir: never touch the user's real control socket / status.json
    let state = std::env::temp_dir().join(format!("x32sim-x012-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&state);
    let mut sim = Command::new(env!("CARGO_BIN_EXE_x32-sim"))
        .args(["--dummy-clock", "--no-rt", "--seconds", "20", "--no-hostio"])
        .arg("--state-dir")
        .arg(&state)
        .args([
            "--osc-port",
            "0",
            "--osc-bind",
            "127.0.0.1",
            "--ip",
            "127.0.0.1",
        ])
        .arg("--scene")
        .arg(root.join("fixtures/Rivers.scn"))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn x32-sim");
    let mut lines = BufReader::new(sim.stdout.take().unwrap()).lines();
    let mut port = None;
    let mut seen = Vec::new();
    for line in lines.by_ref().take(20) {
        let line = line.unwrap();
        if let Some(rest) = line.strip_prefix("osc listening on 127.0.0.1:") {
            port = rest.split_whitespace().next().map(str::to_owned);
            break;
        }
        seen.push(line);
    }
    // keep draining the daemon's stdout so it never blocks on a full pipe
    std::thread::spawn(move || for _ in lines {});
    let Some(port) = port else {
        let _ = sim.kill();
        panic!("x32-sim did not report its OSC port: {seen:?}");
    };
    assert!(
        seen.iter()
            .any(|l| l.contains("Rivers.scn") && l.contains(", 0 rejected")),
        "{seen:?}"
    );
    let out = Command::new("python3")
        .arg(root.join("tools/protocol-probe/x32edit_client.py"))
        .args(["--host", "127.0.0.1", "--port", &port, "--seconds", "3"])
        .output()
        .expect("run x32edit_client.py");
    // status.json (rewritten every second) reports the OSC server and X32-Edit's subscriptions
    let status: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(state.join("status.json")).unwrap()).unwrap();
    let _ = sim.kill();
    let _ = sim.wait();
    let _ = std::fs::remove_dir_all(&state);
    assert_eq!(
        status["osc"]["addr"],
        format!("127.0.0.1:{port}"),
        "{status}"
    );
    assert_eq!(status["osc"]["name"], "X32-SIM");
    assert!(
        status["osc"]["subscriptions"].as_u64().unwrap() >= 8,
        "{status}"
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.trim_end().ends_with("OK"),
        "x32edit_client.py failed:\n{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // the sync replies come from the loaded scene
    assert!(stdout.contains("node /ch/01/config"), "{stdout}");
}
