//! Formatter/taper oracle test: `tests/data/fmt_vectors.txt` is generated from
//! `tools/schema-extract/x32fmt.py` (which matches X32-Edit on every step) by
//! `tools/schema-extract/gen_vectors.py`. For every distinct float definition of the schema the
//! file holds FNV-1a hashes over the text, value and OSC float of *every* step, plus sampled
//! explicit steps; this test recomputes them in Rust.

use x32_model::{FieldDef, FloatDef, Kind, NumFmt, Schema, Taper};

const VECTORS: &str = include_str!("data/fmt_vectors.txt");

const FNV_OFF: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x100_0000_01b3;

fn fnv(mut h: u64, data: &[u8]) -> u64 {
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

fn hex32(s: &str) -> u32 {
    u32::from_str_radix(s, 16).unwrap()
}

fn hex64(s: &str) -> u64 {
    u64::from_str_radix(s, 16).unwrap()
}

fn text_of(t: &str) -> &str {
    let a = t.find('|').unwrap();
    &t[a + 1..t.len() - 1]
}

fn def_from(f: &[&str]) -> FloatDef {
    let taper = match f[1] {
        "lin" => Taper::Lin,
        "log" => Taper::Log,
        "fader" => Taper::Fader,
        "level" => Taper::Level,
        t => panic!("taper {t}"),
    };
    FloatDef {
        taper,
        steps: f[2].parse().unwrap(),
        f0: f32::from_bits(hex32(f[3])),
        f1: f32::from_bits(hex32(f[4])),
        fmt: if f[5] == "-" {
            NumFmt::parse("%+5.1f").unwrap()
        } else {
            NumFmt::parse(f[5]).unwrap()
        },
    }
}

fn fmt(d: &FloatDef, i: i32) -> String {
    let mut s = String::new();
    d.format(i, &mut s).unwrap();
    s
}

#[test]
fn every_step_of_every_float_definition_matches_x32fmt() {
    let mut cur: Option<FloatDef> = None;
    let (mut defs, mut steps, mut samples) = (0, 0usize, 0);
    for line in VECTORS.lines() {
        let f: Vec<&str> = line.splitn(6, ' ').collect();
        match f[0] {
            "D" => {
                let f: Vec<&str> = line.split(' ').collect();
                let d = def_from(&f);
                let (mut th, mut vh, mut oh) = (FNV_OFF, FNV_OFF, FNV_OFF);
                for i in 0..d.steps as i32 {
                    th = fnv(th, fmt(&d, i).as_bytes());
                    th = fnv(th, b"\n");
                    vh = fnv(vh, &d.value(i).to_bits().to_le_bytes());
                    oh = fnv(oh, &d.osc_float(i).to_bits().to_le_bytes());
                }
                assert_eq!(vh, hex64(f[7]), "values differ: {line}");
                assert_eq!(oh, hex64(f[8]), "OSC floats differ: {line}");
                assert_eq!(th, hex64(f[6]), "texts differ: {line}");
                steps += d.steps as usize;
                defs += 1;
                cur = Some(d);
            }
            "S" => {
                let d = cur.as_ref().unwrap();
                let f: Vec<&str> = line.splitn(5, ' ').collect();
                let i: i32 = f[1].parse().unwrap();
                assert_eq!(d.value(i).to_bits(), hex32(f[2]), "{line}");
                assert_eq!(d.osc_float(i).to_bits(), hex32(f[3]), "{line}");
                let want = text_of(f[4]);
                assert_eq!(fmt(d, i), want, "{line}");
                // parse back: a step that prints the same text
                let j = d.parse(want).unwrap();
                assert_eq!(fmt(d, j), want, "{line}");
                assert_eq!(d.step_from_osc(d.osc_float(i)), i);
                samples += 1;
            }
            "I" => {
                let f: Vec<&str> = line.splitn(4, ' ').collect();
                let v: i32 = f[2].parse().unwrap();
                let kind = if f[1] == "%d" {
                    Kind::Int {
                        min: i32::MIN,
                        max: i32::MAX,
                    }
                } else {
                    let bits: u8 = f[1][4..f[1].len() - 1].parse().unwrap();
                    Kind::Bitset {
                        bits,
                        min: 0,
                        max: i32::MAX,
                    }
                };
                let d = FieldDef { kind, unit: "" };
                let mut s = String::new();
                d.format(v, &mut s).unwrap();
                assert_eq!(s, text_of(f[3]), "{line}");
                assert_eq!(d.parse(&s), Ok(v), "{line}");
            }
            _ => {}
        }
    }
    assert!(defs >= 128, "{defs}");
    assert!(steps >= 41_000, "{steps}");
    assert!(samples > 2000, "{samples}");
}

#[test]
fn every_schema_float_definition_has_vectors() {
    let mut known = Vec::new();
    for line in VECTORS.lines().filter(|l| l.starts_with("D ")) {
        let f: Vec<&str> = line.split(' ').collect();
        known.push(def_from(&f));
    }
    let s = Schema::get();
    let mut seen: Vec<FloatDef> = Vec::new();
    for i in 0..s.def_count() {
        if let Some(d) = s.def_at(i as u16).float() {
            assert!(known.contains(d), "no vectors for {d:?}");
            if !seen.contains(d) {
                seen.push(*d);
            }
        }
    }
    // (definitions differing only in unit share vectors)
    assert_eq!(seen.len(), known.len());
}
