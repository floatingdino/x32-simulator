//! Offline renderer (X050): multitrack WAVs (or a REAPER project's tracks) + an X32 `.scn` ->
//! any X32 output taps as WAV files, faster than real time and bit-identical to the `x32-sim`
//! daemon (the same console construction, [`x32_sim::session`]; see [`mod@render`]).
//!
//! Forked from wing-simulator `apps/wing-render` @ 957b406 (WAV I/O, input plans, REAPER
//! import, render loop, report).
//!
//! * [`inputs`]: input files -> card in 1..32 (file order / track numbers / `--map`), the
//!   streaming reader with sample-rate conversion.
//! * [`rpp`]: read-only REAPER `.RPP` import (track order or hardware outputs -> card inputs).
//! * [`taps`]: output taps (`mainlr`, `bus/01-02`, `cr`, `card/1-32`, ...), shared with the
//!   daemon's recorder (re-exported from [`x32_sim::taps`], X051).
//! * [`mod@render`]: the render pipeline (input / engine / output stages) and its report.
//! * [`wav`]: dependency-free WAV reader / writer (float, 24-bit, RF64; re-exported from
//!   [`x32_sim::wav`], shared with the daemon's recorder, X051).
//! * [`perf`]: the X060 performance suite (worst-case scene, serial / hot / paced timing; the
//!   `x32-perf` binary, `docs/perf.md`).
//! * [`soak`]: the X061 soak test's sample rows, histogram percentiles and verdict (the
//!   `x32-soak` binary, `docs/soak.md`).
//! * [`report_json`]: the JSON render report (`--report`).
//! * [`verify`]: the hardware verification kit (X062, `x32-verify`): stimulus, scenes, REAPER
//!   session, analysis and parameter fitting against recordings from a real X32.

pub mod inputs;
pub mod perf;
pub mod render;
pub mod rpp;
pub mod soak;
pub mod verify;
pub use x32_sim::{taps, wav};

use serde_json::{json, Value};

pub use inputs::{plan_from_files, plan_from_map, InputPlan, InputReader};
pub use render::{render, Output, Progress, RenderConfig, RenderReport};
pub use rpp::{plan_from_rpp, RppMapping};
pub use taps::TapSpec;
pub use x32_sim::session::Recall;

/// The JSON render report (`--report FILE`).
pub fn report_json(plan: &InputPlan, cfg: &RenderConfig, rep: &RenderReport) -> Value {
    let num = |x: f64| {
        if x.is_finite() {
            json!((x * 100.0).round() / 100.0)
        } else {
            Value::Null
        }
    };
    let opt = |x: Option<f64>| x.map_or(Value::Null, num);
    json!({
        "tool": format!("x32-render {}", env!("CARGO_PKG_VERSION")),
        "scene": rep.scene,
        "routing": rep.routing,
        "virtual_soundcheck": cfg.soundcheck,
        "sample_rate": cfg.rate,
        "block": cfg.block,
        "engine_workers": cfg.workers,
        "io_threads": cfg.io_threads,
        "format": match cfg.format { wav::SampleFormat::F32 => "f32", wav::SampleFormat::S24 => "s24" },
        "start_frame": cfg.start,
        "frames": rep.frames,
        "seconds": num(rep.seconds),
        "build_seconds": num(rep.build_seconds),
        "render_seconds": (rep.render_seconds * 1000.0).round() / 1000.0,
        "speed_x_realtime": num(rep.speed_x_realtime),
        "stage_busy_seconds": {
            "input": num(rep.stage_seconds[0]),
            "engine": num(rep.stage_seconds[1]),
            "output": num(rep.stage_seconds[2]),
        },
        "inputs": plan.describe(),
        "notes": plan.notes.iter().chain(&rep.notes).collect::<Vec<_>>(),
        "outputs": rep.taps.iter().map(|t| json!({
            "tap": t.name,
            "file": t.file.display().to_string(),
            "channels": t.channels,
            "peak_dbfs": num(t.peak_dbfs),
            "true_peak_dbtp": num(t.true_peak_dbtp),
            "lufs_integrated": opt(t.lufs_integrated),
            "lra_lu": opt(t.lra),
            "short_term_max_lufs": opt(t.short_term_max),
        })).collect::<Vec<_>>(),
    })
}
