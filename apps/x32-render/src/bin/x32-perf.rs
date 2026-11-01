//! `x32-perf`: the X060 performance suite CLI (`x32_render::perf`, results in `docs/perf.md`).
//!
//! ```text
//! x32-perf [--scene worst,worst-linked,rivers,rivers-reaper,power-on] [--block 64,32]
//!          [--workers 0,3,5,7,a7,auto] [--hot N] [--paced N] [--profile] [--survey]
//!          [--fx T1,..,T8] [--multitrack [RPP|DIR]] [--stress N] [--no-workgroup]
//! ```
//!
//! Prints Markdown table rows: mean / p50 / p99 / p99.9 / max (µs), p50 / p99 / max as % of the
//! period, cycles over the period and late wake-ups. Never opens an audio device.

use std::path::PathBuf;
use std::sync::Arc;

use x32_render::perf::{self, Input, Paced, RigConfig, SceneSpec};
use x32_render::{plan_from_rpp, RppMapping};

const USAGE: &str = "usage: x32-perf [--scene worst,worst-linked,rivers,rivers-reaper,power-on] \
[--block 64,32] [--workers 0,3,5,7,a7,auto] [--hot N] [--paced N] [--profile] [--survey] [--fx T1,..,T8] \
[--multitrack [RPP|DIR]] [--start S] [--stress N] [--stress-rt N,PCT] [--no-workgroup] [--no-rt] [--write-scene[-linked] PATH] \
[--burst FRAMES,..] [--deadline FRACTION|daemon,..]";

struct Args {
    scenes: Vec<String>,
    blocks: Vec<usize>,
    workers: Vec<(Option<usize>, bool)>,
    hot: usize,
    paced: usize,
    profile: bool,
    survey: bool,
    write_scene: Option<(PathBuf, bool)>,
    fx: Option<[String; 8]>,
    multitrack: Option<Option<PathBuf>>,
    start: f64,
    stress: usize,
    stress_rt: Vec<u32>,
    workgroup: bool,
    rt: bool,
    burst: Vec<usize>,
    deadline: Vec<Option<f64>>,
}

fn list<T: std::str::FromStr>(s: Option<String>, what: &str) -> Result<Vec<T>, String> {
    s.ok_or(format!("{what} needs a value"))?
        .split(',')
        .map(|x| {
            x.trim()
                .parse()
                .map_err(|_| format!("{what}: bad value {x}"))
        })
        .collect()
}

fn parse() -> Result<Args, String> {
    let mut a = Args {
        scenes: vec!["worst".into()],
        blocks: vec![64],
        workers: [0, 3, 5, 7].map(|w| (Some(w), false)).to_vec(),
        hot: 5000,
        paced: 3000,
        profile: false,
        survey: false,
        write_scene: None,
        fx: None,
        multitrack: None,
        start: 600.0,
        stress: 0,
        stress_rt: vec![],
        workgroup: true,
        rt: true,
        burst: vec![0],
        deadline: vec![None],
    };
    let mut it = std::env::args().skip(1).peekable();
    while let Some(f) = it.next() {
        match f.as_str() {
            "--scene" => a.scenes = list(it.next(), "--scene")?,
            "--block" => a.blocks = list(it.next(), "--block")?,
            "--workers" => {
                a.workers = it
                    .next()
                    .ok_or("--workers needs a value")?
                    .split(',')
                    .map(|w| match w.trim() {
                        "default" => Ok((None, false)),
                        "auto" => Ok((None, true)),
                        n => match n.strip_prefix('a') {
                            Some(m) => m.parse().map(|m| (Some(m), true)),
                            None => n.parse().map(|n| (Some(n), false)),
                        }
                        .map_err(|_| format!("--workers: {n}")),
                    })
                    .collect::<Result<_, _>>()?
            }
            "--hot" => a.hot = list(it.next(), "--hot")?[0],
            "--paced" => a.paced = list(it.next(), "--paced")?[0],
            "--start" => a.start = list(it.next(), "--start")?[0],
            "--stress" => a.stress = list(it.next(), "--stress")?[0],
            "--stress-rt" => a.stress_rt = list(it.next(), "--stress-rt")?,
            "--burst" => a.burst = list(it.next(), "--burst")?,
            "--deadline" => {
                a.deadline = it
                    .next()
                    .ok_or("--deadline needs a value")?
                    .split(',')
                    .map(|d| match d.trim() {
                        "daemon" => Ok(None),
                        f => f.parse().map(Some).map_err(|_| format!("--deadline: {f}")),
                    })
                    .collect::<Result<_, _>>()?
            }
            "--profile" => a.profile = true,
            "--survey" => a.survey = true,
            "--write-scene" | "--write-scene-linked" => {
                let p = it.next().ok_or("--write-scene needs a path")?;
                a.write_scene = Some((p.into(), f.ends_with("linked")));
            }
            "--no-workgroup" => a.workgroup = false,
            "--no-rt" => a.rt = false,
            "--fx" => {
                let v: Vec<String> = list(it.next(), "--fx")?;
                a.fx = Some(v.try_into().map_err(|_| "--fx needs 8 types")?);
            }
            "--multitrack" => {
                let p = match it.peek() {
                    Some(n) if !n.starts_with("--") => Some(PathBuf::from(it.next().unwrap())),
                    _ => None,
                };
                a.multitrack = Some(p);
            }
            _ => return Err(USAGE.into()),
        }
    }
    Ok(a)
}

fn main() {
    let a = match parse() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    if let Err(e) = run(a) {
        eprintln!("x32-perf: {e}");
        std::process::exit(1);
    }
}

fn run(a: Args) -> Result<(), String> {
    let load = || perf::load_avg().map_or("?".into(), |l| format!("{l:.1}"));
    println!(
        "x32-perf {}: {} cores, load avg {}",
        env!("CARGO_PKG_VERSION"),
        std::thread::available_parallelism().map_or(0, |n| n.get()),
        load()
    );
    let survey = perf::fx_survey(if a.survey { 2000 } else { 400 });
    if a.survey {
        println!("\n| FX type | µs / stereo block of 64 | slots | topology |\n|---|---|---|---|");
        for c in &survey {
            println!(
                "| {} | {:.2} | {} | {} |",
                c.token,
                c.us,
                match c.slots {
                    (true, true) => "1-8",
                    (true, false) => "1-4",
                    (false, true) => "5-8",
                    _ => "-",
                },
                if c.dual { "dual" } else { "stereo" }
            );
        }
    }
    let fx: [&str; 8] = match &a.fx {
        Some(v) => std::array::from_fn(|k| &*v[k].clone().leak()),
        None => perf::heaviest_fx(&survey),
    };
    let cost = |t: &str| survey.iter().find(|c| c.token == t).map_or(0.0, |c| c.us);
    println!(
        "FX 1-8: {}",
        fx.iter()
            .map(|t| format!("{t} ({:.1} µs)", cost(t)))
            .collect::<Vec<_>>()
            .join(", ")
    );
    if let Some((path, linked)) = &a.write_scene {
        // the worst-case scene as a .scn for the daemon (`x32-sim --scene`)
        let mut text = String::from("#4.0# \"X060 worst case\" \"\" %000000000 1\n");
        for l in perf::worst_case_lines(&fx, *linked) {
            text.push_str(&l);
            text.push('\n');
        }
        std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        println!("wrote {}", path.display());
        return Ok(());
    }
    let root = perf::repo_root();
    let _stress = (a.stress > 0).then(|| perf::Stress::start(a.stress));
    if a.stress > 0 {
        println!("background: {} spinning threads", a.stress);
    }
    let _stress_rt = (a.stress_rt.len() == 2)
        .then(|| perf::Stress::start_rt(a.stress_rt[0] as usize, a.stress_rt[1]));
    if let [n, pct] = a.stress_rt[..] {
        println!("background: {n} RT threads busy {pct} % of 2.9 ms");
    }
    for block in &a.blocks {
        let rate = 48_000u32;
        let input = Arc::new(match &a.multitrack {
            None => Input::noise(rate),
            Some(p) => {
                let p = p
                    .clone()
                    .or_else(perf::multitrack_session)
                    .ok_or("multitrack session not found (set X32_MULTITRACK)")?;
                let plan = plan_from_rpp(&p, RppMapping::Auto)?;
                Input::audio(&plan, rate, a.start, 10.0)?
            }
        });
        for name in &a.scenes {
            let scene = match name.as_str() {
                "worst" | "worst-linked" => SceneSpec {
                    name: name.clone(),
                    scene: None,
                    lines: perf::worst_case_lines(&fx, name == "worst-linked"),
                },
                "rivers" => SceneSpec {
                    name: name.clone(),
                    scene: Some(root.join("fixtures/Rivers.scn")),
                    lines: vec![],
                },
                "rivers-reaper" => SceneSpec {
                    name: name.clone(),
                    scene: Some(root.join("fixtures/rivers-reaper.scn")),
                    lines: vec![],
                },
                "power-on" => SceneSpec {
                    name: name.clone(),
                    ..SceneSpec::default()
                },
                s => return Err(format!("unknown scene {s}")),
            };
            let base = RigConfig {
                rate,
                block: *block,
                workers: Some(0),
                rt_workers: false,
                adaptive: false,
            };
            let period = base.period_ns();
            println!(
                "\n## {} @ {} Hz / {} (period {:.0} µs), {}, load avg {}",
                scene.name,
                rate,
                block,
                period as f64 / 1e3,
                input.describe(),
                load()
            );
            if a.profile {
                let mut rig = perf::Rig::new(&scene, base, input.clone(), None)?;
                let p = rig.profile(2000);
                println!(
                    "serial work {:.1} µs ({:.1} %), {} nodes",
                    p.total_ns() / 1e3,
                    p.total_ns() / period as f64 * 100.0,
                    p.nodes.len()
                );
                println!("| level | nodes | sum µs | longest µs (node) |\n|---|---|---|---|");
                for (l, (n, sum, max, who)) in p.levels().iter().enumerate() {
                    println!(
                        "| {l} | {n} | {:.1} | {:.1} ({who}) |",
                        sum / 1e3,
                        max / 1e3
                    );
                }
                let bounds: Vec<String> = [1, 2, 3, 4, 5, 6, 8, 10, 12]
                    .iter()
                    .map(|&t| format!("{t}: {:.1}", p.bound_ns(t) / 1e3))
                    .collect();
                println!("level-schedule bound (threads: µs): {}", bounds.join(", "));
                println!(
                    "top nodes: {}",
                    p.top(10)
                        .iter()
                        .map(|n| format!("{} {:.1}", n.name, n.ns / 1e3))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            println!(
                "| regime | workers | mean / p50 / p99 / p99.9 / max µs | p50 / p99 / max % | over / late |\n|---|---|---|---|---|"
            );
            for &(w, adaptive) in &a.workers {
                let wname = match (w, adaptive) {
                    (None, false) => "default".to_string(),
                    (None, true) => "auto".to_string(),
                    (Some(w), true) => format!("auto {w}"),
                    (Some(w), false) => w.to_string(),
                };
                if a.hot > 0 {
                    let mut rig = perf::Rig::new(
                        &scene,
                        RigConfig {
                            workers: w,
                            adaptive,
                            ..base
                        },
                        input.clone(),
                        None,
                    )?;
                    let t = perf::hot(&mut rig, a.hot, period);
                    println!("| hot | {wname} | {} |", t.row());
                }
                if a.paced > 0 {
                    for &burst in &a.burst {
                        for &deadline in &a.deadline {
                            let r = perf::paced(
                                &scene,
                                RigConfig {
                                    workers: w,
                                    rt_workers: a.rt,
                                    adaptive,
                                    ..base
                                },
                                input.clone(),
                                Paced {
                                    cycles: a.paced,
                                    workgroup: a.workgroup,
                                    rt: a.rt,
                                    burst,
                                    deadline,
                                },
                            )?;
                            let dl = deadline.map_or("daemon".into(), |f| f.to_string());
                            let tag = if burst > *block {
                                format!("paced burst {burst} dl {dl}")
                            } else if deadline.is_some() {
                                format!("paced dl {dl}")
                            } else {
                                "paced".into()
                            };
                            let wname = if adaptive {
                                format!("{wname} -> {}", r.active_workers)
                            } else {
                                wname.clone()
                            };
                            println!("| {tag} | {wname} | {} | (load {})", r.cycles.row(), load());
                            if burst > *block {
                                println!("| burst total | {wname} | {} |", r.bursts.row());
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}
