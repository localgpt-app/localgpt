//! From CoreMotion's attitude to the browser's sample (design 2.5): the
//! quaternion becomes a rotation matrix, the matrix is split as the W3C
//! splits it, `R = Rz(α)·Rx(β)·Ry(γ)`, and the landscape side φ comes from
//! where gravity points in the device's frame.
//!
//! Pure arithmetic, tested on the Mac from quaternions (the tests below).

/// Whether CoreMotion's quaternion turns the reference frame into the
/// device's (true) or the device's into the reference frame (false). Apple's
/// page does not say; steps 4 to 8 of the check settle it, and a failure
/// there flips this one constant.
pub const CONJUGATE: bool = false;

/// A rotation matrix, rows first: `m[row][column]`.
pub type Matrix = [[f64; 3]; 3];

/// The rotation a unit quaternion `(x, y, z, w)` makes, normalized first.
pub fn matrix(x: f64, y: f64, z: f64, w: f64) -> Matrix {
    let n = (x * x + y * y + z * z + w * w).sqrt();
    let (x, y, z, w) = if n > 0.0 {
        (x / n, y / n, z / n, w / n)
    } else {
        (0.0, 0.0, 0.0, 1.0)
    };
    [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - w * z),
            2.0 * (x * z + w * y),
        ],
        [
            2.0 * (x * y + w * z),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - w * x),
        ],
        [
            2.0 * (x * z - w * y),
            2.0 * (y * z + w * x),
            1.0 - 2.0 * (x * x + y * y),
        ],
    ]
}

/// The device's rotation from CoreMotion's quaternion, as [`CONJUGATE`] says.
pub fn device(x: f64, y: f64, z: f64, w: f64) -> Matrix {
    if CONJUGATE {
        matrix(-x, -y, -z, w)
    } else {
        matrix(x, y, z, w)
    }
}

/// `Rz(α)·Rx(β)·Ry(γ)`, angles in degrees.
pub fn compose(alpha: f64, beta: f64, gamma: f64) -> Matrix {
    let (sa, ca) = alpha.to_radians().sin_cos();
    let (sb, cb) = beta.to_radians().sin_cos();
    let (sg, cg) = gamma.to_radians().sin_cos();
    [
        [ca * cg - sa * sb * sg, -sa * cb, ca * sg + sa * sb * cg],
        [sa * cg + ca * sb * sg, ca * cb, sa * sg - ca * sb * cg],
        [-cb * sg, sb, cb * cg],
    ]
}

/// The split of design 2.5, aware of the pole: α in [0, 360), β in
/// [−180, 180), γ in [−90, 90), in degrees and unrounded.
///
/// β never comes from an arcsine, and γ never from `R20` and `R22`, whose
/// error near β = ±90 grows as 1/cos β. Instead, with s = sin β,
/// `R10 + R02 = (1 + s)·sin(α+γ)`, `R00 − R12 = (1 + s)·cos(α+γ)`,
/// `R10 − R02 = (1 − s)·sin(α−γ)` and `R00 + R12 = (1 − s)·cos(α−γ)`, and
/// the pair whose factor is not near zero gives γ.
pub fn split(r: &Matrix) -> [f64; 3] {
    let sigma = if r[2][2] < 0.0 { -1.0 } else { 1.0 };
    let beta = r[2][1].atan2(sigma * r[2][0].hypot(r[2][2]));
    let alpha = (-sigma * r[0][1]).atan2(sigma * r[1][1]);
    let gamma = if beta >= 0.0 {
        (r[1][0] + r[0][2]).atan2(r[0][0] - r[1][2]) - alpha
    } else {
        alpha - (r[1][0] - r[0][2]).atan2(r[0][0] + r[1][2])
    };
    let (mut alpha, mut beta, mut gamma) = (alpha.to_degrees(), beta.to_degrees(), gamma);
    gamma = wrap(gamma.to_degrees(), -180.0);
    // Exactly at γ = ±90 the sign of R22 cannot choose; the other of the two
    // representations, (α + 180, 180 − β, γ ± 180), brings γ into range.
    if !(-90.0..90.0).contains(&gamma) {
        gamma = wrap(gamma + 180.0, -180.0);
        alpha += 180.0;
        beta = 180.0 - beta;
    }
    [wrap(alpha, 0.0), wrap(beta, -180.0), gamma]
}

/// `angle` brought into `[low, low + 360)`.
pub fn wrap(angle: f64, low: f64) -> f64 {
    let mut a = (angle - low).rem_euclid(360.0) + low;
    if a >= low + 360.0 {
        a -= 360.0;
    }
    a
}

/// The landscape side, φ, 90 or 270: 90 when the device's +x points up
/// (gravity along −x), which is what contract 3.3's `Rz(−φ)` turns back to
/// roll 0. It follows the side with 20° of hysteresis, and keeps its side
/// while the phone lies flat.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    pub phi: u16,
}

impl Default for Screen {
    fn default() -> Self {
        Self { phi: 90 }
    }
}

impl Screen {
    /// Hysteresis past the halfway line between the two sides.
    pub const HYSTERESIS: f64 = 20.0;

    /// Updates φ from gravity in the device's frame (in g, as CoreMotion
    /// gives it), and returns it.
    pub fn update(&mut self, gx: f64, gy: f64) -> u16 {
        if gx.hypot(gy) < 0.3 {
            return self.phi;
        }
        // The direction of "up" in the screen's plane, 90 when +x is up.
        let up = wrap((-gx).atan2(-gy).to_degrees(), 0.0);
        let distance = |phi: f64| {
            let d = (up - phi).abs() % 360.0;
            d.min(360.0 - d)
        };
        if distance(self.phi as f64) > 90.0 + Self::HYSTERESIS {
            self.phi = if self.phi == 90 { 270 } else { 90 };
        }
        self.phi
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A quaternion `(x, y, z, w)` for a turn of `deg` about a unit axis.
    fn axis(ax: [f64; 3], deg: f64) -> [f64; 4] {
        let (s, c) = (deg.to_radians() / 2.0).sin_cos();
        [ax[0] * s, ax[1] * s, ax[2] * s, c]
    }

    fn mul(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
        let [ax, ay, az, aw] = a;
        let [bx, by, bz, bw] = b;
        [
            aw * bx + ax * bw + ay * bz - az * by,
            aw * by - ax * bz + ay * bw + az * bx,
            aw * bz + ax * by - ay * bx + az * bw,
            aw * bw - ax * bx - ay * by - az * bz,
        ]
    }

    fn worst(a: &Matrix, b: &Matrix) -> f64 {
        let mut e: f64 = 0.0;
        for i in 0..3 {
            for j in 0..3 {
                e = e.max((a[i][j] - b[i][j]).abs());
            }
        }
        e
    }

    /// A small deterministic generator: the same cases every run.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
        fn quaternion(&mut self) -> [f64; 4] {
            loop {
                let q = [0; 4].map(|_: i32| self.next() * 2.0 - 1.0);
                let n = q.iter().map(|v| v * v).sum::<f64>();
                if n > 1e-6 && n <= 1.0 {
                    return q.map(|v| v / n.sqrt());
                }
            }
        }
    }

    fn round_trip(q: [f64; 4]) -> f64 {
        let r = matrix(q[0], q[1], q[2], q[3]);
        let [a, b, g] = split(&r);
        assert!((0.0..360.0).contains(&a), "α {a}");
        assert!((-180.0..180.0).contains(&b), "β {b}");
        assert!((-90.0..90.0).contains(&g), "γ {g}");
        worst(&r, &compose(a, b, g))
    }

    #[test]
    fn random_quaternions_come_back_to_the_same_matrix() {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        for _ in 0..20_000 {
            let e = round_trip(rng.quaternion());
            assert!(e < 1e-12, "error {e}");
        }
    }

    #[test]
    fn near_the_poles_the_split_holds_to_the_last_digits() {
        let mut rng = Rng(0x2545_f491_4f6c_dd1d);
        for pole in [90.0, -90.0] {
            for distance in [1e-3f64, 1e-6, 1e-9, 0.0] {
                for _ in 0..5_000 {
                    let alpha = rng.next() * 360.0;
                    let gamma = rng.next() * 180.0 - 90.0;
                    let off = distance.to_degrees() * if rng.next() < 0.5 { -1.0 } else { 1.0 };
                    let q = mul(
                        mul(
                            axis([0.0, 0.0, 1.0], alpha),
                            axis([1.0, 0.0, 0.0], pole + off),
                        ),
                        axis([0.0, 1.0, 0.0], gamma),
                    );
                    let e = round_trip(q);
                    assert!(e < 1e-12, "pole {pole}, distance {distance}: error {e}");
                }
            }
        }
    }

    /// The test bites: the arcsine split misses by far more near the pole.
    #[test]
    fn the_textbook_split_fails_the_same_test() {
        let q = mul(
            mul(
                axis([0.0, 0.0, 1.0], 40.0),
                axis([1.0, 0.0, 0.0], 90.0 - 1e-9f64.to_degrees()),
            ),
            axis([0.0, 1.0, 0.0], 30.0),
        );
        let r = matrix(q[0], q[1], q[2], q[3]);
        let beta = r[2][1].asin();
        let alpha = (-r[0][1]).atan2(r[1][1]);
        let gamma = (-r[2][0]).atan2(r[2][2]);
        let e = worst(
            &r,
            &compose(alpha.to_degrees(), beta.to_degrees(), gamma.to_degrees()),
        );
        // About 1.5e-7 here: 1e-16 / cos β, far past the 1e-12 the split holds.
        assert!(e > 1e-9, "textbook error {e}");
    }

    #[test]
    fn known_poses() {
        // Identity: flat, screen up, top along the reference's +Y.
        assert_eq!(split(&matrix(0.0, 0.0, 0.0, 1.0)), [0.0, 0.0, 0.0]);
        // Upright in portrait: turned +90 about x.
        let q = axis([1.0, 0.0, 0.0], 90.0);
        let [a, b, g] = split(&matrix(q[0], q[1], q[2], q[3]));
        assert!(a.abs() < 1e-9 && (b - 90.0).abs() < 1e-9 && g.abs() < 1e-9);
    }

    #[test]
    fn phi_follows_gravity_with_hysteresis() {
        let mut s = Screen::default();
        // +x up: gravity along −x.
        assert_eq!(s.update(-1.0, 0.0), 90);
        // −x up.
        assert_eq!(s.update(1.0, 0.0), 270);
        // Portrait upright is the halfway line: stays on 270 up to 20° past it.
        let tilt = |deg: f64| {
            let (sn, cs) = deg.to_radians().sin_cos();
            // "up" at `deg` in the screen plane, 0 = +y, 90 = +x.
            (-sn, -cs)
        };
        let (gx, gy) = tilt(15.0);
        assert_eq!(s.update(gx, gy), 270);
        let (gx, gy) = tilt(25.0);
        assert_eq!(s.update(gx, gy), 90);
        let (gx, gy) = tilt(-15.0);
        assert_eq!(s.update(gx, gy), 90);
        let (gx, gy) = tilt(-25.0);
        assert_eq!(s.update(gx, gy), 270);
        // Flat on a table: keeps its side.
        assert_eq!(s.update(0.05, -0.1), 270);
    }

    #[test]
    fn wrap_keeps_its_range() {
        assert_eq!(wrap(360.0, 0.0), 0.0);
        assert_eq!(wrap(-0.5, 0.0), 359.5);
        assert_eq!(wrap(180.0, -180.0), -180.0);
        assert_eq!(wrap(-180.0, -180.0), -180.0);
    }
}
