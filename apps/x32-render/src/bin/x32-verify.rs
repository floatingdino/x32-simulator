//! `x32-verify`: the hardware verification kit (X062). See `tools/verify-hardware/README.md`.
//!
//! ```text
//! x32-verify gen      --out KIT [--tier quick|all]
//! x32-verify analyse  --kit KIT (--recordings DIR | --session TAKE.wav) [--out DIR] [--only a,b]
//!                     [--no-fit] [--fit-evals N] [--update-doc docs/VERIFY-ON-HARDWARE.md]
//! x32-verify simulate --kit KIT --out DIR [--only a,b] [--set "scene:/path value"]...
//!                     [--delay SAMPLES] [--noise DBFS] [--session]
//! x32-verify scenes   [--update-doc docs/VERIFY-ON-HARDWARE.md]
//! ```
//! `simulate` stands in for a console: it renders kit scenes with perturbed parameters into
//! recordings (`--session`: one REAPER-style take), so `analyse` can be tried offline.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use x32_render::verify::{self, reaper, scenes::catalog, suite, AnalyseOptions, Recordings};
use x32_render::wav::write_pcm;

const USAGE: &str = "usage: x32-verify gen --out KIT [--tier quick|all]
       x32-verify analyse --kit KIT (--recordings DIR | --session TAKE.wav) [--out DIR] [--only a,b] [--no-fit] [--fit-evals N] [--update-doc FILE]
       x32-verify simulate --kit KIT --out DIR [--only a,b] [--set \"scene:/path value\"]... [--delay N] [--noise DBFS] [--session]
       x32-verify scenes [--update-doc FILE]";

struct Args {
    cmd: String,
    out: Option<PathBuf>,
    kit: Option<PathBuf>,
    recordings: Option<PathBuf>,
    session_take: Option<PathBuf>,
    tier: String,
    only: Vec<String>,
    fit: bool,
    fit_evals: usize,
    update_doc: Option<PathBuf>,
    sets: Vec<String>,
    delay: usize,
    noise: Option<f64>,
    session: bool,
}

fn parse(mut it: impl Iterator<Item = String>) -> Result<Args, String> {
    let cmd = it.next().ok_or(USAGE)?;
    let mut a = Args {
        cmd,
        out: None,
        kit: None,
        recordings: None,
        session_take: None,
        tier: "quick".into(),
        only: Vec::new(),
        fit: true,
        fit_evals: AnalyseOptions::default().fit_evals,
        update_doc: None,
        sets: Vec::new(),
        delay: 517,
        noise: Some(-90.0),
        session: false,
    };
    while let Some(f) = it.next() {
        let mut val = || it.next().ok_or(format!("{f} needs a value"));
        match f.as_str() {
            "--out" => a.out = Some(val()?.into()),
            "--kit" => a.kit = Some(val()?.into()),
            "--recordings" => a.recordings = Some(val()?.into()),
            "--session" if a.cmd == "simulate" => a.session = true,
            "--session" => a.session_take = Some(val()?.into()),
            "--tier" => a.tier = val()?,
            "--only" => a
                .only
                .extend(val()?.split(',').map(|s| s.trim().to_string())),
            "--no-fit" => a.fit = false,
            "--fit-evals" => {
                a.fit_evals = val()?.parse().map_err(|e| format!("--fit-evals: {e}"))?
            }
            "--update-doc" => a.update_doc = Some(val()?.into()),
            "--set" => a.sets.push(val()?),
            "--delay" => a.delay = val()?.parse().map_err(|e| format!("--delay: {e}"))?,
            "--noise" => {
                let v = val()?;
                a.noise = if v == "off" {
                    None
                } else {
                    Some(v.parse().map_err(|e| format!("--noise: {e}"))?)
                }
            }
            "-h" | "--help" => return Err(USAGE.into()),
            x => return Err(format!("unknown argument '{x}'\n{USAGE}")),
        }
    }
    Ok(a)
}

fn update_doc(doc: &Path, tag: &str, body: &str) -> Result<(), String> {
    let text = std::fs::read_to_string(doc).map_err(|e| format!("{}: {e}", doc.display()))?;
    std::fs::write(doc, verify::replace_block(&text, tag, body)?).map_err(|e| e.to_string())?;
    eprintln!("updated {} ({tag})", doc.display());
    Ok(())
}

fn run(a: Args) -> Result<(), String> {
    match a.cmd.as_str() {
        "gen" => {
            let out = a.out.ok_or("gen needs --out")?;
            let defs = verify::gen(&out, a.tier != "all")?;
            println!(
                "kit written to {}: {} scenes, suite.wav, session.RPP, run-sheet.md",
                out.display(),
                defs.len()
            );
        }
        "analyse" | "compare" => {
            let kit = a.kit.ok_or("analyse needs --kit")?;
            let recs = match (&a.recordings, &a.session_take) {
                (Some(d), None) => Recordings::Dir(d),
                (None, Some(t)) => Recordings::Session(t),
                _ => {
                    return Err(
                        "analyse needs exactly one of --recordings DIR / --session TAKE.wav".into(),
                    )
                }
            };
            let opt = AnalyseOptions {
                fit: a.fit,
                fit_evals: a.fit_evals.max(5),
            };
            let rs = verify::analyse_all(&kit, recs, &a.only, opt)?;
            for r in &rs {
                let w = r
                    .worst()
                    .map(|m| format!("{:+.2} {} {}", m.value, m.unit, m.name))
                    .unwrap_or_default();
                println!(
                    "{:<26} {:<9} latency {:6.2} ms  worst {w}",
                    r.scene,
                    if r.ok() { "OK" } else { "DEVIATES" },
                    r.latency_ms
                );
                for f in &r.fits {
                    println!(
                        "    fit {}: scene {:.3} -> console {:.3} (RMS {:.2} -> {:.2} dB)",
                        f.label, f.nominal, f.fitted, f.rms_nominal, f.rms_fitted
                    );
                }
                for h in &r.hypos {
                    if let Some(b) = h.ranking.first() {
                        println!("    {}: {} ({:.2} dB RMS)", h.question, b.0, b.1);
                    }
                }
            }
            let out = a.out.unwrap_or_else(|| PathBuf::from("verify-report"));
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            std::fs::write(out.join("report.md"), verify::report_md(&rs))
                .map_err(|e| e.to_string())?;
            println!("report: {}", out.join("report.md").display());
            if let Some(doc) = a.update_doc {
                update_doc(&doc, "results", &verify::results_table(&rs))?;
            }
        }
        "simulate" => {
            let kit = a.kit.ok_or("simulate needs --kit")?;
            let out = a.out.ok_or("simulate needs --out")?;
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            let s = suite::build();
            let names: Vec<String> = std::fs::read_dir(kit.join("scenes"))
                .map_err(|e| format!("{}: {e}", kit.display()))?
                .filter_map(|e| e.ok())
                .filter_map(|e| {
                    e.path()
                        .file_stem()
                        .map(|x| x.to_string_lossy().to_string())
                })
                .collect();
            let defs: Vec<_> = catalog()
                .into_iter()
                .filter(|d| {
                    names.contains(&d.name) && (a.only.is_empty() || a.only.contains(&d.name))
                })
                .collect();
            let perturb = |name: &str| -> Vec<String> {
                a.sets
                    .iter()
                    .filter_map(|x| x.split_once(':'))
                    .filter(|(n, _)| *n == name || *n == "*")
                    .map(|(_, l)| l.to_string())
                    .collect()
            };
            if a.session {
                let mut take = verify::Take::default();
                let all: Vec<String> = catalog()
                    .into_iter()
                    .filter(|d| names.contains(&d.name))
                    .map(|d| d.name)
                    .collect();
                for (i, name) in all.iter().enumerate() {
                    let start =
                        (reaper::slot_start(i, s.seconds()) * suite::FS as f64) as usize + a.delay;
                    let Some(d) = defs.iter().find(|d| &d.name == name) else {
                        continue;
                    };
                    let y = verify::simulate_recording(d, &perturb(name), &s, 0, None)?;
                    if take.len() < start + y.len() {
                        take.main.resize(start + y.len(), 0.0);
                        take.dry.resize(start + y.len(), 0.0);
                    }
                    take.main[start..start + y.len()].copy_from_slice(&y.main);
                    take.dry[start..start + y.len()].copy_from_slice(&y.dry);
                    eprintln!("simulated {name}");
                }
                let p = out.join("session-take.wav");
                write_pcm(&p, 2, suite::FS, 24, &take.interleaved()).map_err(|e| e.to_string())?;
                println!("simulated session take: {}", p.display());
            } else {
                for d in &defs {
                    let y = verify::simulate_recording(d, &perturb(&d.name), &s, a.delay, a.noise)?;
                    let p = out.join(format!("{}.wav", d.name));
                    write_pcm(&p, 2, suite::FS, 24, &y.interleaved()).map_err(|e| e.to_string())?;
                    println!("simulated {}", p.display());
                }
            }
        }
        "scenes" => {
            let t = verify::scenes_table();
            match a.update_doc {
                Some(doc) => update_doc(&doc, "scenes", &t)?,
                None => print!("{t}"),
            }
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

fn main() -> ExitCode {
    match parse(std::env::args().skip(1)).and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("x32-verify: {e}");
            ExitCode::FAILURE
        }
    }
}
