//! The core's own arithmetic, and its random numbers.
//!
//! A world has to come out the same everywhere: in this app on any
//! processor, and in the browser the first version of this core was written
//! for. The four signs and `floor` on doubles are rounded the same way by
//! every machine; `sin`, `exp` and `pow` are not (libraries differ in the
//! last digit), so nothing here calls the standard library's. `f64::sqrt`
//! is the exception the rule could make and does not: one rule is easier to
//! keep than one with a footnote.
//!
//! The bit tricks are JavaScript's: a double becomes a 32-bit integer modulo
//! 2^32 ([`to_i32`]), and shifts and products wrap.

pub const PI: f64 = std::f64::consts::PI;
pub const TAU: f64 = std::f64::consts::TAU;
const LN2: f64 = std::f64::consts::LN_2;

/// A double as JavaScript's `x | 0` has it: truncated, modulo 2^32, and 0
/// for what is not finite.
pub fn to_i32(x: f64) -> i32 {
    if !x.is_finite() {
        return 0;
    }
    if x > -2147483649.0 && x < 2147483648.0 {
        return x as i32;
    }
    let m = x.trunc() % 4294967296.0;
    (if m < 0.0 { m + 4294967296.0 } else { m }) as u64 as u32 as i32
}

pub fn abs(x: f64) -> f64 {
    if x < 0.0 { -x } else { x }
}

/// `f64::clamp` panics on odd bounds and keeps no NaN promise worth
/// relying on; this is the core's, and lets a NaN through.
pub fn clamp(v: f64, a: f64, b: f64) -> f64 {
    if v < a {
        a
    } else if v > b {
        b
    } else {
        v
    }
}

pub fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

pub fn smooth(a: f64, b: f64, v: f64) -> f64 {
    if a == b {
        return if v < a { 0.0 } else { 1.0 };
    }
    let t = clamp((v - a) / (b - a), 0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub fn round(x: f64) -> f64 {
    (x + 0.5).floor()
}

pub fn sin(x: f64) -> f64 {
    let mut t = x / TAU;
    t -= t.floor(); // 0..1 of a turn
    if t > 0.75 {
        t -= 1.0;
    } else if t > 0.25 {
        t = 0.5 - t; // -0.25..0.25
    }
    let a = t * TAU;
    let b = a * a;
    a * (1.0
        + b * (-1.0 / 6.0
            + b * (1.0 / 120.0
                + b * (-1.0 / 5040.0
                    + b * (1.0 / 362880.0 + b * (-1.0 / 39916800.0 + b * (1.0 / 6227020800.0)))))))
}

pub fn cos(x: f64) -> f64 {
    sin(x + PI / 2.0)
}

/// 0 for what has no root here: a negative, a NaN, or anything past 1e300.
pub fn sqrt(mut x: f64) -> f64 {
    if !(x > 0.0 && x <= 1e300) {
        return 0.0;
    }
    let mut e = 1.0;
    while x >= 4.0 {
        x /= 4.0;
        e *= 2.0;
    }
    while x < 1.0 {
        x *= 4.0;
        e /= 2.0;
    }
    let mut r = (1.0 + x) / 2.0;
    for _ in 0..6 {
        r = (r + x / r) / 2.0;
    }
    r * e
}

pub fn atan(x: f64) -> f64 {
    if x < 0.0 {
        return -atan(-x);
    }
    if x > 1.0 {
        return PI / 2.0 - atan(1.0 / x);
    }
    if x > 0.41421356 {
        return PI / 4.0 + atan((x - 1.0) / (x + 1.0));
    }
    let b = x * x;
    x * (1.0
        + b * (-1.0 / 3.0
            + b * (1.0 / 5.0
                + b * (-1.0 / 7.0
                    + b * (1.0 / 9.0 + b * (-1.0 / 11.0 + b * (1.0 / 13.0 + b * (-1.0 / 15.0))))))))
}

pub fn atan2(y: f64, x: f64) -> f64 {
    if x > 0.0 {
        return atan(y / x);
    }
    if x < 0.0 {
        return if y >= 0.0 {
            atan(y / x) + PI
        } else {
            atan(y / x) - PI
        };
    }
    if y > 0.0 {
        PI / 2.0
    } else if y < 0.0 {
        -PI / 2.0
    } else {
        0.0
    }
}

pub fn exp(mut x: f64) -> f64 {
    if x < -700.0 {
        return 0.0;
    }
    if x > 700.0 {
        x = 700.0;
    }
    let mut k = (x / LN2 + 0.5).floor();
    let r = x - k * LN2;
    let (mut s, mut t) = (1.0, 1.0);
    for i in 1..14 {
        t = t * r / f64::from(i);
        s += t;
    }
    while k > 0.0 {
        s *= 2.0;
        k -= 1.0;
    }
    while k < 0.0 {
        s /= 2.0;
        k += 1.0;
    }
    s
}

pub fn log(mut x: f64) -> f64 {
    if !(x > 0.0 && x <= 1e300) {
        return 0.0;
    }
    let mut k = 0.0;
    while x > std::f64::consts::SQRT_2 {
        x /= 2.0;
        k += 1.0;
    }
    while x < std::f64::consts::FRAC_1_SQRT_2 {
        x *= 2.0;
        k -= 1.0;
    }
    let u = (x - 1.0) / (x + 1.0);
    let b = u * u;
    let (mut s, mut t) = (0.0, u);
    let mut i = 1;
    while i < 24 {
        s += t / f64::from(i);
        t *= b;
        i += 2;
    }
    2.0 * s + k * LN2
}

pub fn pow(a: f64, b: f64) -> f64 {
    if b == b.floor() && abs(b) <= 64.0 {
        let mut r = 1.0;
        let mut i = abs(b);
        while i > 0.0 {
            r *= a;
            i -= 1.0;
        }
        return if b < 0.0 { 1.0 / r } else { r };
    }
    if a > 0.0 { exp(b * log(a)) } else { 0.0 }
}

// ---------------------------------------------------------------------------
// Random numbers
// ---------------------------------------------------------------------------

/// PCG32, the generator the Open World Format names.
pub struct Pcg {
    state: u64,
    inc: u64,
    /// Where the stream began, how many numbers it has given, and where it
    /// goes on once it has given so many: see [`Pcg::at`].
    first: u64,
    drawn: u64,
    then: Option<(u64, u64)>,
}

impl Pcg {
    pub fn new(seed: u64, sequence: u64) -> Self {
        let mut p = Self {
            state: 0,
            inc: (sequence << 1) | 1,
            first: 0,
            drawn: 0,
            then: None,
        };
        p.step();
        p.state = p.state.wrapping_add(seed);
        p.step();
        p.first = p.state;
        p
    }

    fn step(&mut self) {
        self.state = self
            .state
            .wrapping_mul(0x5851_F42D_4C95_7F2D)
            .wrapping_add(self.inc);
    }

    /// Go to the stream's `k`-th number without drawing the ones before it.
    /// With `(len, on)`, once `len` more are drawn it goes on from the
    /// `on`-th.
    pub fn at(&mut self, k: u64, then: Option<(u64, u64)>) {
        // Many steps at once: a step is `a * state + c`, and so are two.
        let (mut a, mut c) = (1u64, 0u64);
        let (mut by, mut plus) = (0x5851_F42D_4C95_7F2Du64, self.inc);
        let mut left = k;
        while left > 0 {
            if left & 1 == 1 {
                a = a.wrapping_mul(by);
                c = c.wrapping_mul(by).wrapping_add(plus);
            }
            plus = by.wrapping_add(1).wrapping_mul(plus);
            by = by.wrapping_mul(by);
            left >>= 1;
        }
        self.state = a.wrapping_mul(self.first).wrapping_add(c);
        self.drawn = k;
        self.then = then.map(|(len, on)| (k + len, on));
    }

    pub fn u32(&mut self) -> u32 {
        if let Some((stop, on)) = self.then
            && self.drawn == stop
        {
            self.at(on, None);
        }
        self.drawn += 1;
        let old = self.state;
        self.step();
        let x = (((old >> 18) ^ old) >> 27) as u32;
        x.rotate_right((old >> 59) as u32)
    }

    /// 0 up to, but not, 1.
    pub fn f(&mut self) -> f64 {
        f64::from(self.u32()) / 4294967296.0
    }

    pub fn range(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.f()
    }

    /// A whole number from `a` to `b`, both included.
    pub fn int(&mut self, a: f64, b: f64) -> f64 {
        a + (self.f() * (b - a + 1.0)).floor()
    }

    /// Which of `n` things.
    pub fn pick(&mut self, n: usize) -> usize {
        (self.f() * n as f64).floor() as usize
    }
}

/// Every part of the core draws from its own named stream, so adding one
/// never shifts another.
pub fn stream(number: u32, name: &str) -> Pcg {
    let mut h: u32 = 2166136261;
    for byte in name.bytes() {
        h = (h ^ u32::from(byte)).wrapping_mul(16777619);
    }
    Pcg::new(u64::from(number), u64::from(h))
}

/// What a program draws from: its own stream, and one more for each name it
/// sets `apart`, which shifts nothing outside it.
pub struct Dice {
    number: u32,
    stage: &'static str,
    main: Pcg,
    apart: Vec<Option<Pcg>>,
    now: Option<usize>,
}

impl Dice {
    /// The streams of one stage: `land` while the ground is shaped, `build`
    /// after it.
    pub fn new(number: u32, stage: &'static str) -> Self {
        Self {
            number,
            stage,
            main: stream(number, &format!("program {stage}")),
            apart: Vec::new(),
            now: None,
        }
    }

    pub fn here(&mut self) -> &mut Pcg {
        match self.now.and_then(|i| self.apart[i].as_mut()) {
            Some(r) => r,
            None => &mut self.main,
        }
    }

    /// Draw from the `i`-th name's stream from now on, where it stands.
    /// Hands back what [`Dice::leave`] takes.
    pub fn enter(&mut self, i: usize, name: &str) -> Option<usize> {
        if self.apart.len() <= i {
            self.apart.resize_with(i + 1, || None);
        }
        let (number, stage) = (self.number, self.stage);
        self.apart[i].get_or_insert_with(|| {
            let before = if stage == "build" { "" } else { "land " };
            stream(number, &format!("{before}apart {name}"))
        });
        self.now.replace(i)
    }

    pub fn leave(&mut self, was: Option<usize>) {
        self.now = was;
    }
}

pub fn hash2(x: i32, z: i32, s: i32) -> u32 {
    let mut h =
        (x as u32).wrapping_mul(0x27d4_eb2d) ^ (z as u32).wrapping_mul(0x1656_67b1) ^ s as u32;
    h = (h ^ (h >> 15)).wrapping_mul(0x85eb_ca6b);
    h = (h ^ (h >> 13)).wrapping_mul(0xc2b2_ae35);
    h ^ (h >> 16)
}

const GX: [f64; 16] = [
    1.0, 0.924, 0.707, 0.383, 0.0, -0.383, -0.707, -0.924, -1.0, -0.924, -0.707, -0.383, 0.0,
    0.383, 0.707, 0.924,
];
const GZ: [f64; 16] = [
    0.0, 0.383, 0.707, 0.924, 1.0, 0.924, 0.707, 0.383, 0.0, -0.383, -0.707, -0.924, -1.0, -0.924,
    -0.707, -0.383,
];

/// Gradient noise, about -1..1.
pub fn noise(x: f64, z: f64, s: i32) -> f64 {
    let (xi, zi) = (x.floor(), z.floor());
    let (a, b) = (x - xi, z - zi);
    let u = a * a * a * (a * (a * 6.0 - 15.0) + 10.0);
    let v = b * b * b * (b * (b * 6.0 - 15.0) + 10.0);
    let g = |i: f64, j: f64| {
        let k = (hash2(to_i32(xi + i), to_i32(zi + j), s) & 15) as usize;
        GX[k] * (a - i) + GZ[k] * (b - j)
    };
    1.45 * lerp(
        lerp(g(0.0, 0.0), g(1.0, 0.0), u),
        lerp(g(0.0, 1.0), g(1.0, 1.0), u),
        v,
    )
}

/// Noise over itself, finer each time.
pub fn fbm(mut x: f64, mut z: f64, s: i32, octaves: i32, gain: f64) -> f64 {
    let (mut a, mut n, mut t) = (1.0, 0.0, 0.0);
    for i in 0..octaves {
        n += a * noise(x, z, s.wrapping_add(i * 101));
        t += a;
        a *= gain;
        x = x * 2.03 + 17.1;
        z = z * 2.03 - 9.7;
    }
    n / t
}

/// The same with the creases turned up, for crests and ranges.
pub fn ridge(mut x: f64, mut z: f64, s: i32, octaves: i32, gain: f64) -> f64 {
    let (mut a, mut n, mut t) = (1.0, 0.0, 0.0);
    for i in 0..octaves {
        let r = 1.0 - abs(noise(x, z, s.wrapping_add(i * 77)));
        n += a * r * r;
        t += a;
        a *= gain;
        x = x * 2.05 - 5.3;
        z = z * 2.05 + 11.9;
    }
    n / t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doubles_become_integers_as_javascript_makes_them() {
        assert_eq!(to_i32(-1.5), -1);
        assert_eq!(to_i32(4294967295.0), -1);
        assert_eq!(to_i32(4294967296.0 + 7.0), 7);
        assert_eq!(to_i32(-4294967297.0), -1);
        assert_eq!(to_i32(2147483648.0), i32::MIN);
        assert_eq!(to_i32(f64::NAN), 0);
        assert_eq!(to_i32(f64::INFINITY), 0);
    }

    #[test]
    fn the_functions_are_close_to_the_real_ones() {
        for i in -200..200 {
            let x = f64::from(i) * 0.37;
            assert!((sin(x) - x.sin()).abs() < 1e-9, "sin {x}");
            assert!((cos(x) - x.cos()).abs() < 1e-9, "cos {x}");
            assert!((atan(x) - x.atan()).abs() < 1e-7, "atan {x}");
            assert!(
                (exp(x / 9.0) / (x / 9.0).exp() - 1.0).abs() < 1e-9,
                "exp {x}"
            );
            if x > 0.0 {
                assert!((sqrt(x) - x.sqrt()).abs() < 1e-9, "sqrt {x}");
                assert!((log(x) - x.ln()).abs() < 1e-9, "log {x}");
                assert!((pow(x, 0.37) / x.powf(0.37) - 1.0).abs() < 1e-9, "pow {x}");
            }
        }
    }

    #[test]
    fn a_stream_goes_on_from_any_of_its_numbers() {
        let mut p = stream(7, "program build");
        let all: Vec<u32> = (0..3000).map(|_| p.u32()).collect();
        for k in [0, 1, 2, 612, 2990] {
            p.at(k, None);
            assert_eq!(p.u32(), all[k as usize], "{k}");
        }
        p.at(5, Some((2, 40)));
        let got: Vec<u32> = (0..4).map(|_| p.u32()).collect();
        assert_eq!(got, [all[5], all[6], all[40], all[41]]);
    }

    #[test]
    fn what_is_set_apart_shifts_nothing_outside_it() {
        let mut plain = Dice::new(7, "build");
        let mut dice = Dice::new(7, "build");
        assert_eq!(dice.here().u32(), plain.here().u32());
        let was = dice.enter(0, "chimney");
        let first = dice.here().u32();
        let inner = dice.enter(1, "smoke");
        let _ = dice.here().u32();
        dice.leave(inner);
        assert_ne!(dice.here().u32(), first);
        dice.leave(was);
        assert_eq!(dice.here().u32(), plain.here().u32());
    }

    #[test]
    fn pcg32_is_the_reference_one() {
        // The first outputs of the reference implementation's demo
        // (`pcg32_srandom_r(42, 54)`).
        let mut p = Pcg::new(42, 54);
        let got: Vec<u32> = (0..6).map(|_| p.u32()).collect();
        assert_eq!(
            got,
            [
                0xa15c02b7, 0x7b47f409, 0xba1d3330, 0x83d2f293, 0xbfa4784b, 0xcbed606e
            ]
        );
    }
}
