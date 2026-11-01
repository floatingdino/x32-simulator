//! `x32-render`: offline renderer (X050). See `docs/user/x32-render.md`.
//!
//! ```text
//! x32-render [--scene show.scn] (--inputs <dir|files>[,...] | --rpp project.RPP | --map card:1=f.wav,...)
//!            [--out TAP[=FILE]]... [--out-dir DIR] [--format f32|s24] [--rate 48000|44100]
//!            [--no-resample] [--start S] [--length S | --end S] [--tail S]
//!            [--no-virtual-soundcheck] [--set "/path value"]... [--rpp-map auto|tracks|hwout]
//!            [--workers N] [--io-threads N] [--block 64] [--report FILE.json] [--dry-run]
//!            [--quiet] [--version]
//! ```
//!
//! Inputs: `--inputs` (repeatable, comma-separated) files or directories of WAVs on card in
//! 1..32 by track number in the file names, else by name order (`x32_render::inputs`); `--map`
//! assigns explicitly; `--rpp` reads a REAPER project (read-only, `x32_render::rpp`).
//! Outputs: `--out TAP=FILE` per output (default `mainlr`; `--out bus/01-02` alone writes
//! `<out-dir>/bus-01-02.wav`); taps in `x32_render::taps`. A summary (peak, true peak, LUFS,
//! LRA per output, speed) goes to stdout, progress to stderr.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use x32_render::wav::SampleFormat;
use x32_render::{
    plan_from_files, plan_from_map, plan_from_rpp, render, report_json, InputPlan, Output, Recall,
    RenderConfig, RppMapping, TapSpec,
};

const USAGE: &str = "usage: x32-render [--scene show.scn] (--inputs <dir|files> | --rpp project.RPP \
| --map card:1=file.wav,...) [--out TAP[=FILE]]... [--out-dir DIR] [--format f32|s24] \
[--rate 48000|44100] [--no-resample] [--start S] [--length S | --end S] [--tail S] \
[--no-virtual-soundcheck] [--set \"/path value\"]... [--rpp-map auto|tracks|hwout] [--workers N] \
[--io-threads N] [--block 64] [--report FILE.json] [--dry-run] [--quiet] [--version]
taps: mainlr, mc, bus/N[-M], mtx/N[-M], ch/N[-M], auxin/N, fxrtn/N (optional @in|@preeq|@posteq|@pre), \
cr, phones, card/1-32, local/1-16, aux/1-6, p16/1-16, aes50a/1-48, aes50b/1-48";

#[derive(Debug)]
struct Args {
    scene: Option<PathBuf>,
    inputs: Vec<PathBuf>,
    rpp: Option<PathBuf>,
    rpp_map: RppMapping,
    map: Option<String>,
    outs: Vec<String>,
    out_dir: PathBuf,
    format: SampleFormat,
    rate: u32,
    resample: bool,
    start: f64,
    length: Option<f64>,
    end: Option<f64>,
    tail: f64,
    soundcheck: bool,
    sets: Vec<String>,
    workers: usize,
    io_threads: usize,
    block: usize,
    report: Option<PathBuf>,
    dry_run: bool,
    quiet: bool,
}

fn parse_args(mut it: impl Iterator<Item = String>) -> Result<Args, String> {
    let d = RenderConfig::default();
    let mut a = Args {
        scene: None,
        inputs: Vec::new(),
        rpp: None,
        rpp_map: RppMapping::Auto,
        map: None,
        outs: Vec::new(),
        out_dir: PathBuf::from("."),
        format: SampleFormat::F32,
        rate: 48_000,
        resample: true,
        start: 0.0,
        length: None,
        end: None,
        tail: 0.0,
        soundcheck: true,
        sets: Vec::new(),
        workers: d.workers,
        io_threads: d.io_threads,
        block: d.block,
        report: None,
        dry_run: false,
        quiet: false,
    };
    while let Some(flag) = it.next() {
        let mut val = || it.next().ok_or(format!("{flag} needs a value"));
        let secs = |s: String, f: &str| -> Result<f64, String> {
            s.parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .ok_or(format!("{f}: bad seconds '{s}'"))
        };
        let int = |s: String, f: &str| -> Result<usize, String> {
            s.parse::<usize>().map_err(|e| format!("{f}: {e}"))
        };
        match flag.as_str() {
            "--scene" => a.scene = Some(val()?.into()),
            "--inputs" | "-i" => a.inputs.extend(
                val()?
                    .split(',')
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| PathBuf::from(s.trim())),
            ),
            "--rpp" => a.rpp = Some(val()?.into()),
            "--rpp-map" => {
                a.rpp_map = match val()?.as_str() {
                    "auto" => RppMapping::Auto,
                    "tracks" | "order" => RppMapping::TrackOrder,
                    "hwout" | "hw" => RppMapping::HwOut,
                    v => return Err(format!("--rpp-map: '{v}' (auto|tracks|hwout)")),
                }
            }
            "--map" => {
                let m = val()?;
                a.map = Some(match a.map.take() {
                    Some(prev) => format!("{prev},{m}"),
                    None => m,
                });
            }
            "--out" | "-o" => a.outs.push(val()?),
            "--out-dir" => a.out_dir = val()?.into(),
            "--format" => {
                let v = val()?;
                a.format = SampleFormat::parse(&v).ok_or(format!("--format: '{v}' (f32|s24)"))?
            }
            "--rate" => a.rate = val()?.parse().map_err(|e| format!("--rate: {e}"))?,
            "--no-resample" => a.resample = false,
            "--start" => a.start = secs(val()?, "--start")?,
            "--length" => a.length = Some(secs(val()?, "--length")?),
            "--end" => a.end = Some(secs(val()?, "--end")?),
            "--tail" => a.tail = secs(val()?, "--tail")?,
            "--no-virtual-soundcheck" => a.soundcheck = false,
            "--virtual-soundcheck" => a.soundcheck = true,
            "--set" => a.sets.push(val()?),
            "--workers" => a.workers = int(val()?, "--workers")?,
            "--io-threads" => a.io_threads = int(val()?, "--io-threads")?.max(1),
            "--block" => a.block = int(val()?, "--block")?,
            "--report" => a.report = Some(val()?.into()),
            "--dry-run" => a.dry_run = true,
            "--quiet" | "-q" => a.quiet = true,
            "-h" | "--help" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    let sources = [!a.inputs.is_empty() || a.map.is_some(), a.rpp.is_some()];
    if !sources.iter().any(|&x| x) {
        return Err(format!("no inputs (--inputs, --rpp or --map)\n{USAGE}"));
    }
    if a.rpp.is_some() && (a.map.is_some() || !a.inputs.is_empty()) {
        return Err("--rpp cannot be combined with --inputs / --map".into());
    }
    if ![44_100, 48_000].contains(&a.rate) {
        return Err("--rate must be 48000 or 44100 (the X32's rates)".into());
    }
    if a.length.is_some() && a.end.is_some() {
        return Err("--length and --end are exclusive".into());
    }
    if a.end.is_some_and(|e| e <= a.start) {
        return Err("--end must be after --start".into());
    }
    if a.outs.is_empty() {
        a.outs.push("mainlr".into());
    }
    Ok(a)
}

fn outputs(a: &Args) -> Result<Vec<Output>, String> {
    let mut v: Vec<Output> = Vec::new();
    for o in &a.outs {
        let (tap, file) = match o.split_once('=') {
            Some((t, f)) => (TapSpec::parse(t)?, Some(PathBuf::from(f))),
            None => (TapSpec::parse(o)?, None),
        };
        let path = match file {
            Some(f) if f.is_absolute() => f,
            Some(f) => a.out_dir.join(f),
            None => a.out_dir.join(tap.file_name()),
        };
        if v.iter().any(|x| x.path == path) {
            return Err(format!("{}: written by two --out", path.display()));
        }
        v.push(Output { tap, path });
    }
    Ok(v)
}

fn plan(a: &Args) -> Result<InputPlan, String> {
    if let Some(r) = &a.rpp {
        return plan_from_rpp(r, a.rpp_map);
    }
    if let Some(m) = &a.map {
        let base = a.inputs.iter().find(|p| p.is_dir()).map(PathBuf::as_path);
        return plan_from_map(m, base.or(Some(Path::new("."))));
    }
    plan_from_files(&a.inputs)
}

fn fmt_db(x: f64, unit: &str) -> String {
    if x.is_finite() {
        format!("{x:7.2} {unit}")
    } else {
        format!("   -inf {unit}")
    }
}

fn run(a: Args) -> Result<(), String> {
    let say = |s: &str| {
        if !a.quiet {
            eprintln!("{s}");
        }
    };
    let outs = outputs(&a)?;
    let plan = plan(&a)?;
    for l in plan.describe() {
        say(&l);
    }
    for n in &plan.notes {
        say(&format!("note: {n}"));
    }
    let frames = |s: f64| (s * a.rate as f64).round() as u64;
    let start = frames(a.start);
    let cfg = RenderConfig {
        rate: a.rate,
        block: a.block,
        workers: a.workers,
        io_threads: a.io_threads,
        start,
        end: a.end.map(frames).or(a.length.map(|l| start + frames(l))),
        tail: frames(a.tail),
        outputs: outs,
        format: a.format,
        soundcheck: a.soundcheck,
        resample: a.resample,
    };
    if a.dry_run {
        for n in plan.validate(a.rate, a.resample)? {
            say(&format!("note: {n}"));
        }
        for o in &cfg.outputs {
            println!("{} -> {}", o.tap.name, o.path.display());
        }
        return Ok(());
    }
    let recall = Recall {
        scene: a.scene.as_deref(),
        lines: &a.sets,
    };
    let mut last = Instant::now();
    let rep = render(&recall, &plan, &cfg, |p| {
        if !a.quiet && (last.elapsed().as_secs_f64() > 0.25 || p.done == p.total) {
            last = Instant::now();
            eprint!(
                "\r{:5.1}%  {:8.1} / {:.1} s  {:5.1}x real time ",
                p.fraction() * 100.0,
                p.done as f64 / p.rate as f64,
                p.total as f64 / p.rate as f64,
                p.speed()
            );
        }
    })?;
    if !a.quiet {
        eprintln!();
    }
    say(&format!("scene {}", rep.scene));
    say(&format!("routing: {}", rep.routing));
    for n in &rep.notes {
        say(&format!("note: {n}"));
    }
    for t in &rep.taps {
        let lufs = t
            .lufs_integrated
            .map_or("    -- LUFS".to_string(), |l| format!("{l:6.1} LUFS"));
        let lra = t
            .lra
            .map_or("   -- LU".to_string(), |l| format!("{l:5.1} LU"));
        println!(
            "{:<14} peak {}  true peak {}  {lufs}  LRA {lra}  -> {}",
            t.name,
            fmt_db(t.peak_dbfs, "dBFS"),
            fmt_db(t.true_peak_dbtp, "dBTP"),
            t.file.display()
        );
    }
    println!(
        "rendered {:.1} s in {:.2} s ({:.1}x real time, {} Hz, {} engine workers, {} input threads)",
        rep.seconds, rep.render_seconds, rep.speed_x_realtime, cfg.rate, cfg.workers, cfg.io_threads
    );
    let [i, e, o] = rep.stage_seconds;
    say(&format!(
        "busy: input {i:.2} s, engine {e:.2} s, output {o:.2} s (console built in {:.2} s)",
        rep.build_seconds
    ));
    if let Some(p) = &a.report {
        let text = serde_json::to_string_pretty(&report_json(&plan, &cfg, &rep))
            .map_err(|e| e.to_string())?;
        std::fs::write(p, text + "\n").map_err(|e| format!("{}: {e}", p.display()))?;
        say(&format!("report {}", p.display()));
    }
    Ok(())
}

fn main() -> ExitCode {
    let mut argv = std::env::args().skip(1).peekable();
    if argv.peek().is_some_and(|a| a == "--version" || a == "-V") {
        println!("x32-render {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    match parse_args(argv).and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("x32-render: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Result<Args, String> {
        parse_args(v.iter().map(|s| s.to_string()))
    }

    #[test]
    fn cli() {
        let a = args(&[
            "--scene",
            "m.scn",
            "--inputs",
            "a,b",
            "--inputs",
            "c",
            "--out",
            "mainlr=mix.wav",
            "--out",
            "bus/01-02",
            "--out-dir",
            "renders",
            "--rate",
            "44100",
            "--workers",
            "3",
            "--start",
            "1.5",
            "--length",
            "10",
            "--set",
            "/ch/01/mix/on OFF",
            "--format",
            "s24",
            "--no-virtual-soundcheck",
        ])
        .unwrap();
        assert_eq!(a.inputs.len(), 3);
        assert_eq!(
            (a.rate, a.workers, a.start, a.length),
            (44_100, 3, 1.5, Some(10.0))
        );
        assert_eq!(a.sets, ["/ch/01/mix/on OFF"]);
        assert!(!a.soundcheck && a.format == SampleFormat::S24);
        let o = outputs(&a).unwrap();
        assert_eq!(o[0].path, Path::new("renders/mix.wav"));
        assert_eq!(o[1].path, Path::new("renders/bus-01-02.wav"));
        assert_eq!(o[1].tap.width(), 2);
        // defaults: main LR, 48 kHz, virtual soundcheck on
        let d = args(&["--inputs", "a"]).unwrap();
        assert_eq!(d.outs, ["mainlr"]);
        assert!(d.soundcheck && d.resample && d.rate == 48_000);
        assert!(outputs(&args(&["-i", "a", "-o", "mainlr", "-o", "main"]).unwrap()).is_err());
        assert!(args(&["--out", "o"]).is_err()); // no inputs
        assert!(args(&["--inputs", "a", "--rate", "96000"]).is_err());
        assert!(args(&["--inputs", "a", "--start", "5", "--end", "2"]).is_err());
        assert!(args(&["--inputs", "a", "--length", "5", "--end", "6"]).is_err());
        assert!(args(&["--rpp", "p", "--map", "card:1=x"]).is_err());
        assert!(args(&["--rpp", "p", "--rpp-map", "bogus"]).is_err());
        assert!(args(&["--bogus"]).is_err());
    }
}
