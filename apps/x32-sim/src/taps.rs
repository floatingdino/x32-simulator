//! Output taps: which X32 signal a render writes to a file.
//!
//! | Tap | Lanes | Signal |
//! |---|---|---|
//! | `mainlr` (`main`, `lr`) | 2 | main LR post-fader (what the main outs carry) |
//! | `mc` (`mono`, `m/c`) | 1 | mono / centre post-fader |
//! | `bus/N`, `bus/N-M` | 1 per bus | mix bus 1-16 post-fader (`bus/01-02`: a stereo stem) |
//! | `mtx/N[-M]` | 1 per matrix | matrix 1-6 post-fader |
//! | `ch/N[-M]` | 1 per channel | input channel 1-32 post-fader (pre-pan) |
//! | `auxin/N[-M]`, `fxrtn/N[-M]` | 1 per strip | aux in 1-8, FX return 1-8 (1L, 1R, ...) |
//! | `cr`, `phones` | 2 | control-room / phones out (monitor section, solo) |
//! | `rec` (`usbrec`, `tape`) | 2 | USB recorder L/R after the `/outputs/rec` patch (what the X32 USB stick records) |
//! | `aes` (`aesebu`) | 2 | AES/EBU out L/R after the `/outputs/aes` patch |
//! | `card/1-32`, `local/1-16`, `aux/1-6`, `p16/1-16`, `aes50a/..`, `aes50b/..` | as listed | physical outputs after the output patch (x32-hostio tap syntax) |
//!
//! Strip taps take an optional tap point: `@in` (after the input stage), `@preeq`, `@posteq`,
//! `@pre` (pre-fader), `@post` (default): `bus/01@pre`, `mainlr@pre`.
//!
//! Shared by `x32-render` (X050) and the daemon's recorder ([`crate::record`], X051); moved here
//! from `apps/x32-render` by X051, which added `rec` and `aes`.
//!
//! A tap resolves to one engine [`Port`] per lane (`None`: silence, an output the engine does
//! not produce yet).

use x32_engine::strip::tap;
use x32_engine::topology::{
    StripRef, Topology, AUX_INS, BUSES, CHANNELS, FX_RETURNS, MATRICES, OUT_AES, OUT_REC,
};
use x32_engine::Port;

/// A parsed output tap.
#[derive(Debug, Clone, PartialEq)]
pub struct TapSpec {
    /// Canonical name (`mainlr`, `bus/01-02`, `card/1-32`), used for file names and reports.
    pub name: String,
    kind: Kind,
}

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Strips(Vec<StripRef>, u32),
    Main(u32),
    Physical(Vec<x32_hostio::TapChannel>),
    /// Output-patch ports of the output router node (`OUT_REC`, `OUT_AES`).
    Output(usize, usize),
}

fn tap_point(s: &str) -> Option<u32> {
    Some(match s {
        "in" | "inlc" | "in/lc" => tap::IN,
        "preeq" | "<-eq" => tap::PRE_EQ,
        "posteq" | "eq->" => tap::POST_EQ,
        "pre" => tap::PRE,
        "post" => tap::POST,
        _ => return None,
    })
}

fn tap_suffix(t: u32) -> &'static str {
    match t {
        tap::IN => "@in",
        tap::PRE_EQ => "@preeq",
        tap::POST_EQ => "@posteq",
        tap::PRE => "@pre",
        _ => "",
    }
}

fn range(s: &str, max: usize, what: &str) -> Result<(usize, usize), String> {
    let num = |x: &str| -> Result<usize, String> {
        x.trim()
            .parse::<usize>()
            .ok()
            .filter(|&n| (1..=max).contains(&n))
            .ok_or(format!("{what} '{x}' out of range 1..{max}"))
    };
    let (a, b) = match s.split_once('-') {
        Some((a, b)) => (num(a)?, num(b)?),
        None => (num(s)?, num(s)?),
    };
    if b < a {
        return Err(format!("{what} range '{s}' is reversed"));
    }
    Ok((a, b))
}

impl TapSpec {
    /// Parse a tap name (see the module docs).
    pub fn parse(s: &str) -> Result<Self, String> {
        let raw = s.trim().to_ascii_lowercase();
        let (base, point) = match raw.split_once('@') {
            Some((b, p)) => (
                b.to_string(),
                Some(tap_point(p).ok_or(format!("{s}: unknown tap point '@{p}'"))?),
            ),
            None => (raw.clone(), None),
        };
        let t = point.unwrap_or(tap::POST);
        let no_point = |spec: TapSpec| match point {
            Some(_) => Err(format!("{s}: a tap point applies to strip taps only")),
            None => Ok(spec),
        };
        let strips = |kind: &str, rest: &str, max: usize, mk: fn(u8) -> StripRef| {
            let (a, b) = range(rest, max, kind)?;
            let name = if a == b {
                format!("{kind}/{a:02}")
            } else {
                format!("{kind}/{a:02}-{b:02}")
            };
            Ok::<_, String>(TapSpec {
                name: name + tap_suffix(t),
                kind: Kind::Strips((a..=b).map(|i| mk((i - 1) as u8)).collect(), t),
            })
        };
        match base.as_str() {
            "mainlr" | "main" | "lr" | "main/lr" => {
                return Ok(TapSpec {
                    name: format!("mainlr{}", tap_suffix(t)),
                    kind: Kind::Main(t),
                })
            }
            "mc" | "mono" | "m/c" | "main/mc" => {
                return Ok(TapSpec {
                    name: format!("mc{}", tap_suffix(t)),
                    kind: Kind::Strips(vec![StripRef::Mc], t),
                })
            }
            "rec" | "usbrec" | "usb-rec" | "tape" => {
                return no_point(TapSpec {
                    name: "rec".into(),
                    kind: Kind::Output(OUT_REC, 2),
                })
            }
            "aes" | "aesebu" | "aes/ebu" => {
                return no_point(TapSpec {
                    name: "aes".into(),
                    kind: Kind::Output(OUT_AES, 2),
                })
            }
            _ => {}
        }
        if let Some((kind, rest)) = base.split_once('/') {
            match kind {
                "bus" => return strips("bus", rest, BUSES, StripRef::Bus),
                "mtx" | "matrix" => return strips("mtx", rest, MATRICES, StripRef::Mtx),
                "ch" => return strips("ch", rest, CHANNELS, StripRef::Ch),
                "auxin" => return strips("auxin", rest, AUX_INS, StripRef::AuxIn),
                "fxrtn" => return strips("fxrtn", rest, FX_RETURNS, StripRef::FxRtn),
                _ => {}
            }
        }
        if point.is_some() {
            return Err(format!("{s}: a tap point applies to strip taps only"));
        }
        let lanes = x32_hostio::config::parse_tap(&base).map_err(|e| format!("{s}: {e}"))?;
        Ok(TapSpec {
            name: base.clone(),
            kind: Kind::Physical(lanes),
        })
    }

    /// Lanes (file channels).
    pub fn width(&self) -> usize {
        match &self.kind {
            Kind::Strips(v, _) => v.len(),
            Kind::Main(_) => 2,
            Kind::Physical(v) => v.len(),
            Kind::Output(_, n) => *n,
        }
    }

    /// The engine port of every lane.
    pub fn ports(&self, topo: &Topology) -> Vec<Option<Port>> {
        match &self.kind {
            Kind::Strips(v, t) => v
                .iter()
                .map(|&s| Some(Port::node(topo.strip(s), *t)))
                .collect(),
            Kind::Main(t) => (0..2)
                .map(|ch| Some(Port::node(topo.main, tap::stereo(*t, ch))))
                .collect(),
            Kind::Physical(v) => v
                .iter()
                .map(|&l| x32_hostio::router::resolve(topo, l))
                .collect(),
            Kind::Output(base, n) => (0..*n)
                .map(|k| Some(Port::node(topo.output, (base + k) as u32)))
                .collect(),
        }
    }

    /// Default file name: the name with `/` and `@` replaced (`bus-01-02.wav`).
    pub fn file_name(&self) -> String {
        format!("{}.wav", self.name.replace(['/', '@'], "-"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use x32_engine::{Console, ConsoleConfig};

    #[test]
    fn parses_and_resolves() {
        let c = Console::placeholder(ConsoleConfig::default()).unwrap();
        let topo = c.topology();
        let t = TapSpec::parse("mainlr").unwrap();
        assert_eq!((t.name.as_str(), t.width()), ("mainlr", 2));
        assert_eq!(
            t.ports(topo),
            [
                Some(Port::node(topo.main, tap::stereo(tap::POST, 0))),
                Some(Port::node(topo.main, tap::stereo(tap::POST, 1)))
            ]
        );
        let b = TapSpec::parse("bus/01-02").unwrap();
        assert_eq!((b.name.as_str(), b.width()), ("bus/01-02", 2));
        assert_eq!(b.ports(topo)[1], Some(Port::node(topo.buses[1], tap::POST)));
        assert_eq!(b.file_name(), "bus-01-02.wav");
        let p = TapSpec::parse("BUS/3@pre").unwrap();
        assert_eq!(p.name, "bus/03@pre");
        assert_eq!(p.ports(topo), [Some(Port::node(topo.buses[2], tap::PRE))]);
        assert_eq!(TapSpec::parse("mtx/6").unwrap().width(), 1);
        assert_eq!(TapSpec::parse("ch/1-32").unwrap().width(), 32);
        assert_eq!(TapSpec::parse("mono").unwrap().name, "mc");
        let cr = TapSpec::parse("cr").unwrap();
        assert_eq!(cr.ports(topo)[1], Some(Port::node(topo.monitor, 1)));
        let card = TapSpec::parse("card/31-32").unwrap();
        assert_eq!(card.width(), 2);
        assert!(card.ports(topo).iter().all(Option::is_some));
        assert_eq!(TapSpec::parse("local/1-16").unwrap().width(), 16);
        let rec = TapSpec::parse("tape").unwrap();
        assert_eq!((rec.name.as_str(), rec.width()), ("rec", 2));
        assert_eq!(
            rec.ports(topo)[1],
            Some(Port::node(topo.output, (OUT_REC + 1) as u32))
        );
        assert_eq!(
            TapSpec::parse("aes").unwrap().ports(topo)[0],
            Some(Port::node(topo.output, OUT_AES as u32))
        );
        for bad in [
            "bus/17",
            "bus/3-1",
            "mtx/0",
            "nope",
            "card/1@pre",
            "bus/1@bogus",
            "rec@pre",
        ] {
            assert!(TapSpec::parse(bad).is_err(), "{bad}");
        }
    }
}
