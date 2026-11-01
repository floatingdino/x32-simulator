//! X050: 10 s of the user's real multitrack (32 x 44.1 kHz 24-bit WAVs + REAPER project, read
//! only, never committed) through `Rivers.scn` with virtual soundcheck, converted to 48 kHz.
//! Reports the speed factor. `#[ignore]`d (needs the session; run with `make check-full`).
//!
//! The session is found at `$X32_MULTITRACK` (the `.RPP` or its folder), else at
//! `fixtures/2025-10-13 (GRACE:ELLY)/` of this checkout; the test skips if neither exists.

use std::path::{Path, PathBuf};

use x32_render::{plan_from_rpp, render, Output, Recall, RenderConfig, RppMapping, TapSpec};

fn session() -> Option<PathBuf> {
    let p = std::env::var_os("X32_MULTITRACK")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/2025-10-13 (GRACE:ELLY)")
        });
    if p.is_file() {
        return Some(p);
    }
    std::fs::read_dir(&p)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|f| f.extension().is_some_and(|x| x.eq_ignore_ascii_case("rpp")))
}

#[test]
#[ignore = "slow: needs the real multitrack session ($X32_MULTITRACK); run with make check-full"]
fn real_multitrack_10s() {
    let Some(rpp) = session() else {
        eprintln!("real multitrack not found (set X32_MULTITRACK): skipped");
        return;
    };
    let plan = plan_from_rpp(&rpp, RppMapping::Auto).unwrap();
    assert!(plan.sources.len() >= 20, "{}", plan.describe().join("\n"));
    let out = std::env::temp_dir().join(format!("x32render-real-{}", std::process::id()));
    std::fs::create_dir_all(&out).unwrap();
    let scene = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/Rivers.scn");
    // Rivers was saved with most DCAs muted: unmute them so main LR carries the mix
    let lines: Vec<String> = (1..=8).map(|n| format!("/dca/{n}/on ON")).collect();
    let recall = Recall {
        scene: Some(&scene),
        lines: &lines,
    };
    let taps = ["mainlr", "bus/01-02", "card/1-32"];
    let cfg = RenderConfig {
        start: 600 * 48_000,
        end: Some(610 * 48_000),
        outputs: taps
            .iter()
            .map(|t| {
                let tap = TapSpec::parse(t).unwrap();
                Output {
                    path: out.join(tap.file_name()),
                    tap,
                }
            })
            .collect(),
        ..RenderConfig::default()
    };
    let rep = render(&recall, &plan, &cfg, |_| {}).unwrap();
    let _ = std::fs::remove_dir_all(&out);
    let [i, e, o] = rep.stage_seconds;
    eprintln!(
        "real multitrack: {} sources, 10 s rendered in {:.2} s = {:.1}x real time \
         ({} engine workers; busy input {i:.2} s, engine {e:.2} s, output {o:.2} s); {}",
        plan.sources.len(),
        rep.render_seconds,
        rep.speed_x_realtime,
        cfg.workers,
        rep.routing
    );
    for t in &rep.taps {
        eprintln!(
            "  {:<10} peak {:.1} dBFS, true peak {:.1} dBTP, {:?} LUFS",
            t.name, t.peak_dbfs, t.true_peak_dbtp, t.lufs_integrated
        );
    }
    assert_eq!(rep.frames, 480_000);
    let main = &rep.taps[0];
    assert!(main.peak_dbfs > -60.0, "main LR carries the mix: {main:?}");
    assert!(main.lufs_integrated.is_some());
    assert!(rep
        .notes
        .iter()
        .any(|n| n.contains("converted to 48000 Hz")));
}
