//! Route mapping config: which X32 outputs go to which host device channels.
//!
//! The source side of a route is an **X32 output tap**, like patching a physical output of the
//! console (signal-flow.md section 1, "OUTPUTS"):
//!
//! | Tap | Lanes | X32 output | Engine (X021) |
//! |---|---|---|---|
//! | `local/1-16`  | 16 | local XLR outs (`/outputs/main/01..16`) | output patch |
//! | `aux/1-6`     | 6  | aux outs (`/outputs/aux/01..06`) | output patch |
//! | `card/1-32`   | 32 | card (X-USB) outs = the virtual device's inputs | output patch |
//! | `aes50a/1-48` | 48 | AES50 A outs | silence (X023) |
//! | `aes50b/1-48` | 48 | AES50 B outs | silence (X023) |
//! | `p16/1-16`    | 16 | P16 (Ultranet) outs (`/outputs/p16/01..16`) | silence (X023) |
//! | `cr` (`.L`/`.R`) | 2 | control-room (monitor) out L/R | monitor node (X038) |
//! | `phones` (`.L`/`.R`) | 2 | phones out L/R | monitor node (same signal, X038) |
//!
//! Taps the engine does not produce yet read silence (see [`crate::router::resolve`]), so a
//! config written today keeps working once they exist.
//!
//! ```text
//! card/31-32   -> "default" 1/2               card outs 31/32 on the system default output
//! local/1-2    -> "Scarlett 2i4 USB" 1/2       local XLR outs 1/2
//! cr           -> "MacBook Pro Speakers" 1/2   control room L/R
//! phones.L     -> "My Interface" 3             one side of a stereo tap
//! aes50a/1,3,5 -> AppleUSBAudioEngine:x:1 1-3  lists and ranges; unquoted device = UID/name
//! card 31/32   -> "My Interface" 1/2           legacy "kind list" form
//! aux          -> "My Interface" 1-6           bare flat kind = all its lanes
//! ```
//!
//! Aliases: `local_out`/`out`/`xlr`, `aux_out`, `card_out`/`usb`/`usb_out`, `aes50-a`/`aes50_a`,
//! `ultranet`, `mon`/`monitor`/`control_room`, `ph`/`headphones`. Device channels are 1-based,
//! `/`- or `,`-separated with `a-b` ranges, and must match the tap's lane count. A device
//! channel may be fed by only one tap lane; one tap lane may feed any number of device channels
//! (on one or several devices).
//!
//! The device name [`DEFAULT_OUTPUT`] (`"default"`) means the system's default output device
//! when the bridge starts (never the simulator's own device).
//!
//! TOML (a `[hostio]` table in the daemon config, or a standalone document); see
//! [`EXAMPLE_TOML`]:
//!
//! ```toml
//! [hostio]
//! latency_ms = 5.0                 # default extra latency for every device
//! buffer_frames = 128              # optional device IO buffer request
//!
//! [[hostio.route]]
//! map = 'card/31-32 -> "default" 1/2'
//!
//! [[hostio.route]]                 # structured form; per-route latency override
//! source = "local/1-2"
//! device = "Scarlett 2i4 USB"
//! channels = "1/2"
//! latency_ms = 8.0
//! ```
//!
//! [`HostIoConfig::devices`] groups routes per device; each device becomes one bridge.

use std::fmt;
use std::time::Duration;

use serde::Deserialize;

/// Example host-output config (`crates/x32-hostio/hostio.example.toml`): card outs 31/32 on
/// outputs 1/2 of the system default output device.
pub const EXAMPLE_TOML: &str = include_str!("../hostio.example.toml");

/// Route device name for "the system's default output device" (resolved when a bridge starts).
pub const DEFAULT_OUTPUT: &str = "default";

/// An X32 output tap (one physical/virtual output block of the console). Stable: the router
/// maps each lane to an engine port ([`crate::router::resolve`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Tap {
    /// Local XLR outputs 1-16.
    LocalOut,
    /// Aux outputs 1-6.
    AuxOut,
    /// Card (X-USB) outputs 1-32: what the DAW records from the "X32 Simulator" device.
    CardOut,
    /// AES50 port A outputs 1-48.
    Aes50A,
    /// AES50 port B outputs 1-48.
    Aes50B,
    /// P16 (Ultranet) outputs 1-16.
    P16,
    /// Control-room (monitor) output, stereo.
    ControlRoom,
    /// Phones output, stereo.
    Phones,
}

/// Every tap, in display order.
pub const ALL_TAPS: [Tap; 8] = [
    Tap::LocalOut,
    Tap::AuxOut,
    Tap::CardOut,
    Tap::Aes50A,
    Tap::Aes50B,
    Tap::P16,
    Tap::ControlRoom,
    Tap::Phones,
];

/// Left lane of a stereo tap.
pub const LEFT: u16 = 1;
/// Right lane of a stereo tap.
pub const RIGHT: u16 = 2;

impl Tap {
    /// Number of lanes (2 for stereo taps, channel count for flat taps).
    pub fn width(self) -> u16 {
        match self {
            Tap::LocalOut | Tap::P16 => 16,
            Tap::AuxOut => 6,
            Tap::CardOut => 32,
            Tap::Aes50A | Tap::Aes50B => 48,
            Tap::ControlRoom | Tap::Phones => 2,
        }
    }

    /// Whether lanes are L/R of a stereo signal (vs. numbered channels).
    pub fn is_stereo(self) -> bool {
        matches!(self, Tap::ControlRoom | Tap::Phones)
    }

    /// Canonical config name.
    pub fn name(self) -> &'static str {
        match self {
            Tap::LocalOut => "local",
            Tap::AuxOut => "aux",
            Tap::CardOut => "card",
            Tap::Aes50A => "aes50a",
            Tap::Aes50B => "aes50b",
            Tap::P16 => "p16",
            Tap::ControlRoom => "cr",
            Tap::Phones => "phones",
        }
    }

    /// Tap from a (case-insensitive) name or alias.
    pub fn from_name(kind: &str) -> Option<Self> {
        Some(match kind.trim().to_ascii_lowercase().as_str() {
            "local" | "local_out" | "out" | "xlr" => Tap::LocalOut,
            "aux" | "aux_out" => Tap::AuxOut,
            "card" | "card_out" | "usb" | "usb_out" => Tap::CardOut,
            "aes50a" | "aes50-a" | "aes50_a" => Tap::Aes50A,
            "aes50b" | "aes50-b" | "aes50_b" => Tap::Aes50B,
            "p16" | "ultranet" => Tap::P16,
            "cr" | "mon" | "monitor" | "control_room" => Tap::ControlRoom,
            "phones" | "ph" | "headphones" => Tap::Phones,
            _ => return None,
        })
    }

    /// All lanes of this tap.
    pub fn lanes(self) -> impl Iterator<Item = TapChannel> {
        (1..=self.width()).map(move |lane| TapChannel { tap: self, lane })
    }
}

impl fmt::Display for Tap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// One lane of a tap: what a single bridged channel carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TapChannel {
    /// The tap.
    pub tap: Tap,
    /// 1-based lane: [`LEFT`]/[`RIGHT`] for stereo taps, the channel number for flat taps.
    pub lane: u16,
}

impl fmt::Display for TapChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.tap.is_stereo() {
            let side = if self.lane == LEFT { "L" } else { "R" };
            write!(f, "{}.{side}", self.tap)
        } else {
            write!(f, "{}/{}", self.tap, self.lane)
        }
    }
}

/// A parsed route: `sources[i]` plays on device channel `device_channels[i]`.
#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    /// Tap lanes.
    pub sources: Vec<TapChannel>,
    /// Device name or UID ([`DEFAULT_OUTPUT`]: the system default output device).
    pub device: String,
    /// 1-based device output channels.
    pub device_channels: Vec<u16>,
    /// Per-route extra latency override.
    pub latency: Option<Duration>,
}

impl fmt::Display for Route {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let src: Vec<String> = self.sources.iter().map(|s| s.to_string()).collect();
        let ch: Vec<String> = self.device_channels.iter().map(|c| c.to_string()).collect();
        write!(f, "{} -> {:?} {}", src.join("+"), self.device, ch.join("/"))
    }
}

/// Config / parse error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(pub String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

fn err<T>(msg: impl Into<String>) -> Result<T, ConfigError> {
    Err(ConfigError(msg.into()))
}

/// Parse `1/2`, `31-32`, `1,3,5` (1-based).
pub fn parse_channel_list(s: &str) -> Result<Vec<u16>, ConfigError> {
    let mut out = Vec::new();
    for part in s.split(['/', ',']) {
        let part = part.trim();
        if part.is_empty() {
            return err(format!("empty channel in '{s}'"));
        }
        let num = |t: &str| -> Result<u16, ConfigError> {
            match t.trim().parse::<u16>() {
                Ok(0) | Err(_) => err(format!("bad channel '{t}' in '{s}' (1-based numbers)")),
                Ok(n) => Ok(n),
            }
        };
        if let Some((a, b)) = part.split_once('-') {
            let (a, b) = (num(a)?, num(b)?);
            if a > b {
                return err(format!("descending range '{part}'"));
            }
            out.extend(a..=b);
        } else {
            out.push(num(part)?);
        }
    }
    Ok(out)
}

/// Parse a tap reference: `card/31-32`, `local/1,3`, `aux` (all lanes), `cr`, `cr.L`,
/// `phones/R`, or the legacy `card 31/32` form. Several references may be joined with `+`
/// (`card/31+local/1`), lanes in order.
pub fn parse_tap(s: &str) -> Result<Vec<TapChannel>, ConfigError> {
    let s = s.trim();
    if s.contains('+') {
        let mut out = Vec::new();
        for part in s.split('+') {
            out.extend(parse_tap(part)?);
        }
        return Ok(out);
    }
    if s.is_empty() {
        return err("empty tap");
    }
    // `kind`, `kind/rest`, `kind.side` or legacy `kind list`.
    let split = s
        .find(|c: char| c == '/' || c == '.' || c.is_whitespace())
        .unwrap_or(s.len());
    let (kind, rest) = (
        &s[..split],
        s[split..].trim_start_matches(['/', '.']).trim(),
    );
    let tap = Tap::from_name(kind).ok_or_else(|| {
        ConfigError(format!(
            "unknown tap '{kind}' in '{s}' (local, aux, card, aes50a, aes50b, p16, cr, phones)"
        ))
    })?;
    if rest.is_empty() {
        return Ok(tap.lanes().collect());
    }
    if tap.is_stereo() {
        let lanes = match rest.to_ascii_uppercase().as_str() {
            "L" => vec![LEFT],
            "R" => vec![RIGHT],
            "LR" | "L/R" | "L,R" => vec![LEFT, RIGHT],
            _ => parse_channel_list(rest)
                .map_err(|_| ConfigError(format!("tap '{s}': side must be L or R")))?,
        };
        return lanes_of(tap, &lanes);
    }
    lanes_of(tap, &parse_channel_list(rest)?)
}

fn lanes_of(tap: Tap, lanes: &[u16]) -> Result<Vec<TapChannel>, ConfigError> {
    for &c in lanes {
        if c > tap.width() {
            return err(format!("{tap} has {} lanes, got {c}", tap.width()));
        }
    }
    Ok(lanes.iter().map(|&lane| TapChannel { tap, lane }).collect())
}

impl Route {
    /// Parse a route line `card/31-32 -> "My Interface" 1/2`.
    pub fn parse(line: &str) -> Result<Self, ConfigError> {
        let (src, dst) = line
            .split_once("->")
            .ok_or_else(|| ConfigError(format!("route '{line}': missing '->'")))?;
        let dst = dst.trim();
        let (device, chans) = if let Some(rest) = dst.strip_prefix('"') {
            let end = rest
                .find('"')
                .ok_or_else(|| ConfigError(format!("route '{line}': unterminated quote")))?;
            (rest[..end].to_string(), rest[end + 1..].trim())
        } else {
            match dst.rsplit_once(char::is_whitespace) {
                Some((d, c)) => (d.trim().to_string(), c.trim()),
                None => return err(format!("route '{line}': expected '<device> <channels>'")),
            }
        };
        Self::build(parse_tap(src)?, device, parse_channel_list(chans)?, None)
    }

    fn build(
        sources: Vec<TapChannel>,
        device: String,
        device_channels: Vec<u16>,
        latency: Option<Duration>,
    ) -> Result<Self, ConfigError> {
        if device.is_empty() {
            return err("empty device name");
        }
        if sources.len() != device_channels.len() {
            return err(format!(
                "route to '{device}': tap has {} lanes but {} device channels given",
                sources.len(),
                device_channels.len()
            ));
        }
        Ok(Self {
            sources,
            device,
            device_channels,
            latency,
        })
    }
}

/// Raw TOML shape of one route.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRoute {
    map: Option<String>,
    source: Option<String>,
    device: Option<String>,
    channels: Option<String>,
    latency_ms: Option<f64>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawHostIo {
    latency_ms: Option<f64>,
    buffer_frames: Option<u32>,
    #[serde(default)]
    route: Vec<RawRoute>,
}

#[derive(Debug, Deserialize)]
struct RawDoc {
    hostio: Option<RawHostIo>,
}

/// Host output configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct HostIoConfig {
    /// Default extra latency.
    pub latency: Duration,
    /// Optional device IO buffer size request (frames).
    pub buffer_frames: Option<u32>,
    /// Routes in file order.
    pub routes: Vec<Route>,
}

impl Default for HostIoConfig {
    fn default() -> Self {
        Self {
            latency: Duration::from_millis(5),
            buffer_frames: None,
            routes: Vec::new(),
        }
    }
}

/// All routes targeting one device, merged.
#[derive(Debug, Clone, PartialEq)]
pub struct DevicePlan {
    /// Device name or UID.
    pub device: String,
    /// Bridged channels: `(tap lane, 1-based device channel)`; bridge channel `i` is entry `i`.
    pub channels: Vec<(TapChannel, u16)>,
    /// Extra latency (max of the routes' values).
    pub latency: Duration,
}

fn ms(v: f64) -> Result<Duration, ConfigError> {
    if !(0.0..=1000.0).contains(&v) {
        return err(format!("latency_ms {v} out of range 0..1000"));
    }
    Ok(Duration::from_secs_f64(v / 1e3))
}

impl HostIoConfig {
    /// The example config ([`EXAMPLE_TOML`]: card out 31/32 -> default output 1/2).
    pub fn example() -> Self {
        Self::from_toml_str(EXAMPLE_TOML).expect("example config parses")
    }

    /// Parse a TOML document containing a `[hostio]` table, or the table's keys at top level.
    pub fn from_toml_str(s: &str) -> Result<Self, ConfigError> {
        let raw = match toml::from_str::<RawDoc>(s) {
            Ok(RawDoc { hostio: Some(h) }) => h,
            _ => toml::from_str::<RawHostIo>(s).map_err(|e| ConfigError(e.to_string()))?,
        };
        let mut cfg = HostIoConfig::default();
        if let Some(l) = raw.latency_ms {
            cfg.latency = ms(l)?;
        }
        cfg.buffer_frames = raw.buffer_frames;
        for r in raw.route {
            let latency = r.latency_ms.map(ms).transpose()?;
            let mut route = match (r.map, r.source, r.device, r.channels) {
                (Some(m), None, None, None) => Route::parse(&m)?,
                (None, Some(src), Some(dev), Some(ch)) => {
                    Route::build(parse_tap(&src)?, dev, parse_channel_list(&ch)?, None)?
                }
                _ => {
                    return err("route needs either 'map' or all of 'source', 'device', 'channels'")
                }
            };
            route.latency = latency;
            cfg.routes.push(route);
        }
        cfg.devices()?;
        Ok(cfg)
    }

    /// Group routes by device (first-seen order), rejecting a device channel used twice.
    pub fn devices(&self) -> Result<Vec<DevicePlan>, ConfigError> {
        let mut plans: Vec<DevicePlan> = Vec::new();
        for r in &self.routes {
            let lat = r.latency.unwrap_or(self.latency);
            let idx = match plans.iter().position(|p| p.device == r.device) {
                Some(i) => i,
                None => {
                    plans.push(DevicePlan {
                        device: r.device.clone(),
                        channels: Vec::new(),
                        latency: lat,
                    });
                    plans.len() - 1
                }
            };
            let plan = &mut plans[idx];
            plan.latency = plan.latency.max(lat);
            for (&s, &d) in r.sources.iter().zip(&r.device_channels) {
                if plan.channels.iter().any(|&(_, x)| x == d) {
                    return err(format!("device '{}' channel {d} is mapped twice", r.device));
                }
                plan.channels.push((s, d));
            }
        }
        Ok(plans)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tc(tap: Tap, lane: u16) -> TapChannel {
        TapChannel { tap, lane }
    }

    /// The TOML X32SimMenu writes (X054; the Swift test `writes the TOML x32-sim accepts`
    /// produces exactly this file).
    #[test]
    fn parses_x32simmenu_output() {
        let c =
            HostIoConfig::from_toml_str(include_str!("../../../fixtures/hostio/x32simmenu.toml"))
                .unwrap();
        assert_eq!(c.latency, Duration::from_millis(5));
        assert_eq!(c.buffer_frames, Some(256));
        assert_eq!(c.routes.len(), 4);
        assert_eq!(
            c.routes[0].sources,
            vec![tc(Tap::CardOut, 31), tc(Tap::CardOut, 32)]
        );
        assert_eq!(c.routes[1].sources, vec![tc(Tap::ControlRoom, LEFT)]);
        assert_eq!(c.routes[1].device_channels, vec![2]);
        assert_eq!(c.routes[1].latency, Some(Duration::from_micros(8500)));
        assert_eq!(
            c.routes[2].sources,
            vec![tc(Tap::Phones, LEFT), tc(Tap::Phones, RIGHT)]
        );
        let lanes: Vec<u16> = c.routes[3].sources.iter().map(|s| s.lane).collect();
        assert_eq!(lanes, vec![1, 2, 3, 5]);
        assert_eq!(c.routes[3].device_channels, vec![1, 2, 3, 4]);
        assert_eq!(c.devices().unwrap().len(), 3);
    }

    #[test]
    fn parses_every_x32_output_tap() {
        assert_eq!(
            parse_tap("card/31-32").unwrap(),
            vec![tc(Tap::CardOut, 31), tc(Tap::CardOut, 32)]
        );
        assert_eq!(
            parse_tap("local/1,16").unwrap(),
            vec![tc(Tap::LocalOut, 1), tc(Tap::LocalOut, 16)]
        );
        assert_eq!(parse_tap("aux/6").unwrap(), vec![tc(Tap::AuxOut, 6)]);
        assert_eq!(parse_tap("aux").unwrap().len(), 6);
        assert_eq!(parse_tap("aes50a/48").unwrap(), vec![tc(Tap::Aes50A, 48)]);
        assert_eq!(parse_tap("AES50-B/1").unwrap(), vec![tc(Tap::Aes50B, 1)]);
        assert_eq!(parse_tap("p16/1-16").unwrap().len(), 16);
        assert_eq!(
            parse_tap("cr").unwrap(),
            vec![tc(Tap::ControlRoom, LEFT), tc(Tap::ControlRoom, RIGHT)]
        );
        assert_eq!(parse_tap("phones.R").unwrap(), vec![tc(Tap::Phones, RIGHT)]);
        assert_eq!(
            parse_tap("mon/l").unwrap(),
            vec![tc(Tap::ControlRoom, LEFT)]
        );
        assert_eq!(parse_tap("ph/2").unwrap(), vec![tc(Tap::Phones, RIGHT)]);
        assert_eq!(
            parse_tap("usb_out 31/32").unwrap(),
            vec![tc(Tap::CardOut, 31), tc(Tap::CardOut, 32)]
        );
        assert_eq!(
            parse_tap("card/32+local/1").unwrap(),
            vec![tc(Tap::CardOut, 32), tc(Tap::LocalOut, 1)]
        );
        for t in ALL_TAPS {
            assert_eq!(Tap::from_name(t.name()), Some(t));
            assert_eq!(parse_tap(t.name()).unwrap().len(), t.width() as usize);
            // Display round-trips
            for l in t.lanes() {
                assert_eq!(parse_tap(&l.to_string()).unwrap(), vec![l], "{l}");
            }
        }
        assert_eq!(tc(Tap::Phones, RIGHT).to_string(), "phones.R");
        assert_eq!(tc(Tap::CardOut, 31).to_string(), "card/31");
    }

    #[test]
    fn parses_routes() {
        let r = Route::parse(r#"card/31-32 -> "Scarlett 2i4 USB" 1/2"#).unwrap();
        assert_eq!(r.device, "Scarlett 2i4 USB");
        assert_eq!(r.device_channels, vec![1, 2]);
        assert_eq!(r.sources[1], tc(Tap::CardOut, 32));
        assert_eq!(
            r.to_string(),
            r#"card/31+card/32 -> "Scarlett 2i4 USB" 1/2"#
        );
        assert_eq!(Route::parse(&r.to_string()).unwrap(), r);
        let r = Route::parse("cr -> SomeUID:1 3,4").unwrap();
        assert_eq!(r.device, "SomeUID:1");
        assert_eq!(r.device_channels, vec![3, 4]);
        let r = Route::parse(r#"card 31/32 -> "default" 1/2"#).unwrap();
        assert_eq!(r.device, DEFAULT_OUTPUT);
        // one lane to several device channels is two routes (fan-out allowed)
        let cfg = HostIoConfig::from_toml_str(
            "[[route]]\nmap = 'card/1 -> \"A\" 1'\n[[route]]\nmap = 'card/1 -> \"A\" 2'\n",
        )
        .unwrap();
        assert_eq!(cfg.devices().unwrap()[0].channels.len(), 2);
    }

    #[test]
    fn rejects_bad_routes() {
        for bad in [
            r#"card/33 -> "X" 1"#,
            r#"local/17 -> "X" 1"#,
            r#"aux/7 -> "X" 1"#,
            r#"aes50a/49 -> "X" 1"#,
            r#"p16/17 -> "X" 1"#,
            r#"cr -> "X" 1"#,
            r#"cr.C -> "X" 1"#,
            r#"phones/3 -> "X" 1"#,
            r#"main/1 -> "X" 1/2"#,
            r#"bus/1 -> "X" 1/2"#,
            r#"foo/1 -> "X" 1/2"#,
            r#"card/1 "X" 1"#,
            r#"card/0 -> "X" 1"#,
            r#"card/1 -> "X 1"#,
            r#"card/2-1 -> "X" 1/2"#,
            r#"card/1 -> "" 1"#,
            r#"card/1 -> "X" 0"#,
            r#" -> "X" 1"#,
        ] {
            assert!(Route::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn example_config_maps_card_31_32_to_default_output() {
        let cfg = HostIoConfig::example();
        let plans = cfg.devices().unwrap();
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].device, DEFAULT_OUTPUT);
        assert_eq!(
            plans[0].channels,
            vec![(tc(Tap::CardOut, 31), 1), (tc(Tap::CardOut, 32), 2)]
        );
        assert_eq!(plans[0].latency, Duration::from_millis(5));
    }

    #[test]
    fn toml_config_groups_devices() {
        let doc = r#"
            [hostio]
            latency_ms = 4.0
            buffer_frames = 128

            [[hostio.route]]
            map = 'card/31-32 -> "Scarlett 2i4 USB" 1/2'

            [[hostio.route]]
            source = "local/1-2"
            device = "Scarlett 2i4 USB"
            channels = "3/4"
            latency_ms = 8.0

            [[hostio.route]]
            map = 'cr -> "default" 1/2'

            [[hostio.route]]
            map = 'aes50a/1+p16/16 -> "default" 3/4'
        "#;
        let cfg = HostIoConfig::from_toml_str(doc).unwrap();
        assert_eq!(cfg.routes.len(), 4);
        assert_eq!(cfg.buffer_frames, Some(128));
        let plans = cfg.devices().unwrap();
        assert_eq!(plans.len(), 2);
        assert_eq!(plans[0].device, "Scarlett 2i4 USB");
        assert_eq!(plans[0].channels.len(), 4);
        assert_eq!(plans[0].latency, Duration::from_millis(8));
        assert_eq!(plans[1].latency, Duration::from_millis(4));
        assert_eq!(plans[0].channels[2], (tc(Tap::LocalOut, 1), 3));
        assert_eq!(plans[1].channels[0].0.tap, Tap::ControlRoom);
        assert_eq!(plans[1].channels[3], (tc(Tap::P16, 16), 4));
    }

    #[test]
    fn toml_rejects_double_mapping_and_bad_shape() {
        let doc = r#"
            [[route]]
            map = 'cr -> "A" 1/2'
            [[route]]
            map = 'card/2 -> "A" 2'
        "#;
        assert!(HostIoConfig::from_toml_str(doc)
            .unwrap_err()
            .0
            .contains("mapped twice"));
        assert!(HostIoConfig::from_toml_str("[[route]]\nsource = 'cr'\n").is_err());
        assert!(HostIoConfig::from_toml_str("latency_ms = -1\n").is_err());
        assert!(HostIoConfig::from_toml_str("bogus = 1\n").is_err());
        assert!(
            HostIoConfig::from_toml_str("[[route]]\nmap = 'card/1 -> \"A\" 1'\nx = 2\n").is_err()
        );
        let ok = HostIoConfig::from_toml_str("[[route]]\nmap = 'aux/1-2 -> \"A\" 1/2'\n").unwrap();
        assert_eq!(ok.latency, Duration::from_millis(5));
        // empty document: no routes
        assert!(HostIoConfig::from_toml_str("").unwrap().routes.is_empty());
    }
}
