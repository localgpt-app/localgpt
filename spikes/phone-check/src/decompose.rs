//! Contract 3.3 on the Mac: a sample's `o = [α, β, γ]` and `screen` φ become
//! the camera's pan ψ, tilt θ and roll ρ, exactly as the desktop's take
//! pipeline turns them (the listener prints and judges these).
//!
//! - `R_dev = Rz(α)·Rx(β)·Ry(γ)` (the W3C frame);
//! - `R = C·R_dev·Rz(−φ)` with `C = [[1,0,0],[0,0,1],[0,−1,0]]`;
//! - `f = R·(0,0,−1)`, `θ = asin f_y`, `ψ = atan2(−f_x, −f_z)`;
//! - `M = Rx(−θ)·Ry(−ψ)·R`, `ρ = atan2(M₁₀, M₀₀)`;
//! - near the pole (`|f_y| > 0.999`) ψ keeps the previous sample's value;
//! - ψ is unwrapped: each step's change brought into (−180°, 180°].

use crate::attitude::{Matrix, compose};

fn mul(a: &Matrix, b: &Matrix) -> Matrix {
    let mut m = [[0.0; 3]; 3];
    for (i, row) in m.iter_mut().enumerate() {
        for (j, cell) in row.iter_mut().enumerate() {
            *cell = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    m
}

fn rx(deg: f64) -> Matrix {
    let (s, c) = deg.to_radians().sin_cos();
    [[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]]
}

fn ry(deg: f64) -> Matrix {
    let (s, c) = deg.to_radians().sin_cos();
    [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]]
}

fn rz(deg: f64) -> Matrix {
    let (s, c) = deg.to_radians().sin_cos();
    [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]]
}

/// Earth to world: east → X, up → Y, north → −Z.
const C: Matrix = [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]];

/// The camera's world rotation for one sample.
pub fn world(o: [f64; 3], phi: f64) -> Matrix {
    mul(&mul(&C, &compose(o[0], o[1], o[2])), &rz(-phi))
}

/// ψ (raw, in (−180, 180]), θ and ρ of a world rotation, in degrees. `prev`
/// is the previous raw ψ, kept near the pole.
pub fn angles(r: &Matrix, prev: Option<f64>) -> [f64; 3] {
    let f = [-r[0][2], -r[1][2], -r[2][2]];
    let theta = f[1].clamp(-1.0, 1.0).asin().to_degrees();
    let psi = match prev {
        Some(p) if f[1].abs() > 0.999 => p,
        _ => (-f[0]).atan2(-f[2]).to_degrees(),
    };
    let m = mul(&mul(&rx(-theta), &ry(-psi)), r);
    let rho = m[1][0].atan2(m[0][0]).to_degrees();
    [psi, theta, rho]
}

/// One decomposed sample.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pose {
    /// ψ unwrapped from the first sample of the run.
    pub pan: f64,
    /// ψ as decomposed, in (−180, 180].
    pub raw_pan: f64,
    pub tilt: f64,
    pub roll: f64,
}

/// Decomposes a run of samples, carrying ψ across the pole and its seam.
#[derive(Default)]
pub struct Decomposer {
    prev_raw: Option<f64>,
    pan: f64,
}

impl Decomposer {
    pub fn push(&mut self, o: [f64; 3], phi: f64) -> Pose {
        let [raw, tilt, roll] = angles(&world(o, phi), self.prev_raw);
        self.pan = match self.prev_raw {
            None => raw,
            Some(prev) => {
                let mut step = raw - prev;
                while step > 180.0 {
                    step -= 360.0;
                }
                while step <= -180.0 {
                    step += 360.0;
                }
                self.pan + step
            }
        };
        self.prev_raw = Some(raw);
        Pose {
            pan: self.pan,
            raw_pan: raw,
            tilt,
            roll,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r1(v: f64) -> f64 {
        (v * 10.0).round() / 10.0
    }

    /// Fixture 1, `dolly-pan`: α and β as the contract writes them.
    fn dolly_pan(i: usize) -> [f64; 3] {
        if i < 100 {
            [160.0, 90.0, 0.0]
        } else {
            let k = (i - 100) as f64;
            [r1(160.0 + 0.6 * k), r1(90.0 - 0.1 * k), 0.0]
        }
    }

    #[test]
    fn fixture_1_crosses_the_seam_where_the_contract_says() {
        let mut d = Decomposer::default();
        let mut raw = Vec::new();
        let mut pans = Vec::new();
        for i in 0..201 {
            let p = d.push(dolly_pan(i), 0.0);
            raw.push(p.raw_pan);
            pans.push(p.pan);
        }
        assert!((raw[0] - 160.0).abs() < 1e-9, "starts at {}", raw[0]);
        let want = [178.6, 179.2, 179.8, -179.6, -179.0];
        for (k, w) in want.iter().enumerate() {
            assert_eq!(r1(raw[131 + k]), *w, "i = {}", 131 + k);
        }
        // Unwrapped it runs 160 → 220, so the calibrated pan runs 0 → 60.
        assert!((pans[200] - 220.0).abs() < 1e-6, "ends at {}", pans[200]);
        assert!((pans[200] - pans[0] - 60.0).abs() < 1e-6);
    }

    #[test]
    fn fixture_2_rows_give_the_contracts_pan_tilt_and_roll() {
        // (α, β, γ), φ, then pan, tilt, roll; pan is ψ − ψ₀ with ψ₀ = 0.
        let rows: [([f64; 3], f64, [f64; 3]); 4] = [
            ([0.0, 90.0, 0.0], 0.0, [0.0, 0.0, 0.0]),
            ([90.0, 75.0, -90.0], 0.0, [0.0, 0.0, 15.0]),
            ([120.0, 0.0, -90.0], 90.0, [30.0, 0.0, 0.0]),
            ([300.0, -180.0, 89.9], 90.0, [30.0, 0.1, 0.0]),
        ];
        let mut d = Decomposer::default();
        for (o, phi, want) in rows {
            let p = d.push(o, phi);
            let got = [p.pan, p.tilt, p.roll];
            for k in 0..3 {
                assert!(
                    (r1(got[k]) - want[k]).abs() < 1e-9,
                    "{o:?} φ {phi}: got {got:?}, want {want:?}"
                );
            }
        }
    }

    /// With the wrong landscape sign, the level landscape row rolls ±180.
    #[test]
    fn the_wrong_landscape_sign_gives_roll_180() {
        let [_, _, roll] = angles(&world([120.0, 0.0, -90.0], -90.0), None);
        assert!((roll.abs() - 180.0).abs() < 1e-9, "roll {roll}");
    }

    /// Contract 3.3's signs, as the run sheet's steps 6 to 8 judge them:
    /// tilting the camera up is +θ, turning left is +ψ, the top edge
    /// leaning left (to −X) is +ρ.
    #[test]
    fn the_signs_steps_6_to_8_rely_on() {
        // Level landscape (φ 90), facing north: α 90, β 0, γ −90 (row 3 less 30°).
        let level = angles(&world([90.0, 0.0, -90.0], 90.0), None);
        assert!(level.iter().all(|v| v.abs() < 1e-9), "{level:?}");
        // Camera up 30°: from the world frame, R · Rx(30).
        let r = mul(&world([90.0, 0.0, -90.0], 90.0), &rx(30.0));
        assert!((angles(&r, None)[1] - 30.0).abs() < 1e-9);
        // Turned left 90°: Ry(90) · R.
        let r = mul(&ry(90.0), &world([90.0, 0.0, -90.0], 90.0));
        assert!((angles(&r, None)[0] - 90.0).abs() < 1e-9);
        // Top edge to the left 20°: R · Rz(20).
        let r = mul(&world([90.0, 0.0, -90.0], 90.0), &rz(20.0));
        assert!((angles(&r, None)[2] - 20.0).abs() < 1e-9);
    }
}
