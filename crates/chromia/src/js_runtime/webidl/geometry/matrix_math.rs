//! Pure-Rust 4x4 homogeneous transform matrix math for W3C Geometry Level 1
//! (`DOMMatrixReadOnly` / `DOMMatrix`).
//!
//! Elements are stored in column-major order matching the W3C Geometry spec:
//! `m[col * 4 + row]`, so `m11 = m[0]`, `m12 = m[1]`, `m13 = m[2]`, `m14 = m[3]`,
//! `m21 = m[4]`, ..., `m44 = m[15]`.
//! 2D aliases map to: `a = m11`, `b = m12`, `c = m21`, `d = m22`, `e = m41`, `f = m42`.

use std::f64::consts::PI;

/// Compute `(sin(deg), cos(deg))` with exact quadrant values for multiples of 90°,
/// matching Chrome's `DOMMatrix` / Blink `TransformationMatrix`.
fn deg_sin_cos(deg: f64) -> (f64, f64) {
    if deg.is_finite() {
        let rem = deg.rem_euclid(360.0);
        if rem == 0.0 {
            return (0.0, 1.0);
        }
        if rem == 90.0 {
            return (1.0, 0.0);
        }
        if rem == 180.0 {
            return (0.0, -1.0);
        }
        if rem == 270.0 {
            return (-1.0, 0.0);
        }
    }
    (deg * PI / 180.0).sin_cos()
}

/// 4x4 column-major transform matrix with W3C Geometry `is2D` tracking.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Matrix4 {
    /// Column-major 16 elements: `[m11, m12, m13, m14, m21, ..., m44]`.
    pub m: [f64; 16],
    /// Whether this matrix is currently considered 2D per W3C Geometry §6.
    pub is_2d: bool,
}

impl Default for Matrix4 {
    fn default() -> Self {
        Self::identity()
    }
}

impl Matrix4 {
    /// Identity 2D matrix.
    pub const fn identity() -> Self {
        Self {
            m: [
                1.0, 0.0, 0.0, 0.0, // col 1: m11..m14
                0.0, 1.0, 0.0, 0.0, // col 2: m21..m24
                0.0, 0.0, 1.0, 0.0, // col 3: m31..m34
                0.0, 0.0, 0.0, 1.0, // col 4: m41..m44
            ],
            is_2d: true,
        }
    }

    /// Construct a 2D matrix from `[a, b, c, d, e, f]`.
    pub const fn from_2d(a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> Self {
        Self {
            m: [
                a, b, 0.0, 0.0, // col 1
                c, d, 0.0, 0.0, // col 2
                0.0, 0.0, 1.0, 0.0, // col 3
                e, f, 0.0, 1.0, // col 4
            ],
            is_2d: true,
        }
    }

    /// Construct a 3D matrix from 16 column-major entries (`is_2d = false`).
    pub const fn from_3d(m: [f64; 16]) -> Self {
        Self { m, is_2d: false }
    }

    /// Per W3C Geometry §6.1, returns true iff all 16 entries equal the 4x4 identity
    /// (treating `-0.0 == 0.0`, returning `false` if any entry is `NaN`).
    pub fn is_identity(&self) -> bool {
        let m = &self.m;
        m[0] == 1.0
            && m[1] == 0.0
            && m[2] == 0.0
            && m[3] == 0.0
            && m[4] == 0.0
            && m[5] == 1.0
            && m[6] == 0.0
            && m[7] == 0.0
            && m[8] == 0.0
            && m[9] == 0.0
            && m[10] == 1.0
            && m[11] == 0.0
            && m[12] == 0.0
            && m[13] == 0.0
            && m[14] == 0.0
            && m[15] == 1.0
    }

    /// Set a 3D-only entry; per W3C Geometry §6.3, mutating any off-2D entry
    /// away from its 2D identity value flips `is_2d = false`.
    pub fn set_3d_entry(&mut self, idx: usize, val: f64, identity_val: f64) {
        self.m[idx] = val;
        if val != identity_val {
            self.is_2d = false;
        }
    }

    /// Post-multiply: `self = self * other` (W3C `multiplySelf`).
    pub fn multiply_self(&mut self, other: &Self) {
        let a = &self.m;
        let b = &other.m;
        let mut out = [0.0_f64; 16];
        for col in 0..4 {
            for row in 0..4 {
                let mut sum = 0.0;
                for k in 0..4 {
                    sum += a[k * 4 + row] * b[col * 4 + k];
                }
                out[col * 4 + row] = sum;
            }
        }
        self.m = out;
        self.is_2d = self.is_2d && other.is_2d;
    }

    /// Pre-multiply: `self = other * self` (W3C `preMultiplySelf`).
    pub fn pre_multiply_self(&mut self, other: &Self) {
        let mut res = *other;
        res.multiply_self(self);
        *self = res;
    }

    /// Post-multiply by a translation `(tx, ty, tz)`.
    pub fn translate_self(&mut self, tx: f64, ty: f64, tz: f64) {
        if tz == 0.0 {
            let t = Self::from_2d(1.0, 0.0, 0.0, 1.0, tx, ty);
            self.multiply_self(&t);
        } else {
            let mut t = Self::identity();
            t.m[12] = tx;
            t.m[13] = ty;
            t.m[14] = tz;
            t.is_2d = false;
            self.multiply_self(&t);
        }
    }

    /// Post-multiply by scale `(sx, sy, sz)` around origin `(ox, oy, oz)`.
    pub fn scale_self(&mut self, sx: f64, sy: f64, sz: f64, ox: f64, oy: f64, oz: f64) {
        let has_origin = ox != 0.0 || oy != 0.0 || oz != 0.0;
        if has_origin {
            self.translate_self(ox, oy, oz);
        }
        if sz == 1.0 && oz == 0.0 {
            let s = Self::from_2d(sx, 0.0, 0.0, sy, 0.0, 0.0);
            self.multiply_self(&s);
        } else {
            let mut s = Self::identity();
            s.m[0] = sx;
            s.m[5] = sy;
            s.m[10] = sz;
            s.is_2d = false;
            self.multiply_self(&s);
        }
        if has_origin {
            self.translate_self(-ox, -oy, -oz);
        }
    }

    /// Post-multiply by rotation about axis `(x, y, z)` by `angle_deg` degrees.
    pub fn rotate_axis_angle_self(&mut self, x: f64, y: f64, z: f64, angle_deg: f64) {
        let len = (x * x + y * y + z * z).sqrt();
        if len == 0.0 {
            return;
        }
        let (nx, ny, nz) = (x / len, y / len, z / len);

        if nx == 0.0 && ny == 0.0 {
            let eff_deg = if nz < 0.0 { -angle_deg } else { angle_deg };
            let (s, c) = deg_sin_cos(eff_deg);
            let rot = Self::from_2d(c, s, -s, c, 0.0, 0.0);
            self.multiply_self(&rot);
            return;
        }

        let (s, c) = deg_sin_cos(angle_deg);
        let one_minus_c = 1.0 - c;
        let mut rot = Self::identity();
        rot.is_2d = false;
        rot.m[0] = 1.0 - (ny * ny + nz * nz) * one_minus_c;
        rot.m[1] = nx * ny * one_minus_c + nz * s;
        rot.m[2] = nx * nz * one_minus_c - ny * s;
        rot.m[4] = nx * ny * one_minus_c - nz * s;
        rot.m[5] = 1.0 - (nx * nx + nz * nz) * one_minus_c;
        rot.m[6] = ny * nz * one_minus_c + nx * s;
        rot.m[8] = nx * nz * one_minus_c + ny * s;
        rot.m[9] = ny * nz * one_minus_c - nx * s;
        rot.m[10] = 1.0 - (nx * nx + ny * ny) * one_minus_c;
        self.multiply_self(&rot);
    }

    /// Post-multiply by Euler rotation (`rot_x`, `rot_y`, `rot_z` in degrees).
    /// Per W3C Geometry §6.3: if only `rot_x` is provided, rotate around Z.
    pub fn rotate_self(&mut self, rot_x: f64, rot_y: Option<f64>, rot_z: Option<f64>) {
        let (rx, ry, rz) = match (rot_y, rot_z) {
            (None, None) => (0.0, 0.0, rot_x),
            (Some(y), None) => (rot_x, y, 0.0),
            (y, Some(z)) => (rot_x, y.unwrap_or(0.0), z),
        };
        if rz != 0.0 {
            self.rotate_axis_angle_self(0.0, 0.0, 1.0, rz);
        }
        if ry != 0.0 {
            self.rotate_axis_angle_self(0.0, 1.0, 0.0, ry);
        }
        if rx != 0.0 {
            self.rotate_axis_angle_self(1.0, 0.0, 0.0, rx);
        }
    }

    /// Post-multiply by 2D rotation from vector `(x, y)` (`atan2(y, x)` in degrees).
    pub fn rotate_from_vector_self(&mut self, x: f64, y: f64) {
        if x == 0.0 && y == 0.0 {
            return;
        }
        let deg = y.atan2(x) * 180.0 / PI;
        self.rotate_axis_angle_self(0.0, 0.0, 1.0, deg);
    }

    /// Post-multiply by X skew (`sx` in degrees).
    pub fn skew_x_self(&mut self, sx: f64) {
        let t = (sx * PI / 180.0).tan();
        let sk = Self::from_2d(1.0, 0.0, t, 1.0, 0.0, 0.0);
        self.multiply_self(&sk);
    }

    /// Post-multiply by Y skew (`sy` in degrees).
    pub fn skew_y_self(&mut self, sy: f64) {
        let t = (sy * PI / 180.0).tan();
        let sk = Self::from_2d(1.0, t, 0.0, 1.0, 0.0, 0.0);
        self.multiply_self(&sk);
    }

    /// Post-multiply by X flip (`scale(-1, 1)`).
    pub fn flip_x(&self) -> Self {
        let mut out = *self;
        let fx = Self::from_2d(-1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
        out.multiply_self(&fx);
        out
    }

    /// Post-multiply by Y flip (`scale(1, -1)`).
    pub fn flip_y(&self) -> Self {
        let mut out = *self;
        let fy = Self::from_2d(1.0, 0.0, 0.0, -1.0, 0.0, 0.0);
        out.multiply_self(&fy);
        out
    }

    /// Invert `self` in place. Per W3C Geometry §6.3, if non-invertible, fills
    /// all 16 elements with `NaN` and sets `is_2d = false`.
    pub fn invert_self(&mut self) {
        if self.is_2d {
            let (a, b, c, d, e, f) = (
                self.m[0], self.m[1], self.m[4], self.m[5], self.m[12], self.m[13],
            );
            let det = a * d - b * c;
            if det == 0.0 || !det.is_finite() {
                self.m = [f64::NAN; 16];
                self.is_2d = false;
                return;
            }
            let inv = 1.0 / det;
            *self = Self::from_2d(
                d * inv,
                -b * inv,
                -c * inv,
                a * inv,
                (c * f - d * e) * inv,
                (b * e - a * f) * inv,
            );
            return;
        }

        let m = &self.m;
        let mut inv = [0.0_f64; 16];

        inv[0] = m[5] * m[10] * m[15] - m[5] * m[11] * m[14] - m[9] * m[6] * m[15]
            + m[9] * m[7] * m[14]
            + m[13] * m[6] * m[11]
            - m[13] * m[7] * m[10];
        inv[4] = -m[4] * m[10] * m[15] + m[4] * m[11] * m[14] + m[8] * m[6] * m[15]
            - m[8] * m[7] * m[14]
            - m[12] * m[6] * m[11]
            + m[12] * m[7] * m[10];
        inv[8] = m[4] * m[9] * m[15] - m[4] * m[11] * m[13] - m[8] * m[5] * m[15]
            + m[8] * m[7] * m[13]
            + m[12] * m[5] * m[11]
            - m[12] * m[7] * m[9];
        inv[12] = -m[4] * m[9] * m[14] + m[4] * m[10] * m[13] + m[8] * m[5] * m[14]
            - m[8] * m[6] * m[13]
            - m[12] * m[5] * m[10]
            + m[12] * m[6] * m[9];

        inv[1] = -m[1] * m[10] * m[15] + m[1] * m[11] * m[14] + m[9] * m[2] * m[15]
            - m[9] * m[3] * m[14]
            - m[13] * m[2] * m[11]
            + m[13] * m[3] * m[10];
        inv[5] = m[0] * m[10] * m[15] - m[0] * m[11] * m[14] - m[8] * m[2] * m[15]
            + m[8] * m[3] * m[14]
            + m[12] * m[2] * m[11]
            - m[12] * m[3] * m[10];
        inv[9] = -m[0] * m[9] * m[15] + m[0] * m[11] * m[13] + m[8] * m[1] * m[15]
            - m[8] * m[3] * m[13]
            - m[12] * m[1] * m[11]
            + m[12] * m[3] * m[9];
        inv[13] = m[0] * m[9] * m[14] - m[0] * m[10] * m[13] - m[8] * m[1] * m[14]
            + m[8] * m[2] * m[13]
            + m[12] * m[1] * m[10]
            - m[12] * m[2] * m[9];

        inv[2] = m[1] * m[6] * m[15] - m[1] * m[7] * m[14] - m[5] * m[2] * m[15]
            + m[5] * m[3] * m[14]
            + m[13] * m[2] * m[7]
            - m[13] * m[3] * m[6];
        inv[6] = -m[0] * m[6] * m[15] + m[0] * m[7] * m[14] + m[4] * m[2] * m[15]
            - m[4] * m[3] * m[14]
            - m[12] * m[2] * m[7]
            + m[12] * m[3] * m[6];
        inv[10] = m[0] * m[5] * m[15] - m[0] * m[7] * m[13] - m[4] * m[1] * m[15]
            + m[4] * m[3] * m[13]
            + m[12] * m[1] * m[7]
            - m[12] * m[3] * m[5];
        inv[14] = -m[0] * m[5] * m[14] + m[0] * m[6] * m[13] + m[4] * m[1] * m[14]
            - m[4] * m[2] * m[13]
            - m[12] * m[1] * m[6]
            + m[12] * m[2] * m[5];

        inv[3] = -m[1] * m[6] * m[11] + m[1] * m[7] * m[10] + m[5] * m[2] * m[11]
            - m[5] * m[3] * m[10]
            - m[9] * m[2] * m[7]
            + m[9] * m[3] * m[6];
        inv[7] = m[0] * m[6] * m[11] - m[0] * m[7] * m[10] - m[4] * m[2] * m[11]
            + m[4] * m[3] * m[10]
            + m[8] * m[2] * m[7]
            - m[8] * m[3] * m[6];
        inv[11] = -m[0] * m[5] * m[11] + m[0] * m[7] * m[9] + m[4] * m[1] * m[11]
            - m[4] * m[3] * m[9]
            - m[8] * m[1] * m[7]
            + m[8] * m[3] * m[5];
        inv[15] = m[0] * m[5] * m[10] - m[0] * m[6] * m[9] - m[4] * m[1] * m[10]
            + m[4] * m[2] * m[9]
            + m[8] * m[1] * m[6]
            - m[8] * m[2] * m[5];

        let det = m[0] * inv[0] + m[1] * inv[4] + m[2] * inv[8] + m[3] * inv[12];
        if det == 0.0 || !det.is_finite() {
            self.m = [f64::NAN; 16];
            self.is_2d = false;
            return;
        }
        let inv_det = 1.0 / det;
        for v in &mut inv {
            *v *= inv_det;
        }
        self.m = inv;
    }

    /// Transform a homogeneous 4D point `(x, y, z, w)`.
    pub fn transform_point(&self, x: f64, y: f64, z: f64, w: f64) -> (f64, f64, f64, f64) {
        let m = &self.m;
        (
            m[0] * x + m[4] * y + m[8] * z + m[12] * w,
            m[1] * x + m[5] * y + m[9] * z + m[13] * w,
            m[2] * x + m[6] * y + m[10] * z + m[14] * w,
            m[3] * x + m[7] * y + m[11] * z + m[15] * w,
        )
    }

    /// Serialize per W3C Geometry §6.4 `DOMMatrixReadOnly.prototype.toString`.
    /// Returns `Err` if any component is non-finite (caller throws `InvalidStateError`).
    pub fn to_css_string(&self) -> Result<String, &'static str> {
        let vals: &[f64] = if self.is_2d {
            &[
                self.m[0], self.m[1], self.m[4], self.m[5], self.m[12], self.m[13],
            ]
        } else {
            &self.m
        };
        if vals.iter().any(|v| !v.is_finite()) {
            return Err("DOMMatrix cannot be serialized with non-finite values");
        }
        let fmt_num = |v: f64| -> String {
            let clean = if v == 0.0 { 0.0 } else { v };
            format!("{clean}")
        };
        let body = vals
            .iter()
            .map(|&v| fmt_num(v))
            .collect::<Vec<_>>()
            .join(", ");
        if self.is_2d {
            Ok(format!("matrix({body})"))
        } else {
            Ok(format!("matrix3d({body})"))
        }
    }
}
