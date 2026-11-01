//! `x32-diff a.scn b.scn [--json] [--only <sections>] [--ignore <pattern>]...`
//!
//! Exit code: 0 no differences (in the reported scope), 1 different, 2 error.

use std::io::Write;
use std::process::ExitCode;

use x32_diff::{diff_files, render_json, render_text, Options, Section};

const USAGE: &str = "\
usage: x32-diff <a.scn> <b.scn> [--json] [--only <section,...>] [--ignore <pattern>]...

  --json              machine-readable report
  --only <list>       report only these sections (repeatable, comma-separated):
                      scene config fx preamp gate dyn insert eq fader sends
                      routing groups automix console
  --ignore <pattern>  leave out parameters whose OSC path matches the glob (repeatable;
                      '*' any text, '?' one character; without a leading '/' it may match
                      anywhere), e.g. --ignore '*/config/color' --ignore /config/userctrl

Also accepts .snp snippets and .chn/.efx/.rou presets (loaded on the power-on state).
Exit code: 0 same, 1 different, 2 error.";

enum Outcome {
    Same,
    Different,
}

fn run() -> Result<Outcome, String> {
    let mut files = Vec::new();
    let mut json = false;
    let mut opts = Options::default();
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--json" => json = true,
            "--only" => {
                let v = it.next().ok_or("--only needs a section list")?;
                opts.only.extend(Section::parse_list(&v)?);
            }
            "--ignore" => opts
                .ignore
                .push(it.next().ok_or("--ignore needs a pattern")?),
            "--version" | "-V" => {
                println!("x32-diff {}", env!("CARGO_PKG_VERSION"));
                return Ok(Outcome::Same);
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(Outcome::Same);
            }
            s if s.starts_with("--") => return Err(format!("unknown option {s}\n{USAGE}")),
            _ => files.push(a),
        }
    }
    let [a, b] = files.as_slice() else {
        return Err(USAGE.into());
    };
    let report = diff_files(a, b, &opts)?;
    for f in [&report.a, &report.b] {
        if f.unknown_lines + f.rejected_lines > 0 {
            eprintln!(
                "x32-diff: warning: {}: {} unknown and {} rejected lines were skipped",
                f.file, f.unknown_lines, f.rejected_lines
            );
        }
    }
    let text = if json {
        render_json(&report)
    } else {
        render_text(&report)
    };
    // a closed pipe (`| head`) is not an error
    let _ = std::io::stdout().lock().write_all(text.as_bytes());
    Ok(if report.differs() {
        Outcome::Different
    } else {
        Outcome::Same
    })
}

fn main() -> ExitCode {
    match run() {
        Ok(Outcome::Same) => ExitCode::SUCCESS,
        Ok(Outcome::Different) => ExitCode::from(1),
        Err(e) => {
            eprintln!("x32-diff: {e}");
            ExitCode::from(2)
        }
    }
}
