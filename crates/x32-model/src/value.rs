//! Field definitions, X32 tapers and the X32-Edit text formatter/parser.
//!
//! Every X32 parameter is stored as an integer *step* (`raw`, `i32`): the enum index, the int
//! value, the bitset bits, or the step `0..steps-1` of a float parameter. This mirrors
//! X32-Edit's `Cparam` (`+0x5c` current value is always an int step).
//!
//! - Engineering values ([`FloatDef::value`]) reproduce `Cparam::getFloat()` in float32
//!   arithmetic: lin `min + (max-min)*i/n`, log `min*exp(k*i)`, and the 4-segment fader law
//!   (fader: n=1023, level: n=160).
//! - OSC floats are `f32(i)/f32(n)`; incoming floats are rounded to the nearest step.
//! - Text ([`FieldDef::format`]) reproduces `Cparam::getString()` and the app's private printf
//!   `myspf()` ([`myspf`]): rounding by addition then truncation, width beats precision, `k`
//!   kilo notation (`4k52`), and the fader/level `  0.0` / `  -oo` special cases.
//!
//! The Python model `tools/schema-extract/x32fmt.py` is the oracle (it matches X32-Edit on every
//! step); `tests/vectors.rs` checks this module against vectors generated from it.

use std::fmt::{self, Write};

/// Engineering value of fader/level step 0 (`Cparam::getFloat`); printed as `-oo`.
pub const FADER_MIN_DB: f32 = -144.0;

/// Float taper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taper {
    /// `v = f0 + (f1-f0)*i/n` (`f0` = min, `f1` = max).
    Lin,
    /// `v = f0*exp(f1*i)` (`f0` = min, `f1` = log_k, may be negative).
    Log,
    /// 4-segment fader law, 1024 steps (`/mix/fader`, `/dca/N/fader`).
    Fader,
    /// The fader law with 161 steps (send levels, `mlevel`, solo/talk levels).
    Level,
}

/// A parsed `myspf` float conversion `%[+][0][width][.|k][prec]f` (see [`myspf`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NumFmt {
    pub plus: bool,
    pub zero: bool,
    pub width: u32,
    pub point: bool,
    pub kilo: bool,
    pub prec: u32,
}

impl NumFmt {
    /// Parse a myspf float conversion (`%+5.2f`, `%.1kf`, `%k1f`, `%3f`); mirrors
    /// `x32fmt.parse_ffmt` (and `build.rs`).
    pub fn parse(fmt: &str) -> Option<NumFmt> {
        let b = fmt.strip_prefix('%')?.strip_suffix('f')?.as_bytes();
        let mut f = NumFmt {
            plus: false,
            zero: false,
            width: 0,
            point: false,
            kilo: false,
            prec: 0,
        };
        let mut i = 0;
        while i < b.len() && (b[i] == b'+' || b[i] == b'0') {
            if b[i] == b'+' {
                f.plus = true;
            } else {
                f.zero = true;
            }
            i += 1;
        }
        while i < b.len() && b[i].is_ascii_digit() {
            f.width = f.width * 10 + (b[i] - b'0') as u32;
            i += 1;
        }
        while i < b.len() && (b[i] == b'.' || b[i] == b'k') {
            f.point = true;
            f.kilo |= b[i] == b'k';
            i += 1;
        }
        while i < b.len() && b[i].is_ascii_digit() {
            f.prec = f.prec * 10 + (b[i] - b'0') as u32;
            i += 1;
        }
        if i < b.len() && b[i] == b'k' {
            f.kilo = true;
            i += 1;
        }
        (i == b.len()).then_some(f)
    }
}

/// Definition of a float parameter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FloatDef {
    pub taper: Taper,
    pub steps: u32,
    pub f0: f32,
    pub f1: f32,
    pub fmt: NumFmt,
}

/// Kind of a field.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// Enum: raw = index into the tokens (exact `.scn`/OSC spelling). OSC `,i`.
    Enum(&'static [&'static str]),
    /// Integer `%d`. OSC `,i`.
    Int { min: i32, max: i32 },
    /// Bitset printed `%` + `bits` binary digits, MSB first (item 1 = rightmost). OSC `,i`.
    Bitset { bits: u8, min: i32, max: i32 },
    /// String (raw = change generation; the text lives in the store). OSC `,s`.
    Str { maxlen: u16 },
    /// Float (raw = step). OSC `,f` normalised `step/(steps-1)`.
    Float(FloatDef),
    /// `/fx/N/par/NN` placeholder in the static tree: the definition depends on `/fx/N/type`
    /// (resolve with `Schema::fx_param_def` / `ParamStore::def`).
    FxPar,
    /// FX parameter slot beyond the active type's `npar`: always `0` (`.scn` writes `0`).
    Unused,
}

/// A field definition (shared by every node of a pattern and deduplicated across the schema).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FieldDef {
    pub kind: Kind,
    /// Display unit (`dB`, `Hz`, `ms`, `s`, `%`, ...; empty when none).
    pub unit: &'static str,
}

/// OSC argument type of a parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OscType {
    Int,
    Float,
    Str,
}

/// A decoded parameter value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value {
    /// Enum index.
    Enum(u32),
    /// Integer.
    Int(i32),
    /// Bitset bits (bit 0 = item 1).
    Bitset(u32),
    /// Engineering value of a float parameter (dB, Hz, ms, ...).
    Float(f32),
    /// String parameter (read the text with `ParamStore::with_str`).
    Str,
}

/// Why a set or parse was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetError {
    /// The address is a node, not a parameter (or unknown).
    NotParam,
    /// FX parameter slot not used by the slot's active FX type.
    Inactive,
    /// The value kind does not fit the parameter (e.g. text for a number, number for a string).
    TypeMismatch,
    /// Unknown enum token or unparsable text.
    BadValue,
}

impl fmt::Display for SetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SetError::NotParam => "not a parameter",
            SetError::Inactive => "FX parameter not used by the active FX type",
            SetError::TypeMismatch => "value type does not match the parameter",
            SetError::BadValue => "invalid value",
        })
    }
}

impl std::error::Error for SetError {}

// ------------------------------------------------------------------------------- tapers

/// The X32 fader law on a continuous position `0..=1` (dB). Same 4-segment law as the WING
/// (forked from wing-model `value.rs`); position 0 is `-oo` ([`FADER_MIN_DB`]). Use this for
/// RT gain from an OSC float; parameter values are stepped ([`FloatDef::value`]).
pub fn fader_pos_to_db(p: f32) -> f32 {
    let p = if p.is_nan() { 0.0 } else { p.clamp(0.0, 1.0) };
    if p <= 0.0 {
        FADER_MIN_DB
    } else if p < 0.0625 {
        480.0 * p - 90.0
    } else if p < 0.25 {
        160.0 * p - 70.0
    } else if p < 0.5 {
        80.0 * p - 50.0
    } else {
        40.0 * p - 30.0
    }
}

/// Inverse fader law: dB -> position `0..=1` (0 for `-oo` and anything at or below -90 dB).
pub fn fader_db_to_pos(db: f32) -> f32 {
    if db.is_nan() || db <= -90.0 {
        return 0.0;
    }
    let p = if db >= -10.0 {
        (db + 30.0) / 40.0
    } else if db >= -30.0 {
        (db + 50.0) / 80.0
    } else if db >= -60.0 {
        (db + 70.0) / 160.0
    } else {
        (db + 90.0) / 480.0
    };
    p.clamp(0.0, 1.0)
}

impl FloatDef {
    /// Highest step (`steps - 1`).
    #[inline]
    pub fn n(&self) -> i32 {
        self.steps as i32 - 1
    }

    /// Engineering value of step `i` (`Cparam::getFloat`, float32 arithmetic). `i` is clamped.
    pub fn value(&self, i: i32) -> f32 {
        let n = self.n();
        let i = i.clamp(0, n);
        match self.taper {
            Taper::Lin => self.f0 + (self.f1 - self.f0) * i as f32 / n as f32,
            Taper::Log => self.f0 * (((self.f1 * i as f32) as f64).exp() as f32),
            Taper::Fader | Taper::Level => {
                let (fi, fnn) = (i as f64, n as f64);
                let v = if i >= (n + 1) / 2 {
                    fi * 40.0 / fnn - 30.0
                } else if i >= (n + 1) / 4 {
                    fi * 80.0 / fnn - 50.0
                } else if i >= (n + 1) / 16 {
                    fi * 160.0 / fnn - 70.0
                } else if i == 0 {
                    return FADER_MIN_DB;
                } else {
                    fi * 480.0 / fnn - 90.0
                };
                v as f32
            }
        }
    }

    /// OSC float of step `i`: `f32(i)/f32(n)` (`Cparam::getOscMessage`).
    #[inline]
    pub fn osc_float(&self, i: i32) -> f32 {
        i.clamp(0, self.n()) as f32 / self.n() as f32
    }

    /// Step of an OSC float (rounded to the nearest step, clamped; NaN -> 0).
    #[inline]
    pub fn step_from_osc(&self, f: f32) -> i32 {
        if f.is_nan() {
            return 0;
        }
        ((f.clamp(0.0, 1.0) as f64) * self.n() as f64).round() as i32
    }

    /// Fractional step of an engineering value under the inverse taper (not clamped).
    fn step_estimate(&self, v: f64) -> f64 {
        let n = self.n() as f64;
        let e = match self.taper {
            Taper::Lin => (v - self.f0 as f64) / (self.f1 as f64 - self.f0 as f64) * n,
            Taper::Log => (v / self.f0 as f64).ln() / self.f1 as f64,
            Taper::Fader | Taper::Level => fader_db_to_pos(v as f32) as f64 * n,
        };
        if e.is_nan() {
            if v > 0.0 {
                n
            } else {
                0.0
            }
        } else {
            e
        }
    }

    /// Nearest step to an engineering value (clamped).
    pub fn quantize(&self, v: f64) -> i32 {
        if v.is_nan() {
            return 0;
        }
        let n = self.n();
        let e = self.step_estimate(v).clamp(0.0, n as f64);
        let c = e.round() as i32;
        let mut best = c;
        let mut bd = f64::INFINITY;
        for i in (c - 2).max(0)..=(c + 2).min(n) {
            let d = (self.value(i) as f64 - v).abs();
            if d < bd {
                bd = d;
                best = i;
            }
        }
        best
    }

    /// `.scn` text of step `i` (`Cparam::getString`).
    pub fn format<W: Write>(&self, i: i32, w: &mut W) -> fmt::Result {
        let v = self.value(i);
        match self.taper {
            Taper::Fader | Taper::Level => {
                let dv = v as f64;
                if -0.1 < dv && dv < 0.1 {
                    w.write_str("  0.0")
                } else if v <= -90.0 {
                    w.write_str("  -oo")
                } else {
                    myspf(w, &self.fmt, dv)
                }
            }
            _ => myspf(w, &self.fmt, v as f64),
        }
    }

    /// Step for a `.scn` token: a step whose text equals the token (ignoring padding) nearest
    /// the token's numeric value; otherwise the nearest step by value. `None` if the token is
    /// not a number. Allocation-free.
    pub fn parse(&self, token: &str) -> Option<i32> {
        let tok = token.trim();
        let v = parse_number(tok)?;
        let n = self.n();
        let e = self.step_estimate(v).clamp(0.0, n as f64);
        let c = e.round() as i32;
        let matches = |i: i32| -> bool {
            let mut s = StackStr::<32>::new();
            self.format(i, &mut s).is_ok() && s.as_str().trim() == tok
        };
        let mut best: Option<(f64, i32)> = None;
        for i in (c - 4).max(0)..=(c + 4).min(n) {
            if matches(i) {
                let d = (self.value(i) as f64 - v).abs();
                if best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, i));
                }
            }
        }
        if let Some((_, i)) = best {
            return Some(i);
        }
        // texts that are coarser than the grid: exact match anywhere, nearest the estimate
        let mut best: Option<i32> = None;
        for i in 0..=n {
            if matches(i) && best.is_none_or(|b| (i - c).abs() < (b - c).abs()) {
                best = Some(i);
            }
        }
        Some(best.unwrap_or_else(|| self.quantize(v)))
    }
}

const RND: [f32; 4] = [0.5, 0.05, 0.005, 0.0005];

/// X32-Edit's private printf for one float conversion (`myspf` at 0x10030bdb0, modelled in
/// `x32fmt.fmt_float`):
/// 1. `v = |v|`; if prec <= 3: `v += 0.5*10^-prec` (rounding by addition, then truncation).
/// 2. kilo and `v >= 1000`: `v /= 1000`, prec + 1, the decimal point prints as `k`.
/// 3. `room = width - point - sign - intdigits`; width 0 prints `prec` decimals; room 0 with a
///    point writes one pad char instead of the point; room > prec left-pads by `room - prec`;
///    otherwise `min(room, prec)` decimals (the width beats the precision).
/// 4. Digits by repeated division/truncation with float32 place values.
pub fn myspf<W: Write>(w: &mut W, f: &NumFmt, v: f64) -> fmt::Result {
    let neg = v < 0.0;
    let signc = if neg { '-' } else { '+' };
    let mut v = if neg { -v } else { v };
    let mut prec = f.prec as i32;
    if prec <= 3 {
        v += RND[prec as usize] as f64;
    }
    let klarge = f.kilo && v >= 1000.0;
    if klarge {
        prec += 1;
        v /= 1000.0;
    }
    let mut n = 1i32;
    let mut s11: f32 = 1.0;
    if v >= 10.0 {
        let mut d0 = 10.0f64;
        loop {
            n += 1;
            s11 = d0 as f32;
            d0 = s11 as f64 * 10.0;
            if d0 > v || d0.is_nan() || n > 40 {
                break;
            }
        }
    }
    let sign_shown = neg || f.plus;
    let padc = if f.zero { '0' } else { ' ' };
    let mut pending_sign = sign_shown;
    if f.zero && sign_shown {
        w.write_char(signc)?;
        pending_sign = false;
    }
    let width = f.width as i32;
    let mut room = width - f.point as i32 - sign_shown as i32 - n;
    if width == 0 {
        room = prec;
    } else if room == 0 && f.point && !klarge {
        w.write_char(padc)?;
    } else if room > prec {
        for _ in 0..room - prec {
            w.write_char(padc)?;
        }
        room = prec;
    }
    if pending_sign {
        w.write_char(signc)?;
    }
    for _ in 0..n {
        let d = (v / s11 as f64) as i64;
        w.write_char(if (0..10).contains(&d) {
            (b'0' + d as u8) as char
        } else {
            '#'
        })?;
        v -= (s11 * d as f32) as f64;
        s11 /= 10.0;
    }
    if room >= 1 {
        w.write_char(if klarge { 'k' } else { '.' })?;
        for _ in 0..room {
            v *= 10.0;
            let d = v as i64;
            v -= d as f64;
            w.write_char(if (0..10).contains(&d) {
                (b'0' + d as u8) as char
            } else {
                '9'
            })?;
        }
    }
    Ok(())
}

/// Numeric value of a `.scn` float token: `4k52` -> 4520, `-oo` -> -inf, `+1.4` -> 1.4.
pub fn parse_number(tok: &str) -> Option<f64> {
    let t = tok.trim();
    if t == "-oo" || t == "-inf" {
        return Some(f64::NEG_INFINITY);
    }
    if let Some((a, b)) = t.split_once('k') {
        let mut s = StackStr::<48>::new();
        s.write_str(a).ok()?;
        if !b.is_empty() {
            s.write_char('.').ok()?;
            s.write_str(b).ok()?;
        }
        return s.as_str().parse::<f64>().ok().map(|v| v * 1000.0);
    }
    t.parse::<f64>().ok()
}

// ----------------------------------------------------------------------- field defs

impl FieldDef {
    /// OSC argument type (`Unused` FX slots report `Float`, value 0).
    pub fn osc_type(&self) -> OscType {
        match self.kind {
            Kind::Enum(_) | Kind::Int { .. } | Kind::Bitset { .. } => OscType::Int,
            Kind::Str { .. } => OscType::Str,
            Kind::Float(_) | Kind::FxPar | Kind::Unused => OscType::Float,
        }
    }

    /// Raw range `(min, max)` (strings and placeholders: `(0, 0)`).
    pub fn range(&self) -> (i32, i32) {
        match self.kind {
            Kind::Enum(v) => (0, v.len() as i32 - 1),
            Kind::Int { min, max } | Kind::Bitset { min, max, .. } => (min, max),
            Kind::Float(f) => (0, f.n()),
            Kind::Str { .. } | Kind::FxPar | Kind::Unused => (0, 0),
        }
    }

    /// Clamp a raw value into the range.
    #[inline]
    pub fn clamp(&self, raw: i32) -> i32 {
        let (a, b) = self.range();
        raw.clamp(a, b)
    }

    /// Default raw value until real power-on defaults exist (X016): step 0 clamped into range.
    pub fn initial_raw(&self) -> i32 {
        self.clamp(0)
    }

    /// Enum tokens (empty for other kinds).
    pub fn enum_values(&self) -> &'static [&'static str] {
        match self.kind {
            Kind::Enum(v) => v,
            _ => &[],
        }
    }

    /// The float definition, if any.
    pub fn float(&self) -> Option<&FloatDef> {
        match &self.kind {
            Kind::Float(f) => Some(f),
            _ => None,
        }
    }

    /// Typed value of a raw step (`None` for strings and placeholders).
    pub fn decode(&self, raw: i32) -> Option<Value> {
        Some(match self.kind {
            Kind::Enum(_) => Value::Enum(raw as u32),
            Kind::Int { .. } => Value::Int(raw),
            Kind::Bitset { .. } => Value::Bitset(raw as u32),
            Kind::Float(f) => Value::Float(f.value(raw)),
            Kind::Str { .. } => Value::Str,
            Kind::FxPar => return None,
            Kind::Unused => Value::Float(0.0),
        })
    }

    /// Raw step for a typed value (clamped; floats quantised to the nearest step).
    pub fn encode(&self, v: Value) -> Result<i32, SetError> {
        Ok(match (self.kind, v) {
            (Kind::Enum(_), Value::Enum(i)) => self.clamp(i.min(i32::MAX as u32) as i32),
            (Kind::Enum(_) | Kind::Int { .. }, Value::Int(i)) => self.clamp(i),
            (Kind::Bitset { .. }, Value::Bitset(b)) => self.clamp(b as i32),
            (Kind::Bitset { .. }, Value::Int(i)) => self.clamp(i),
            (Kind::Float(f), Value::Float(x)) => f.quantize(x as f64),
            (Kind::Unused, _) => return Err(SetError::Inactive),
            (Kind::FxPar, _) => return Err(SetError::NotParam),
            _ => return Err(SetError::TypeMismatch),
        })
    }

    /// OSC float for a raw value (`Cparam::getOscMessage`; ints/enums as their value).
    pub fn osc_float(&self, raw: i32) -> f32 {
        match self.kind {
            Kind::Float(f) => f.osc_float(raw),
            Kind::Unused | Kind::FxPar | Kind::Str { .. } => 0.0,
            _ => raw as f32,
        }
    }

    /// Raw value for an incoming OSC float (floats: nearest step; ints/enums: rounded value).
    pub fn raw_from_osc_float(&self, f: f32) -> i32 {
        match self.kind {
            Kind::Float(d) => d.step_from_osc(f),
            _ if f.is_nan() => self.clamp(0),
            _ => self.clamp(f.round().clamp(i32::MIN as f32, i32::MAX as f32) as i32),
        }
    }

    /// `.scn`/`/node` text of a raw value (not for strings: the store quotes their text).
    pub fn format<W: Write>(&self, raw: i32, w: &mut W) -> fmt::Result {
        match self.kind {
            Kind::Enum(v) => w.write_str(v.get(raw as usize).copied().unwrap_or("?")),
            Kind::Int { .. } => write!(w, "{raw}"),
            Kind::Bitset { bits, .. } => {
                w.write_char('%')?;
                for b in (0..bits).rev() {
                    w.write_char(if (raw as u32 >> b) & 1 == 1 { '1' } else { '0' })?;
                }
                Ok(())
            }
            Kind::Float(f) => f.format(raw, w),
            Kind::Unused => w.write_char('0'),
            Kind::Str { .. } | Kind::FxPar => Ok(()),
        }
    }

    /// Raw value of a `.scn` token (enum token or index, `%d`, `%0101` bitset, float text).
    /// Numbers are clamped into range. Not for strings.
    pub fn parse(&self, token: &str) -> Result<i32, SetError> {
        let t = token.trim();
        match self.kind {
            Kind::Enum(v) => match v.iter().position(|&s| s == t) {
                Some(i) => Ok(i as i32),
                None => match t.parse::<i64>() {
                    Ok(i) if (0..v.len() as i64).contains(&i) => Ok(i as i32),
                    _ => Err(SetError::BadValue),
                },
            },
            Kind::Int { .. } => t
                .parse::<i64>()
                .map(|i| self.clamp(i.clamp(i32::MIN as i64, i32::MAX as i64) as i32))
                .map_err(|_| SetError::BadValue),
            Kind::Bitset { .. } => {
                let b = t.strip_prefix('%').ok_or(SetError::BadValue)?;
                if b.is_empty() || b.len() > 32 {
                    return Err(SetError::BadValue);
                }
                u32::from_str_radix(b, 2)
                    .map(|v| self.clamp(v.min(i32::MAX as u32) as i32))
                    .map_err(|_| SetError::BadValue)
            }
            Kind::Float(f) => f.parse(t).ok_or(SetError::BadValue),
            Kind::Unused => parse_number(t).map(|_| 0).ok_or(SetError::BadValue),
            Kind::Str { .. } => Err(SetError::TypeMismatch),
            Kind::FxPar => Err(SetError::NotParam),
        }
    }
}

// ------------------------------------------------------------------------ StackStr

/// Small stack buffer implementing `fmt::Write` (allocation-free formatting).
pub struct StackStr<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> StackStr<N> {
    pub const fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
        }
    }
    pub fn as_str(&self) -> &str {
        // only whole &str pieces are ever appended
        std::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
    pub fn clear(&mut self) {
        self.len = 0;
    }
}

impl<const N: usize> Default for StackStr<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Write for StackStr<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let b = s.as_bytes();
        if self.len + b.len() > N {
            return Err(fmt::Error);
        }
        self.buf[self.len..self.len + b.len()].copy_from_slice(b);
        self.len += b.len();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nf(s: &str) -> NumFmt {
        NumFmt::parse(s).unwrap()
    }

    fn s(f: &str, v: f64) -> String {
        let mut o = String::new();
        myspf(&mut o, &nf(f), v).unwrap();
        o
    }

    #[test]
    fn myspf_doc_examples() {
        assert_eq!(s("%3.1f", 10.0), " 10");
        assert_eq!(s("%4.0f", 27.0), " 27");
        assert_eq!(s("%+5.2f", -14.75), "-14.7");
        assert_eq!(s("%4.2f", 112.0), " 112");
        assert_eq!(s("%.1kf", 4520.0), "4k52");
        // rounding happens before the kilo division (the x32fmt oracle prints 1k14)
        assert_eq!(s("%.1kf", 1139.99), "1k14");
        assert_eq!(s("%+f", 0.0), "+0");
        assert_eq!(s("%+f", -100.0), "-100");
    }

    #[test]
    fn fader_law() {
        let fader = FloatDef {
            taper: Taper::Fader,
            steps: 1024,
            f0: 0.0,
            f1: 0.0,
            fmt: nf("%+5.1f"),
        };
        assert_eq!(fader.value(0), FADER_MIN_DB);
        assert_eq!(fader.value(1023), 10.0);
        let mut t = String::new();
        fader.format(0, &mut t).unwrap();
        assert_eq!(t, "  -oo");
        assert_eq!(fader.parse("-oo"), Some(0));
        assert_eq!(fader.parse("+10.0"), Some(1023));
        let z = fader.parse("0.0").unwrap();
        assert!(fader.value(z).abs() < 0.1);
        assert_eq!(fader_pos_to_db(0.75), 0.0);
        assert_eq!(fader_db_to_pos(0.0), 0.75);
        assert_eq!(fader.step_from_osc(fader.osc_float(511)), 511);
    }

    #[test]
    fn parse_number_forms() {
        assert_eq!(parse_number("4k52"), Some(4520.0));
        assert_eq!(parse_number("20k"), Some(20000.0));
        assert_eq!(parse_number("+1.4"), Some(1.4));
        assert_eq!(parse_number("-oo"), Some(f64::NEG_INFINITY));
        assert_eq!(parse_number("ON"), None);
    }
}
