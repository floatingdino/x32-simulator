//! Placing a parameter path on a strip and section, and formatting its value in mixing terms
//! (units, `L30`/`C`/`R30` pan, `4.0:1` ratio, source names, DCA lists, deltas).

use std::collections::HashMap;

use x32_model::{Kind, ParamId};

use crate::{Delta, Loaded, Section};

/// Where a parameter goes in the report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// Strip key (`ch/01`, `fx/2`, `outputs`).
    pub strip: String,
    pub section: Section,
    pub group: String,
    pub param: String,
}

/// One side's value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    /// `+1.4 dB`, `L30`, `In 05`, `"Kick"`.
    pub display: String,
    /// `.scn` token (`+1.4`, `-30`, `5`, `"Kick"`).
    pub token: String,
}

/// Name and routing context of both scenes.
pub struct Ctx<'a> {
    a: &'a Loaded,
    b: &'a Loaded,
    /// Headamp index -> first strip whose input it feeds under B's routing.
    headamps: HashMap<u16, String>,
}

/// `/headamp/NNN` index of routed input `k` (1..=32) under the store's input routing.
pub fn input_headamp(l: &Loaded, k: usize) -> Option<u16> {
    let st = &l.store;
    let s = st.schema();
    let raw = |path: &str| s.lookup_param(path).map(|p| st.get_raw(p));
    let block = ["1-8", "9-16", "17-24", "25-32"].get((k - 1) / 8)?;
    let set = if raw("/config/routing/routswitch")? == 1 {
        "PLAY"
    } else {
        "IN"
    };
    let p = s.lookup_param(&format!("/config/routing/{set}/{block}"))?;
    let token = st
        .def(p)
        .enum_values()
        .get(st.get_raw(p) as usize)?
        .to_string();
    let off = ((k - 1) % 8) as u16;
    let start = |rest: &str| -> Option<u16> { rest.split('-').next()?.parse::<u16>().ok() };
    if let Some(r) = token.strip_prefix("AN") {
        return Some(start(r)? - 1 + off);
    }
    if let Some(r) = token.strip_prefix("UIN") {
        let u = start(r)? + off;
        let v = raw(&format!("/config/userrout/in/{u:02}"))?;
        return match v {
            1..=32 => Some(v as u16 - 1),
            33..=80 => Some(32 + (v - 33) as u16),
            81..=128 => Some(80 + (v - 81) as u16),
            _ => None,
        };
    }
    if token.starts_with("CARD") {
        return None;
    }
    if let Some(r) = token.strip_prefix('A') {
        return Some(32 + start(r)? - 1 + off);
    }
    if let Some(r) = token.strip_prefix('B') {
        return Some(80 + start(r)? - 1 + off);
    }
    None
}

/// `Local 01`, `AES50-A 05`, `AES50-B 10` for a headamp index.
pub fn headamp_name(i: u16) -> String {
    match i {
        0..=31 => format!("Local {:02}", i + 1),
        32..=79 => format!("AES50-A {:02}", i - 31),
        _ => format!("AES50-B {:02}", i - 79),
    }
}

/// `/ch|auxin/NN/config/source` and gate/dyn `keysrc` values.
pub fn strip_source_name(v: i32) -> String {
    match v {
        1..=32 => format!("In {v:02}"),
        33..=38 => format!("Aux {}", v - 32),
        39 => "USB L".into(),
        40 => "USB R".into(),
        41..=48 => format!(
            "FX {}{}",
            (v - 41) / 2 + 1,
            if v % 2 == 1 { "L" } else { "R" }
        ),
        49..=64 => format!("Bus {:02}", v - 48),
        _ => "OFF".into(),
    }
}

/// `/outputs/*/src` values.
pub fn output_source_name(v: i32) -> String {
    match v {
        1 => "Main L".into(),
        2 => "Main R".into(),
        3 => "M/C".into(),
        4..=19 => format!("Bus {:02}", v - 3),
        20..=25 => format!("Matrix {}", v - 19),
        26..=57 => format!("Ch {:02} direct", v - 25),
        58..=65 => format!("Aux {} direct", v - 57),
        66..=73 => format!(
            "FX {}{} direct",
            (v - 66) / 2 + 1,
            if v % 2 == 0 { "L" } else { "R" }
        ),
        74 => "Monitor L".into(),
        75 => "Monitor R".into(),
        76 => "Talkback".into(),
        _ => "OFF".into(),
    }
}

/// `/config/userrout/in` values (and the input half of `userrout/out`).
pub fn user_in_name(v: i32) -> String {
    match v {
        1..=32 => format!("Local {v}"),
        33..=80 => format!("AES50-A {}", v - 32),
        81..=128 => format!("AES50-B {}", v - 80),
        129..=160 => format!("Card {}", v - 128),
        161..=166 => format!("Aux In {}", v - 160),
        167 => "TB int".into(),
        168 => "TB ext".into(),
        _ => "OFF".into(),
    }
}

/// `/config/userrout/out` values.
pub fn user_out_name(v: i32) -> String {
    match v {
        169..=184 => format!("Out {}", v - 168),
        185..=200 => format!("P16 {}", v - 184),
        201..=206 => format!("Aux Out {}", v - 200),
        207 => "Monitor L".into(),
        208 => "Monitor R".into(),
        _ => user_in_name(v),
    }
}

/// `L30`, `C`, `R100`.
pub fn pan_text(v: f32) -> String {
    let r = v.round() as i32;
    match r {
        0 => "C".into(),
        r if r < 0 => format!("L{}", -r),
        r => format!("R{r}"),
    }
}

fn field_label(f: &str) -> String {
    match f {
        "thr" => "threshold",
        "f" => "freq",
        "g" => "gain",
        "q" => "Q",
        "mgain" => "makeup gain",
        "keysrc" => "key source",
        "det" => "detector",
        "env" => "envelope",
        "pos" => "position",
        "sel" => "FX slot",
        "hpon" => "low cut",
        "hpslope" => "low cut slope",
        "hpf" => "low cut freq",
        "invert" => "polarity invert",
        "mlevel" => "mono level",
        "st" => "LR assign",
        "mono" => "mono assign",
        "panFollow" => "pan follow",
        "auto" => "auto time",
        "phantom" => "+48V",
        "src" => "source",
        "time" => "time",
        o => o,
    }
    .to_string()
}

fn send_field_label(f: &str) -> String {
    match f {
        "type" => "tap".into(),
        o => field_label(o),
    }
}

fn place(strip: String, section: Section, group: &str, param: impl Into<String>) -> Place {
    Place {
        strip,
        section,
        group: group.to_string(),
        param: param.into(),
    }
}

/// Category of a strip key (`ch`, `bus`, ...) and its number.
fn split_key(key: &str) -> (&str, &str) {
    key.split_once('/').unwrap_or((key, ""))
}

/// Report order of strips.
pub fn strip_rank(key: &str) -> (u32, u32) {
    let (cat, num) = split_key(key);
    let n = num.parse().unwrap_or(0);
    let r = match cat {
        "scene" => 0,
        "ch" => 1,
        "auxin" => 2,
        "fxrtn" => 3,
        "bus" => 4,
        "mtx" => 5,
        "main" => return (6, u32::from(num != "st")),
        "dca" => 7,
        "fx" => 8,
        "outputs" => 9,
        "headamps" => 10,
        "console" => 11,
        _ => 12,
    };
    (r, n)
}

impl<'a> Ctx<'a> {
    pub fn new(a: &'a Loaded, b: &'a Loaded) -> Self {
        let mut headamps = HashMap::new();
        {
            let l = b;
            for (cat, count) in [("ch", 32), ("auxin", 8)] {
                for i in 1..=count {
                    let src = l
                        .store
                        .schema()
                        .lookup_param(&format!("/{cat}/{i:02}/config/source"))
                        .map(|p| l.store.get_raw(p));
                    if let Some(k @ 1..=32) = src {
                        if let Some(h) = input_headamp(l, k as usize) {
                            headamps.entry(h).or_insert(format!("{cat}/{i:02}"));
                        }
                    }
                }
            }
        }
        Ctx { a, b, headamps }
    }

    fn name_in(l: &Loaded, path: &str) -> Option<String> {
        let p = l.store.schema().lookup_param(path)?;
        l.store
            .with_str(p, |s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    /// Strip name from B, else A.
    fn name(&self, path: &str) -> Option<String> {
        Self::name_in(self.b, path).or_else(|| Self::name_in(self.a, path))
    }

    fn named(&self, base: String, name_path: &str) -> String {
        match self.name(name_path) {
            Some(n) => format!("{base} ({n})"),
            None => base,
        }
    }

    /// `Ch 01 Kick In (was Kick)`, `FX 1 Hall Reverb (was Room)`, `Outputs`.
    pub fn strip_label(&self, key: &str) -> String {
        let (cat, num) = split_key(key);
        let kind = match cat {
            "ch" => "Ch",
            "auxin" => "Aux",
            "fxrtn" => "FX Rtn",
            "bus" => "Bus",
            "mtx" => "Matrix",
            "dca" => "DCA",
            "main" => {
                if num == "st" {
                    "Main LR"
                } else {
                    "Main M/C"
                }
            }
            "fx" => {
                let slot: usize = num.parse().unwrap_or(1);
                let (ta, tb) = (self.a.store.fx_type(slot), self.b.store.fx_type(slot));
                let nm = |t: Option<&x32_model::FxType>| t.map_or("?", |t| t.name);
                return match (ta, tb) {
                    (Some(x), Some(y)) if x.token != y.token => {
                        format!("FX {slot} {} (was {})", y.name, x.name)
                    }
                    _ => format!("FX {slot} {}", nm(tb)),
                };
            }
            "outputs" => return "Outputs".into(),
            "headamps" => return "Headamps".into(),
            "console" => return "Console".into(),
            "scene" => return "Scene".into(),
            o => return o.to_string(),
        };
        let base = if cat == "main" {
            kind.to_string()
        } else {
            format!("{kind} {num}")
        };
        let np = format!("/{key}/config/name");
        let (na, nb) = (Self::name_in(self.a, &np), Self::name_in(self.b, &np));
        match (na, nb) {
            (Some(x), Some(y)) if x != y => format!("{base} {y} (was {x})"),
            (Some(x), None) => format!("{base} (was {x})"),
            (_, Some(y)) => format!("{base} {y}"),
            _ => base,
        }
    }

    fn send_group(&self, cat: &str, nn: &str) -> String {
        match cat {
            "ch" | "auxin" | "fxrtn" => {
                self.named(format!("Send Bus {nn}"), &format!("/bus/{nn}/config/name"))
            }
            _ => {
                let m: u32 = nn.parse().unwrap_or(0);
                self.named(
                    format!("Send Matrix {m}"),
                    &format!("/mtx/{m:02}/config/name"),
                )
            }
        }
    }

    fn strip_place(&self, key: String, cat: &str, rest: &[&str]) -> Place {
        use Section as S;
        match rest {
            ["config", "source"] => place(key, S::Routing, "", "input source"),
            ["config", f] => place(key, S::Config, "", *f),
            ["delay", f] => place(key, S::Preamp, "Delay", *f),
            ["preamp", f] => place(key, S::Preamp, "Preamp", field_label(f)),
            ["gate", f] => place(key, S::Gate, "Gate", field_label(f)),
            ["gate", "filter", f] => place(key, S::Gate, "Gate key filter", field_label(f)),
            ["dyn", f] => place(key, S::Dyn, "Dyn", field_label(f)),
            ["dyn", "filter", f] => place(key, S::Dyn, "Dyn key filter", field_label(f)),
            ["insert", f] => place(key, S::Insert, "Insert", field_label(f)),
            ["eq", f] => place(key, S::Eq, "EQ", *f),
            ["eq", n, f] => place(key, S::Eq, &format!("EQ band {n}"), field_label(f)),
            ["mix", "on"] | ["on"] => place(key, S::Fader, "", "mute"),
            ["mix", f @ ("st" | "mono")] => place(key, S::Routing, "", field_label(f)),
            ["mix", f] | [f] => place(key, S::Fader, "", field_label(f)),
            ["mix", nn, f] => place(
                key,
                S::Sends,
                &self.send_group(cat, nn),
                send_field_label(f),
            ),
            ["grp", "dca"] => place(key, S::Groups, "", "DCA groups"),
            ["grp", "mute"] => place(key, S::Groups, "", "mute groups"),
            ["grp", f] => place(key, S::Groups, "", *f),
            ["automix", f] => place(key, S::Automix, "Automix", *f),
            r => place(key, S::Config, &r[..r.len() - 1].join(" "), r[r.len() - 1]),
        }
    }

    /// Strip, section and labels of a parameter path (`/ch/01/eq/2/g`).
    pub fn place(&self, path: &str, p: ParamId) -> Place {
        use Section as S;
        let c: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        let field = c[c.len() - 1];
        match c.as_slice() {
            [cat @ ("ch" | "auxin" | "fxrtn" | "bus" | "mtx" | "main" | "dca"), n, rest @ ..]
                if !rest.is_empty() =>
            {
                self.strip_place(format!("{cat}/{n}"), cat, rest)
            }
            ["fx", n, rest @ ..] => {
                let key = format!("fx/{n}");
                match rest {
                    ["type"] => place(key, S::Fx, "", "type"),
                    ["source", lr] => {
                        place(key, S::Routing, "", format!("source {}", lr.to_uppercase()))
                    }
                    ["par", nn] => {
                        let name = self.b.store.display_name(p);
                        let name = if name == *nn {
                            format!("par {nn}")
                        } else {
                            name.to_string()
                        };
                        place(key, S::Fx, "", name)
                    }
                    _ => place(key, S::Fx, "", field),
                }
            }
            ["outputs", kind, nn, rest @ ..] => {
                let k = match *kind {
                    "main" => "Main",
                    "aux" => "Aux",
                    "p16" => "P16",
                    "aes" => "AES",
                    "rec" => "Rec",
                    o => o,
                };
                let param = match rest {
                    ["delay", f] => format!("delay {}", field_label(f)),
                    ["pos"] => "tap".into(),
                    ["iQ", f] => format!("iQ {f}"),
                    [f] => field_label(f),
                    r => r.join(" "),
                };
                place(
                    "outputs".into(),
                    S::Routing,
                    &format!("Out {k} {nn}"),
                    param,
                )
            }
            ["headamp", nnn, f] => {
                let i: u16 = nnn.parse().unwrap_or(0);
                let what = if *f == "gain" { "headamp gain" } else { "+48V" };
                match self.headamps.get(&i) {
                    Some(key) => place(
                        key.clone(),
                        S::Preamp,
                        "Preamp",
                        format!("{what} ({})", headamp_name(i)),
                    ),
                    None => place("headamps".into(), S::Preamp, &headamp_name(i), what),
                }
            }
            ["config", rest @ ..] => {
                let sec = match rest.first() {
                    Some(&"routing") | Some(&"userrout") => S::Routing,
                    _ => S::Console,
                };
                let group = rest[..rest.len() - 1].join(" ");
                place("console".into(), sec, &group, field)
            }
            _ => place(
                "console".into(),
                S::Console,
                &c[..c.len() - 1].join(" "),
                field,
            ),
        }
    }

    fn bus_token_name(&self, tok: &str) -> String {
        match tok.strip_prefix("MIX").and_then(|n| n.parse::<u32>().ok()) {
            Some(n) => self.named(format!("Bus {n:02}"), &format!("/bus/{n:02}/config/name")),
            None if tok == "INS" => "insert".into(),
            None => tok.to_string(),
        }
    }

    /// One side's value of a parameter.
    pub fn value(&self, l: &Loaded, p: ParamId, path: &str) -> Shown {
        let st = &l.store;
        let mut token = String::new();
        let _ = st.format_value(p, &mut token);
        let token = token.trim().to_string();
        let raw = st.get_raw(p);
        let def = st.def(p);
        let field = path.rsplit('/').next().unwrap_or("");
        let display = match def.kind {
            Kind::Str { .. } => token.clone(),
            Kind::Enum(v) if v == ["OFF", "ON"] => {
                let on = raw == 1;
                let is_mute = path.ends_with("/mix/on")
                    || (path.starts_with("/dca/") && path.matches('/').count() == 3);
                let on = if is_mute { !on } else { on };
                (if on { "on" } else { "off" }).to_string()
            }
            Kind::Enum(_) if field == "ratio" => format!("{token}:1"),
            Kind::Enum(_) if path.starts_with("/fx/") && field == "type" => {
                let slot = path[4..5].parse().unwrap_or(1);
                match st.fx_type(slot) {
                    Some(t) => format!("{} ({})", t.name, t.token),
                    None => token.clone(),
                }
            }
            Kind::Enum(_) if path.starts_with("/fx/") && path.contains("/source/") => {
                self.bus_token_name(&token)
            }
            Kind::Int { .. } if field == "source" || field == "keysrc" => strip_source_name(raw),
            Kind::Int { .. } if path.starts_with("/outputs/") && field == "src" => {
                output_source_name(raw)
            }
            Kind::Int { .. } if path.starts_with("/config/userrout/in/") => user_in_name(raw),
            Kind::Int { .. } if path.starts_with("/config/userrout/out/") => user_out_name(raw),
            Kind::Bitset { bits, .. } if path.contains("/grp/") => {
                let set: Vec<String> = (0..bits)
                    .filter(|b| (raw as u32 >> b) & 1 == 1)
                    .map(|b| (b + 1).to_string())
                    .collect();
                if set.is_empty() {
                    "none".into()
                } else if field == "dca" {
                    format!("DCA {}", set.join(", "))
                } else {
                    set.join(", ")
                }
            }
            Kind::Float(f) if field == "pan" && def.unit.is_empty() => pan_text(f.value(raw)),
            Kind::Float(_) if !def.unit.is_empty() => format!("{token} {}", def.unit),
            _ => token.clone(),
        };
        Shown { display, token }
    }
}

/// `+3.0`, `+0.25`, `+12.5`, `+452` (two decimals below 10, one below 100, else none;
/// a trailing zero of two decimals is trimmed).
fn signed(v: f64) -> String {
    let a = v.abs();
    let mut s = if a >= 100.0 {
        format!("{v:+.0}")
    } else if a >= 10.0 {
        format!("{v:+.1}")
    } else {
        format!("{v:+.2}")
    };
    if a < 10.0 && s.ends_with('0') {
        s.pop();
    }
    if s == "+0.0" || s == "-0.0" {
        return "0.0".into();
    }
    s
}

/// Numeric delta of a float parameter (same definition on both sides, both finite).
pub fn delta(a: &Loaded, b: &Loaded, p: ParamId, path: &str) -> Option<Delta> {
    let (da, db) = (a.store.def(p), b.store.def(p));
    if da != db {
        return None;
    }
    let Kind::Float(f) = da.kind else {
        return None;
    };
    let (va, vb) = (
        f.value(a.store.get_raw(p)) as f64,
        f.value(b.store.get_raw(p)) as f64,
    );
    if va <= x32_model::FADER_MIN_DB as f64 + 1.0 || vb <= x32_model::FADER_MIN_DB as f64 + 1.0 {
        return None; // -oo
    }
    if path.ends_with("/pan") && da.unit.is_empty() {
        return None; // shown as L/C/R
    }
    let (value, unit) = match da.unit {
        "Hz" if va > 0.0 && vb > 0.0 => ((vb / va).log2(), "oct"),
        u => (vb - va, u),
    };
    // the parameter's own display precision (fader 0.1 dB, EQ gain 0.01 dB, attack 1 ms)
    let num = if unit == "oct" {
        format!("{value:+.2}")
    } else if f.fmt.point {
        let a = value.abs();
        let p = match f.fmt.prec.min(2) as usize {
            _ if a >= 100.0 => 0,
            p if a >= 10.0 => p.min(1),
            p => p,
        };
        let p = if unit == "dB" && a < 100.0 {
            p.max(1)
        } else {
            p
        };
        format!("{value:+.p$}")
    } else {
        signed(value)
    };
    let text = if unit.is_empty() {
        num
    } else {
        format!("{num} {unit}")
    };
    Some(Delta { value, unit, text })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(strip_source_name(5), "In 05");
        assert_eq!(strip_source_name(41), "FX 1L");
        assert_eq!(strip_source_name(48), "FX 4R");
        assert_eq!(strip_source_name(64), "Bus 16");
        assert_eq!(output_source_name(4), "Bus 01");
        assert_eq!(output_source_name(26), "Ch 01 direct");
        assert_eq!(output_source_name(66), "FX 1L direct");
        assert_eq!(output_source_name(73), "FX 4R direct");
        assert_eq!(user_out_name(170), "Out 2");
        assert_eq!(user_in_name(81), "AES50-B 1");
        assert_eq!(headamp_name(80), "AES50-B 01");
        assert_eq!(headamp_name(0), "Local 01");
        assert_eq!(pan_text(-30.0), "L30");
        assert_eq!(pan_text(0.0), "C");
        assert_eq!(signed(3.0), "+3.0");
        assert_eq!(signed(-0.25), "-0.25");
        assert_eq!(signed(0.0), "0.0");
        assert_eq!(signed(452.14), "+452");
        assert_eq!(signed(-16.75), "-16.8");
    }

    #[test]
    fn ranks() {
        assert!(strip_rank("ch/02") < strip_rank("ch/10"));
        assert!(strip_rank("main/st") < strip_rank("main/m"));
        assert!(strip_rank("scene") < strip_rank("ch/01"));
        assert!(strip_rank("fx/1") < strip_rank("console"));
    }
}
