//! What a world is made from, apart from its number: twenty-nine settings,
//! up to seven kinds of plant, a name and a small program. Everything read
//! from outside is checked and clamped here, so nothing past this module
//! meets a value it was not written for.

use serde_json::{Map, Value, json};

use crate::lang::{self, Oops};
use crate::maths::{clamp, round};

pub const LANDS: [&str; 10] = [
    "hills",
    "island",
    "mountains",
    "dunes",
    "canyon",
    "mesa",
    "plains",
    "archipelago",
    "crater",
    "flat",
];
pub const FARS: [&str; 3] = ["same", "peaks", "sea"];
pub const SEAS: [&str; 5] = ["none", "water", "ice", "lava", "cloud"];
pub const AIRS: [&str; 8] = [
    "none",
    "snow",
    "rain",
    "embers",
    "pollen",
    "fireflies",
    "petals",
    "bubbles",
];
pub const KINDS: [&str; 16] = [
    "pine", "oak", "birch", "palm", "willow", "cactus", "deadtree", "mushroom", "bush", "fern",
    "flower", "reed", "coral", "crystal", "rock", "boulder",
];
pub const WHERE: [&str; 5] = ["all", "low", "high", "shore", "underwater"];

/// How a setting is read.
#[derive(Clone, Copy, Debug)]
pub enum Kind {
    /// One of these words, held as its place in the list; the default's.
    Word(&'static [&'static str], i32),
    /// A whole number between the first two; the third is the default.
    Int(i32, i32, i32),
    /// 24-bit sRGB, and its default.
    Color(i32),
}

pub struct Field {
    pub name: &'static str,
    pub kind: Kind,
}

const fn word(name: &'static str, words: &'static [&'static str], default: i32) -> Field {
    Field {
        name,
        kind: Kind::Word(words, default),
    }
}
const fn int(name: &'static str, lo: i32, hi: i32, default: i32) -> Field {
    Field {
        name,
        kind: Kind::Int(lo, hi, default),
    }
}
const fn color(name: &'static str, default: i32) -> Field {
    Field {
        name,
        kind: Kind::Color(default),
    }
}

/// The settings, in the order a code and a fingerprint take them.
pub const FIELDS: [Field; 29] = [
    word("land", &LANDS, 0),
    int("relief", 0, 120, 40),
    int("rough", 0, 100, 40),
    int("size", 0, 100, 50),
    word("far", &FARS, 0),
    word("sea", &SEAS, 0),
    int("seaLevel", -40, 60, 0),
    color("seaColor", 0x2b7a94),
    color("low", 0xd9c79a),
    color("mid", 0x6f9a52),
    color("high", 0xe8ecef),
    color("cliff", 0x7d7468),
    color("skyTop", 0x3f7fc4),
    color("skyLow", 0xcfe3ee),
    color("sunColor", 0xfff0d0),
    int("sunHeight", -20, 90, 40),
    int("sunTurn", 0, 359, 130),
    int("light", 0, 100, 50),
    int("stars", 0, 100, 0),
    int("clouds", 0, 100, 40),
    int("moons", 0, 3, 0),
    int("aurora", 0, 100, 0),
    int("haze", 0, 100, 35),
    word("air", &AIRS, 0),
    int("airAmount", 0, 100, 40),
    color("airColor", 0xffffff),
    int("grass", 0, 100, 40),
    int("grassTall", 0, 100, 40),
    color("grassColor", 0x7fa650),
];

/// Where each setting sits in [`FIELDS`].
pub mod at {
    pub const LAND: usize = 0;
    pub const RELIEF: usize = 1;
    pub const ROUGH: usize = 2;
    pub const SIZE: usize = 3;
    pub const FAR: usize = 4;
    pub const SEA: usize = 5;
    pub const SEA_LEVEL: usize = 6;
    pub const SEA_COLOR: usize = 7;
    pub const LOW: usize = 8;
    pub const MID: usize = 9;
    pub const HIGH: usize = 10;
    pub const CLIFF: usize = 11;
    pub const SKY_TOP: usize = 12;
    pub const SKY_LOW: usize = 13;
    pub const SUN_COLOR: usize = 14;
    pub const SUN_HEIGHT: usize = 15;
    pub const SUN_TURN: usize = 16;
    pub const LIGHT: usize = 17;
    pub const STARS: usize = 18;
    pub const CLOUDS: usize = 19;
    pub const MOONS: usize = 20;
    pub const AURORA: usize = 21;
    pub const HAZE: usize = 22;
    pub const AIR: usize = 23;
    pub const AIR_AMOUNT: usize = 24;
    pub const AIR_COLOR: usize = 25;
    pub const GRASS: usize = 26;
    pub const GRASS_TALL: usize = 27;
    pub const GRASS_COLOR: usize = 28;
}

pub const PLANT_FIELDS: [Field; 6] = [
    word("kind", &KINDS, 0),
    int("amount", 0, 100, 40),
    int("size", 10, 500, 100),
    color("color", 0x3f6b45),
    color("color2", 0x5a4636),
    word("where", &WHERE, 0),
];

/// A setting as it was written, before it is read: JSON's value, or a piece
/// of a code's text.
#[derive(Clone, Debug)]
pub enum Raw<'a> {
    Missing,
    Number(f64),
    Text(&'a str),
    Other,
}

impl<'a> From<Option<&'a Value>> for Raw<'a> {
    fn from(v: Option<&'a Value>) -> Self {
        match v {
            None | Some(Value::Null) => Raw::Missing,
            Some(Value::Number(n)) => n.as_f64().map_or(Raw::Other, Raw::Number),
            Some(Value::String(s)) => Raw::Text(s),
            Some(_) => Raw::Other,
        }
    }
}

/// `"#rgb"` or `"#rrggbb"`, the `#` optional.
pub fn hex_color(text: &str) -> Option<i32> {
    let t = text.trim();
    let t = t.strip_prefix('#').unwrap_or(t);
    if !t.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let long = match t.len() {
        6 => t.to_string(),
        3 => t.chars().flat_map(|c| [c, c]).collect(),
        _ => return None,
    };
    i32::from_str_radix(&long, 16).ok()
}

fn to_color(v: &Raw, default: i32) -> i32 {
    match v {
        Raw::Number(n) if (0.0..=16777215.0).contains(n) => n.floor() as i32,
        Raw::Text(t) => hex_color(t).unwrap_or(default),
        _ => default,
    }
}

/// A number as a person or a model writes one in text, as JavaScript's
/// `Number` reads it; `None` for what is not one.
pub fn read_number(text: &str) -> Option<f64> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    let body = t.strip_prefix(['+', '-']).unwrap_or(t);
    // `inf`, `nan` and their like are Rust's own words, not a number here.
    if body
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'))
    {
        return t.parse().ok();
    }
    let (digits, radix) = match body.get(..2) {
        Some("0x" | "0X") if body.len() == t.len() => (&body[2..], 16),
        _ => return None,
    };
    i64::from_str_radix(digits, radix).ok().map(|n| n as f64)
}

pub fn read_field(field: &Field, v: Raw) -> i32 {
    match field.kind {
        Kind::Word(words, default) => match v {
            Raw::Number(n) if n >= 0.0 && n < words.len() as f64 && n == n.floor() => n as i32,
            Raw::Text(t) => {
                let t = t.to_lowercase();
                words
                    .iter()
                    .position(|w| *w == t)
                    .map_or(default, |i| i as i32)
            }
            _ => default,
        },
        Kind::Color(default) => to_color(&v, default),
        Kind::Int(lo, hi, default) => {
            let n = match v {
                Raw::Number(n) => Some(n),
                Raw::Text(t) => read_number(t),
                _ => None,
            };
            n.map_or(default, |n| {
                clamp(round(n), f64::from(lo), f64::from(hi)) as i32
            })
        }
    }
}

/// The settings, each within its bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings(pub [i32; FIELDS.len()]);

impl Settings {
    /// Read from a flat object; what it leaves out has its default.
    pub fn read(from: &Map<String, Value>) -> Self {
        Self(std::array::from_fn(|i| {
            read_field(&FIELDS[i], from.get(FIELDS[i].name).into())
        }))
    }

    pub fn f(&self, i: usize) -> f64 {
        f64::from(self.0[i])
    }

    /// A word setting's word.
    pub fn word(&self, i: usize) -> &'static str {
        word_of(&FIELDS[i], self.0[i])
    }
}

fn word_of(field: &Field, v: i32) -> &'static str {
    match field.kind {
        Kind::Word(words, _) => words[v as usize],
        _ => "",
    }
}

/// One kind of plant and how it is scattered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plants(pub [i32; PLANT_FIELDS.len()]);

impl Plants {
    pub fn read(from: &Map<String, Value>) -> Self {
        Self(std::array::from_fn(|i| {
            read_field(&PLANT_FIELDS[i], from.get(PLANT_FIELDS[i].name).into())
        }))
    }
    /// The defaults, of this kind: what a program plants and no setting
    /// describes.
    pub fn of_kind(kind: i32) -> Self {
        let mut p = Self(std::array::from_fn(|i| {
            read_field(&PLANT_FIELDS[i], Raw::Missing)
        }));
        p.0[0] = kind;
        p
    }
    pub fn kind(&self) -> i32 {
        self.0[0]
    }
    pub fn kind_name(&self) -> &'static str {
        KINDS[self.0[0] as usize]
    }
    pub fn amount(&self) -> i32 {
        self.0[1]
    }
    pub fn size(&self) -> i32 {
        self.0[2]
    }
    pub fn color(&self) -> i32 {
        self.0[3]
    }
    pub fn color2(&self) -> i32 {
        self.0[4]
    }
    pub fn place(&self) -> &'static str {
        WHERE[self.0[5] as usize]
    }
}

/// Everything a world is made from, but its number.
#[derive(Clone, Debug, PartialEq)]
pub struct Recipe {
    pub name: String,
    pub set: Settings,
    pub plants: Vec<Plants>,
    pub program: String,
    /// The core version that reads it: 1, or 2 when its program uses a word
    /// only 2 has ([`lang::version_of`]).
    pub version: u32,
}

/// The most kinds of plant a recipe keeps.
pub const MAX_PLANTS: usize = 7;

/// A name with nothing in it that hides or turns text around, at most 48
/// letters.
pub fn clean_name(name: &str) -> String {
    let kept: String = name
        .chars()
        .filter(|&c| {
            let c = c as u32;
            c >= 32
                && c != 127
                && !(0x200b..=0x200f).contains(&c)
                && !(0x2028..=0x202e).contains(&c)
                && !(0x2066..=0x2069).contains(&c)
                && c != 0xfeff
        })
        .collect();
    let mut units = 0;
    let cut: String = kept
        .trim()
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 48
        })
        .collect();
    let cut = cut.trim();
    if cut.is_empty() {
        "Unnamed world".into()
    } else {
        cut.into()
    }
}

impl Recipe {
    /// Read settings as they come, from an agent's file or a person's: a
    /// flat object (or one under `set`), every field optional, everything
    /// clamped. The program is taken as it is; [`Recipe::accept`] reads it.
    pub fn read(raw: &Map<String, Value>) -> Self {
        let set = raw.get("set").and_then(Value::as_object).unwrap_or(raw);
        Self {
            name: clean_name(&match raw.get("name") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Null) | None => String::new(),
                Some(other) => other.to_string(),
            }),
            set: Settings::read(set),
            plants: raw
                .get("plants")
                .and_then(Value::as_array)
                .map(|l| {
                    l.iter()
                        .take(MAX_PLANTS)
                        .filter_map(Value::as_object)
                        .map(Plants::read)
                        .collect()
                })
                .unwrap_or_default(),
            program: raw
                .get("program")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            version: match raw.get("v").and_then(Value::as_f64) {
                Some(2.0) => 2,
                _ => 1,
            },
        }
    }

    /// The recipe a code carries: this one with its program read by the
    /// core's own parser and squeezed to the smallest text that means the
    /// same. A program that does not read is refused, with the line.
    pub fn accept(mut self) -> Result<Self, Oops> {
        if !self.program.is_empty() {
            self.program = lang::squeeze(&self.program, self.version)?;
        }
        Ok(self)
    }

    /// The numbers its program names at the top, in order.
    pub fn knobs(&self) -> Vec<(String, f64)> {
        lang::knobs(&self.program, self.version)
    }

    /// This recipe with one setting changed: one of [`FIELDS`] by its name,
    /// or a number the program names at its top (`let houses=8`).
    pub fn with(&self, name: &str, value: &str) -> Result<Self, String> {
        let mut out = self.clone();
        if name == "name" {
            out.name = clean_name(value);
            return Ok(out);
        }
        let Some(i) = FIELDS
            .iter()
            .position(|f| f.name.eq_ignore_ascii_case(name))
        else {
            let number = read_number(value)
                .filter(|n| n.is_finite())
                .ok_or_else(|| format!("\"{value}\" is not a number"))?;
            out.program =
                lang::set_knob(&self.program, self.version, name, number).ok_or_else(|| {
                    let own: Vec<String> = self.knobs().into_iter().map(|(name, _)| name).collect();
                    let fields: Vec<&str> = FIELDS.iter().map(|f| f.name).collect();
                    format!(
                        "there is no \"{name}\" to set. The settings are {}{}",
                        fields.join(", "),
                        if own.is_empty() {
                            String::new()
                        } else {
                            format!("; the program's own are {}", own.join(", "))
                        }
                    )
                })?;
            return Ok(out);
        };
        // A word it does not know, or a colour that is not one, would read
        // as the default: say so instead.
        match FIELDS[i].kind {
            Kind::Word(words, _) if !words.contains(&value.to_lowercase().as_str()) => {
                return Err(format!(
                    "{} is one of: {}",
                    FIELDS[i].name,
                    words.join(", ")
                ));
            }
            Kind::Color(_) if hex_color(value).is_none() => {
                return Err(format!("{} is a colour like #6f9a52", FIELDS[i].name));
            }
            Kind::Int(lo, hi, _) if read_number(value).is_none() => {
                return Err(format!("{} is a number from {lo} to {hi}", FIELDS[i].name));
            }
            _ => {}
        }
        out.set.0[i] = read_field(&FIELDS[i], Raw::Text(value));
        Ok(out)
    }

    /// The settings with their words back, for people and agents to read.
    pub fn describe(&self) -> Map<String, Value> {
        let value = |f: &Field, v: i32| match f.kind {
            Kind::Word(words, _) => json!(words[v as usize]),
            Kind::Color(_) => json!(format!("#{v:06x}")),
            Kind::Int(..) => json!(v),
        };
        let mut out = Map::new();
        out.insert("name".into(), json!(self.name));
        for (f, v) in FIELDS.iter().zip(self.set.0) {
            out.insert(f.name.into(), value(f, v));
        }
        out.insert(
            "plants".into(),
            self.plants
                .iter()
                .map(|p| {
                    PLANT_FIELDS
                        .iter()
                        .zip(p.0)
                        .map(|(f, v)| (f.name.to_string(), value(f, v)))
                        .collect::<Map<_, _>>()
                        .into()
                })
                .collect::<Vec<Value>>()
                .into(),
        );
        if self.version > 1 {
            out.insert("v".into(), json!(self.version));
        }
        out
    }

    /// The text a code packs: positions, not names
    /// (`3,60,40…|kind,amount…;…|name`, then the program).
    pub fn text(&self) -> String {
        let row = |fields: &[Field], values: &[i32]| {
            fields
                .iter()
                .zip(values)
                .map(|(f, v)| match f.kind {
                    Kind::Color(_) => format!("{v:06x}"),
                    _ => v.to_string(),
                })
                .collect::<Vec<_>>()
                .join(",")
        };
        format!(
            "{}|{}|{}\n{}",
            row(&FIELDS, &self.set.0),
            self.plants
                .iter()
                .map(|p| row(&PLANT_FIELDS, &p.0))
                .collect::<Vec<_>>()
                .join(";"),
            self.name,
            self.program
        )
    }

    /// The other way round; `None` for text that is not one.
    pub fn from_text(text: &str) -> Option<Self> {
        let (head, program) = text.split_once('\n')?;
        let mut parts = head.splitn(3, '|');
        let (set, plants, name) = (parts.next()?, parts.next()?, parts.next()?);
        fn row<const N: usize>(fields: &[Field; N], text: &str) -> [i32; N] {
            let mut values = text.split(',');
            std::array::from_fn(|i| {
                let v = values.next().unwrap_or("");
                match fields[i].kind {
                    Kind::Color(_) => read_field(&fields[i], Raw::Text(v)),
                    // A code writes a word by its place.
                    _ => read_field(&fields[i], read_number(v).map_or(Raw::Missing, Raw::Number)),
                }
            })
        }
        Some(Self {
            name: clean_name(name),
            set: Settings(row(&FIELDS, set)),
            plants: if plants.is_empty() {
                Vec::new()
            } else {
                plants
                    .split(';')
                    .take(MAX_PLANTS)
                    .map(|p| Plants(row(&PLANT_FIELDS, p)))
                    .collect()
            },
            program: program.to_string(),
            // The code's own first letters say which: see `decode`.
            version: 1,
        })
    }
}
