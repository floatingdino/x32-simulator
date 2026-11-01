//! `x32-sim`: the X32 Simulator daemon: RT engine and the OSC control server X32-Edit connects
//! to (X012; the host output bridge arrives with X022).
//!
//! ```text
//! x32-sim [--dummy-clock] [--seconds S] [--shm NAME] [--block N] [--workers N] [--rate HZ]
//!         [--no-rt] [--status-every S] [--osc-port P] [--osc-bind IP] [--name NAME] [--ip IP]
//!         [--no-osc] [--scene FILE.scn] [--version]
//! ```
//!
//! * OSC: UDP `--osc-port` (default 10023; 0 = ephemeral, the port is printed) on `--osc-bind`
//!   (default 0.0.0.0, needed for X32-Edit's broadcast discovery); `--name`/`--ip` are what
//!   `/xinfo` reports. `--scene` applies a `.scn` to the parameter store at start.
//!
//! * default: driver mode. Attach to the HAL driver's ring (`/x32sim.audio.v1`, retrying while
//!   the driver is absent) and process card in 1-32 -> X32 graph -> card out 1-32, clocked by
//!   the driver ([`audio::run_driver`]).
//! * `--dummy-clock`: no driver; an internal timer clocks the engine at `block / rate`
//!   ([`audio::run_dummy`]) and a report is printed at the end.

mod audio;
mod control;
mod workgroup;

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;

use audio::AudioOptions;
use control::ControlOptions;

fn version_line() -> String {
    format!("x32-sim {}", env!("CARGO_PKG_VERSION"))
}

const USAGE: &str = "usage: x32-sim [--dummy-clock] [--seconds S] [--shm NAME] [--block N] \
[--workers N] [--rate HZ] [--no-rt] [--status-every S] [--osc-port P] [--osc-bind IP] [--name NAME] \
[--ip IP] [--no-osc] [--scene FILE.scn] [--version]";

#[derive(Debug, Clone, PartialEq)]
struct Args {
    audio: AudioOptions,
    control: ControlOptions,
    dummy: bool,
    seconds: Option<f64>,
    version: bool,
}

fn parse(args: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut a = Args {
        audio: AudioOptions::default(),
        control: ControlOptions::default(),
        dummy: false,
        seconds: None,
        version: false,
    };
    let mut it = args.into_iter();
    fn num<T: std::str::FromStr>(flag: &str, v: Option<String>) -> Result<T, String> {
        v.as_deref()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("{flag} needs a number"))
    }
    while let Some(f) = it.next() {
        match f.as_str() {
            "--version" | "-V" => a.version = true,
            "--dummy-clock" => a.dummy = true,
            "--no-rt" => a.audio.rt = false,
            "--seconds" => a.seconds = Some(num(&f, it.next())?),
            "--shm" => a.audio.shm_name = it.next().ok_or("--shm needs a name")?,
            "--block" => a.audio.block = num(&f, it.next())?,
            "--workers" => a.audio.workers = Some(num(&f, it.next())?),
            "--rate" => a.audio.dummy_rate = num(&f, it.next())?,
            "--status-every" => a.audio.status_every = Duration::from_secs_f64(num(&f, it.next())?),
            "--osc-port" => a.control.port = num(&f, it.next())?,
            "--osc-bind" => a.control.bind = num(&f, it.next())?,
            "--ip" => a.control.ip = Some(num(&f, it.next())?),
            "--name" => a.control.name = it.next().ok_or("--name needs a name")?,
            "--no-osc" => a.control.enabled = false,
            "--scene" => a.control.scene = Some(it.next().ok_or("--scene needs a path")?.into()),
            "--help" | "-h" => return Err(USAGE.into()),
            x => return Err(format!("unknown argument {x}\n{USAGE}")),
        }
    }
    if !(16..=1024).contains(&a.audio.block) {
        return Err("--block must be 16..=1024".into());
    }
    Ok(a)
}

fn main() {
    let args = match parse(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    if args.version {
        println!("{}", version_line());
        return;
    }
    let stop = Arc::new(AtomicBool::new(false));
    if let Some(s) = args.seconds {
        let st = stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs_f64(s));
            st.store(true, Relaxed);
        });
    }
    println!("{}", version_line());
    // keep the store and server alive for the daemon's lifetime
    let _control = match control::start(&args.control, &mut |m| println!("{m}")) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("x32-sim: {e}");
            std::process::exit(1);
        }
    };
    if args.dummy {
        let cycles = args
            .seconds
            .map(|s| (s * args.audio.dummy_rate as f64 / args.audio.block as f64) as u64);
        let r = audio::run_dummy(&args.audio, cycles, stop);
        println!(
            "dummy clock: {} cycles of {} us, avg {:.1} us ({:.1}%), max {:.1} us ({:.1}%), \
             {} over period, {} late starts",
            r.cycles,
            r.period_ns / 1000,
            r.avg_cycle_ns as f64 / 1e3,
            r.avg_cycle_ns as f64 / r.period_ns as f64 * 100.0,
            r.max_cycle_ns as f64 / 1e3,
            r.max_cycle_ns as f64 / r.period_ns as f64 * 100.0,
            r.over_period,
            r.late_starts
        );
    } else {
        audio::run_driver(&args.audio, &stop, &mut |m| eprintln!("{m}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_line_names_binary_and_version() {
        let v = version_line();
        assert!(v.starts_with("x32-sim "));
        assert!(v.ends_with(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn parses_flags() {
        let p = |s: &str| parse(s.split_whitespace().map(String::from));
        let a = p("--dummy-clock --seconds 2.5 --block 32 --workers 3 --no-rt --shm /x").unwrap();
        assert!(a.dummy && !a.audio.rt);
        assert_eq!(a.seconds, Some(2.5));
        assert_eq!((a.audio.block, a.audio.workers), (32, Some(3)));
        assert_eq!(a.audio.shm_name, "/x");
        assert_eq!(p("").unwrap().audio, AudioOptions::default());
        assert!(p("--block 8").is_err());
        assert!(p("--bogus").is_err());
        assert!(p("--workers").is_err());
        assert_eq!(p("").unwrap().control, ControlOptions::default());
        let a =
            p("--osc-port 0 --osc-bind 127.0.0.1 --ip 10.0.0.2 --name FOH --scene x.scn").unwrap();
        assert_eq!(a.control.port, 0);
        assert_eq!(a.control.bind, std::net::Ipv4Addr::LOCALHOST);
        assert_eq!(a.control.ip, Some(std::net::Ipv4Addr::new(10, 0, 0, 2)));
        assert_eq!(a.control.name, "FOH");
        assert_eq!(
            a.control.scene.as_deref(),
            Some(std::path::Path::new("x.scn"))
        );
        assert!(!p("--no-osc").unwrap().control.enabled);
        assert!(p("--osc-port 70000").is_err());
        assert!(p("--ip nope").is_err());
    }
}
