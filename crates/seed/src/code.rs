//! Share codes: a world as a line of letters.
//!
//! ```text
//! w1-<number>-<print>              the core makes everything from the number
//! w1-<number>-<packed>-<print>     and from what was written for it
//! w2-<number>-<packed>-<print>     which uses a word only version 2 has
//! ```
//!
//! The packed part is the recipe's text, squeezed by a small predicting
//! packer. It has first read [`primer`], text that looks like every recipe,
//! so it already knows the language, and a new recipe costs about two bits a
//! letter. The print is the world's fingerprint: whoever rebuilds the world
//! can tell whether it is the same one.

use std::sync::OnceLock;

use crate::maths::{clamp, exp, hash2, log};
use crate::places::{BUILDINGS, PLACES};
use crate::recipe::Recipe;
use crate::world::{NEWEST, VERSION};

/// What a code says.
#[derive(Clone, Debug, PartialEq)]
pub struct Code {
    pub number: u32,
    /// `None`: the number's own ([`crate::places::from_number`]).
    pub recipe: Option<Recipe>,
    /// The fingerprint of the world it was made from.
    pub print: String,
    /// The code itself, without what stood around it.
    pub text: String,
}

const B62: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
/// How many letters a tail of so many bytes takes; eight bytes take eleven.
const TAIL: [usize; 9] = [0, 2, 3, 5, 6, 7, 9, 10, 11];

fn to_letters(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.chunks(8) {
        let mut v = chunk.iter().fold(0u128, |v, &b| v * 256 + u128::from(b));
        let mut s = vec![0u8; TAIL[chunk.len()]];
        for c in s.iter_mut().rev() {
            *c = B62[(v % 62) as usize];
            v /= 62;
        }
        out.extend(s.iter().map(|&c| c as char));
    }
    out
}

fn from_letters(letters: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    for chunk in letters.as_bytes().chunks(11) {
        let k = TAIL.iter().position(|&n| n == chunk.len())?;
        let mut v = 0u128;
        for c in chunk {
            v = v * 62 + B62.iter().position(|b| b == c)? as u128;
        }
        let bytes = v.to_be_bytes();
        if bytes[..16 - k].iter().any(|&b| b != 0) {
            return None;
        }
        out.extend(&bytes[16 - k..]);
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// The packer
// ---------------------------------------------------------------------------

const CONTEXTS: usize = 7;
const SLOTS: usize = 1 << 16;

/// Curves worked out once, with the core's own `exp` and `log`: both ends of
/// a code must round them alike.
struct Curves {
    /// A weight to a chance.
    squash: Vec<f64>,
    /// And back.
    stretch: Vec<f64>,
}

fn curves() -> &'static Curves {
    static CURVES: OnceLock<Curves> = OnceLock::new();
    CURVES.get_or_init(|| Curves {
        squash: (0..=4096)
            .map(|i| 1.0 / (1.0 + exp(-(f64::from(i) - 2048.0) / 170.0)))
            .collect(),
        stretch: (0..=4096)
            .map(|i| {
                let p = clamp(f64::from(i) / 4096.0, 1.0 / 8192.0, 1.0 - 1.0 / 8192.0);
                log(p / (1.0 - p))
            })
            .collect(),
    })
}

fn squash(x: f64) -> f64 {
    let table = &curves().squash;
    let t = clamp(x, -12.0, 12.0) * 170.0 + 2048.0;
    let i = t.floor();
    if i >= 4096.0 {
        return table[4096];
    }
    if i < 0.0 {
        return table[0];
    }
    let k = i as usize;
    table[k] + (table[k + 1] - table[k]) * (t - i)
}

/// Guesses the next bit from the last letters and the word so far.
#[derive(Clone)]
struct Model {
    chance: Vec<f64>,
    seen: Vec<u8>,
    weights: Vec<f64>,
    slot: [usize; CONTEXTS],
    said: [f64; CONTEXTS],
    base: [u32; CONTEXTS],
    /// The last six letters, newest first.
    last: [i32; 6],
    word: u32,
    /// The bits of this letter so far, behind a leading 1.
    bit: usize,
    guess: f64,
}

impl Model {
    fn new() -> Self {
        let mut m = Self {
            chance: vec![0.5; CONTEXTS * SLOTS],
            seen: vec![0; CONTEXTS * SLOTS],
            weights: vec![0.34; 256 * CONTEXTS],
            slot: [0; CONTEXTS],
            said: [0.0; CONTEXTS],
            base: [0; CONTEXTS],
            last: [0; 6],
            word: 0,
            bit: 1,
            guess: 0.5,
        };
        m.look();
        m
    }

    /// One that has read the primer, copied for each use.
    fn primed() -> Self {
        static PRIMED: OnceLock<Model> = OnceLock::new();
        PRIMED
            .get_or_init(|| {
                let mut m = Model::new();
                for c in primer().bytes() {
                    for i in (0..8).rev() {
                        m.chance();
                        m.learn(c >> i & 1);
                    }
                }
                m
            })
            .clone()
    }

    fn look(&mut self) {
        let h = &self.last;
        let two = h[0] | h[1] << 8;
        let three = two | h[2] << 16;
        let four = three | h[3] << 24;
        self.base = [
            0,
            hash2(h[0], 1, 11),
            hash2(two, 2, 12),
            hash2(three, 3, 13),
            hash2(four, 4, 14),
            hash2(four, h[4] | h[5] << 8, 15),
            hash2(self.word as i32, 6, 16),
        ];
    }

    /// The chance that the next bit is 1, in 1/65536.
    fn chance(&mut self) -> u64 {
        let stretch = &curves().stretch;
        let row = self.bit * CONTEXTS;
        let spread = (self.bit as u32).wrapping_mul(0x9E37_79B1);
        let mut sum = 0.0;
        for k in 0..CONTEXTS {
            let slot = k * SLOTS + (self.base[k].wrapping_add(spread) >> 16) as usize;
            self.slot[k] = slot;
            let seen = self.seen[slot];
            let said = if seen > 0 {
                stretch[(self.chance[slot] * 4096.0).floor() as usize]
                    * (if seen > 3 { 1.15 } else { 0.85 })
            } else {
                0.0
            };
            self.said[k] = said;
            sum += self.weights[row + k] * said;
        }
        self.guess = squash(sum);
        clamp((self.guess * 65536.0).floor(), 24.0, 65512.0) as u64
    }

    /// What the bit was.
    fn learn(&mut self, b: u8) {
        let was = f64::from(b);
        let miss = (was - self.guess) * 0.022;
        let row = self.bit * CONTEXTS;
        for k in 0..CONTEXTS {
            self.weights[row + k] += miss * self.said[k];
            let slot = self.slot[k];
            let seen = self.seen[slot];
            self.chance[slot] += (was - self.chance[slot]) / (f64::from(seen) + 1.45);
            if seen < 28 {
                self.seen[slot] = seen + 1;
            }
        }
        self.bit = self.bit * 2 + usize::from(b);
        if self.bit > 255 {
            let c = (self.bit & 255) as i32;
            self.last.rotate_right(1);
            self.last[0] = c;
            let letter = u8::try_from(c).is_ok_and(|c| c.is_ascii_alphabetic());
            self.word = if letter {
                hash2(self.word as i32, c, 7)
            } else if c == 40 || c == 44 {
                hash2(self.word as i32, c, 9)
            } else {
                0
            };
            self.bit = 1;
            self.look();
        }
    }
}

const TOP: u64 = 1 << 24;

/// Where the range is cut for the next bit: a 1 takes the lower part.
fn cut(lo: u64, hi: u64, chance: u64) -> u64 {
    lo + (hi - lo) / 65536 * chance
}

fn pack(bytes: &[u8]) -> Vec<u8> {
    let mut m = Model::primed();
    let mut out = Vec::new();
    let (mut lo, mut hi) = (0u64, 0xffff_ffffu64);
    // A zero byte ends the text.
    for &c in bytes.iter().chain(&[0]) {
        for i in (0..8).rev() {
            let b = c >> i & 1;
            let mid = cut(lo, hi, m.chance());
            if b == 1 {
                hi = mid;
            } else {
                lo = mid + 1;
            }
            m.learn(b);
            while lo / TOP == hi / TOP {
                out.push((hi / TOP) as u8);
                lo = lo % TOP * 256;
                hi = hi % TOP * 256 + 255;
            }
        }
    }
    // The shortest tail that still lands between the two.
    for k in 1..=4u32 {
        let unit = 1u64 << (8 * (4 - k));
        let v = lo.div_ceil(unit) * unit;
        if v <= hi {
            out.extend(&(v as u32).to_be_bytes()[..k as usize]);
            break;
        }
    }
    out
}

fn unpack(bytes: &[u8], longest: usize) -> Option<Vec<u8>> {
    let mut m = Model::primed();
    let mut out = Vec::new();
    let mut read = 0;
    let mut next = || {
        read += 1;
        (u64::from(bytes.get(read - 1).copied().unwrap_or(0)), read)
    };
    let (mut lo, mut hi, mut x) = (0u64, 0xffff_ffffu64, 0u64);
    for _ in 0..4 {
        x = x * 256 + next().0;
    }
    let mut taken = 4;
    loop {
        let mut c = 0u32;
        for _ in 0..8 {
            let mid = cut(lo, hi, m.chance());
            let b = u8::from(x <= mid);
            if b == 1 {
                hi = mid;
            } else {
                lo = mid + 1;
            }
            m.learn(b);
            c = c * 2 + u32::from(b);
            while lo / TOP == hi / TOP {
                lo = lo % TOP * 256;
                hi = hi % TOP * 256 + 255;
                let (byte, n) = next();
                x = x % TOP * 256 + byte;
                taken = n;
            }
        }
        if c == 0 {
            return Some(out);
        }
        out.push(c as u8);
        if out.len() > longest || taken > bytes.len() + 8 {
            return None;
        }
    }
}

// ---------------------------------------------------------------------------
// Codes
// ---------------------------------------------------------------------------

/// The code of a world: its number, what was written for it, and its print.
pub fn encode(number: u32, recipe: Option<&Recipe>, print: &str) -> String {
    match recipe {
        None => format!("w{VERSION}-{number}-{print}"),
        Some(r) => format!(
            "w{}-{number}-{}-{print}",
            r.version,
            to_letters(&pack(r.text().as_bytes()))
        ),
    }
}

/// `w`, digits, a dash, digits, a dash, perhaps letters and a dash, eight
/// letters of the print, and then no letter that would go on.
fn code_at(text: &str) -> Option<(&str, &str, Option<&str>, &str, &str)> {
    fn run(s: &str, most: usize, is: impl Fn(u8) -> bool) -> usize {
        s.bytes().take(most + 1).take_while(|&b| is(b)).count()
    }
    let rest = text.strip_prefix('w')?;
    let v = run(rest, 3, |b| b.is_ascii_digit());
    let (version, rest) = rest.split_at_checked(v).filter(|_| (1..=3).contains(&v))?;
    let rest = rest.strip_prefix('-')?;
    let n = run(rest, 10, |b| b.is_ascii_digit());
    let (number, rest) = rest.split_at_checked(n).filter(|_| (1..=10).contains(&n))?;
    let rest = rest.strip_prefix('-')?;
    let print = |s: &str| -> Option<usize> {
        let mine = |b: u8| b.is_ascii_digit() || (b.is_ascii_uppercase() && !b"ILOU".contains(&b));
        let on = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
        (run(s, 8, mine) >= 8 && !s.as_bytes().get(8).copied().is_some_and(on)).then_some(8)
    };
    let ends = |tail: &str| text.len() - tail.len();
    let p = run(rest, 12000, |b| b.is_ascii_alphanumeric());
    if (12..=12000).contains(&p)
        && let Some(tail) = rest[p..].strip_prefix('-')
        && let Some(k) = print(tail)
    {
        let whole = &text[..ends(&tail[k..])];
        return Some((version, number, Some(&rest[..p]), &tail[..k], whole));
    }
    let k = print(rest)?;
    Some((version, number, None, &rest[..k], &text[..ends(&rest[k..])]))
}

/// Read a code out of any text around it. What is wrong is said for the
/// person who pasted it.
pub fn decode(text: &str) -> Result<Code, String> {
    let mut cut = text.len().min(60_000);
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let text = &text[..cut];
    let find = |t: &str| -> Option<(u32, String, Option<String>, String, String)> {
        t.match_indices('w').find_map(|(i, _)| {
            let (v, n, packed, print, whole) = code_at(&t[i..])?;
            Some((
                v.parse().unwrap_or(0),
                n.to_string(),
                packed.map(str::to_string),
                print.to_string(),
                whole.to_string(),
            ))
        })
    };
    // Some apps break long lines.
    let joined = || -> String {
        text.chars()
            .filter(|c| !c.is_whitespace() && !matches!(c, '\u{200b}' | '\u{00ad}' | '\u{feff}'))
            .collect()
    };
    let Some((version, number, packed, print, whole)) = find(text).or_else(|| find(&joined()))
    else {
        return Err(
            "That is not a world code. A code starts with w1- or w2- and ends with eight letters or digits."
                .into(),
        );
    };
    if !(VERSION..=NEWEST).contains(&version) {
        return Err(format!(
            "This code was made by core version {version}. This app only has versions {VERSION} and {NEWEST}."
        ));
    }
    let number: u32 = number
        .parse()
        .map_err(|_| "The number in this code is too big.".to_string())?;
    let recipe = match packed {
        None if version == VERSION => None,
        None => return Err("This code is damaged. A part of it is missing.".into()),
        Some(packed) => Some(
            from_letters(&packed)
                .and_then(|b| unpack(&b, crate::lang::MAX_PROGRAM + 1200))
                .and_then(|b| Recipe::from_text(&String::from_utf8_lossy(&b)))
                .map(|r| Recipe { version, ..r })
                .ok_or("This code is damaged. A letter may be missing from the copy.")?,
        ),
    };
    Ok(Code {
        number,
        recipe,
        print,
        text: whole,
    })
}

/// Text that looks like every recipe. Fixed for this version of the core.
fn primer() -> String {
    let places: String = PLACES.iter().map(|p| p.recipe().text()).collect();
    let buildings: Vec<&str> = BUILDINGS.iter().map(|b| b.program).collect();
    format!("{places}{}{PRIMER_END}", buildings.join("\n"))
}

const PRIMER_END: &str = r##"
let col=pick("#ffffff","#000000");const n=12;function tree(x,z,s=1){const y=ground(x,z);push();move(x,y,z);turn(rnd(TAU));grow(s);pop();}
function land(x,z,h){let d=sqrt(x*x+z*z);if(d<40)return lerp(2,h,smooth(20,40,d));return h+noise(x/20,z/20)*3;}
for(let i=0;i<n;i++){let a=i/n*TAU;let x=cos(a)*r;let z=sin(a)*r;let y=ground(x,z);color("#ffffff");box(x,y,z,1,2,1);if(i%2==0){glow(1);lamp(x,y+2,z,10,"#ffcc66");glow(0);}}
for(let x=-20;x<=20;x+=4){for(let z=-20;z<=20;z+=4){if(chance(0.3))plant("flower",x+rnd(-1,1),z+rnd(-1,1),rnd(0.8,1.4));}}
while(y<20){y+=0.5;}const pts=[[0,0],[10,5],[-10,5]];for(const [px,pz] of pts){trail(0,0,px,pz,3,"#a08060");}flatten(0,0,20);clear(0,0,10);raise(0,0,30,8);solid(0);ring(0,0,0,4,0.3);tilt(PI/2);roll(0.2);spin(3);bob(0.5,6);solid(1);start(0,40,0,0);"##;
