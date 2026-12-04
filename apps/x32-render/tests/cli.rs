//! The `x32-render` binary end to end: inputs by track number, a scene, `--set`, several taps
//! (stereo stem, physical outputs), 24-bit output, start / length, `--report`, `--dry-run`.

use std::path::Path;
use std::process::Command;

use x32_render::wav::{read_all, WavWriter};

#[test]
fn renders_taps_and_writes_a_report() {
    let d = std::env::temp_dir().join(format!("x32render-cli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let (inp, out) = (d.join("in"), d.join("out"));
    std::fs::create_dir_all(&inp).unwrap();
    for (name, f) in [("01 Kick.wav", 60.0), ("02 Snare.wav", 200.0)] {
        let s: Vec<f32> = (0..48_000)
            .map(|i| (0.3 * (2.0 * std::f64::consts::PI * f * i as f64 / 48_000.0).sin()) as f32)
            .collect();
        let mut w = WavWriter::create(&inp.join(name), 1, 48_000).unwrap();
        w.write_interleaved(&s).unwrap();
        w.finish().unwrap();
    }
    let scene = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/Rivers.scn");
    let bin = env!("CARGO_BIN_EXE_x32-render");
    let o = Command::new(bin)
        .arg("--inputs")
        .arg(&inp)
        .arg("--scene")
        .arg(&scene)
        .args(["--set", "/dca/1/on ON", "--out", "mainlr=mix.wav"])
        .args([
            "--out",
            "bus/01-02",
            "--out",
            "local/1-2",
            "--format",
            "s24",
        ])
        .args(["--start", "0.25", "--length", "0.5", "--workers", "1"])
        .arg("--out-dir")
        .arg(&out)
        .arg("--report")
        .arg(d.join("report.json"))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&o.stdout);
    let stderr = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("real time"), "{stdout}");
    assert!(stderr.contains("card  1 <- 01 Kick.wav ch1"), "{stderr}");
    for (f, ch) in [("mix.wav", 2), ("bus-01-02.wav", 2), ("local-1-2.wav", 2)] {
        let (info, _) = read_all(&out.join(f)).unwrap();
        assert_eq!(
            (info.channels, info.bits, info.frames),
            (ch, 24, 24_000),
            "{f}"
        );
    }
    let rep: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(d.join("report.json")).unwrap()).unwrap();
    assert_eq!(rep["frames"], 24_000);
    assert_eq!(rep["start_frame"], 12_000);
    assert_eq!(rep["virtual_soundcheck"], true);
    assert_eq!(rep["outputs"].as_array().unwrap().len(), 3);
    assert!(
        rep["outputs"][0]["peak_dbfs"].as_f64().unwrap() > -60.0,
        "{rep}"
    );

    let o = Command::new(bin)
        .arg("--inputs")
        .arg(&inp)
        .args(["--dry-run", "--out", "cr"])
        .output()
        .unwrap();
    assert!(o.status.success());
    // the path is printed with the platform's separator
    let want = format!("cr -> {}", Path::new(".").join("cr.wav").display());
    assert!(String::from_utf8_lossy(&o.stdout).contains(&want));
    let o = Command::new(bin)
        .arg("--inputs")
        .arg(&inp)
        .args(["--out", "bus/17"])
        .output()
        .unwrap();
    assert!(!o.status.success());
    let _ = std::fs::remove_dir_all(&d);
}
