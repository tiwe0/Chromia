//! Pure-Rust W3C SVG 2 §9.3.9 path data (`d`) parser for `Path2D(svgPath)`.
//!
//! Translates all 20 SVG path commands (`M/m`, `L/l`, `H/h`, `V/v`, `C/c`,
//! `S/s`, `Q/q`, `T/t`, `A/a`, `Z/z`) into [`crate::canvas::Path2D`] commands.
//! Per HTML §4.12.5.1.14 / Blink `BuildPathFromString`, malformed SVG path
//! strings never panic or throw; any syntax error yields an empty `Path2D`.

use super::path::Path2D;
use std::f64::consts::TAU;

struct SvgCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> SvgCursor<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0C) {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn skip_wsp_comma(&mut self) {
        self.skip_ws();
        if self.peek() == Some(b',') {
            self.pos += 1;
            self.skip_ws();
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn next_command(&mut self) -> Option<u8> {
        self.skip_ws();
        let b = self.peek()?;
        if b.is_ascii_alphabetic() {
            self.pos += 1;
            Some(b)
        } else {
            None
        }
    }

    fn has_number_ahead(&self) -> bool {
        let mut p = self.pos;
        while let Some(&b) = self.bytes.get(p) {
            if matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0C) {
                p += 1;
            } else {
                break;
            }
        }
        if self.bytes.get(p) == Some(&b',') {
            p += 1;
            while let Some(&b) = self.bytes.get(p) {
                if matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0C) {
                    p += 1;
                } else {
                    break;
                }
            }
        }
        matches!(self.bytes.get(p), Some(b'0'..=b'9' | b'+' | b'-' | b'.'))
    }

    fn parse_flag(&mut self, first: bool) -> Option<bool> {
        if first {
            self.skip_ws();
        } else {
            self.skip_wsp_comma();
        }
        match self.peek()? {
            b'0' => {
                self.pos += 1;
                Some(false)
            }
            b'1' => {
                self.pos += 1;
                Some(true)
            }
            _ => None,
        }
    }

    fn parse_number(&mut self, first: bool) -> Option<f64> {
        if first {
            self.skip_ws();
        } else {
            self.skip_wsp_comma();
        }
        let start = self.pos;
        if matches!(self.peek(), Some(b'+' | b'-')) {
            self.pos += 1;
        }
        let mut has_digits = false;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            has_digits = true;
            self.pos += 1;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                has_digits = true;
                self.pos += 1;
            }
        }
        if !has_digits {
            return None;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            let exp_start = self.pos;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let mut has_exp_digits = false;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                has_exp_digits = true;
                self.pos += 1;
            }
            if !has_exp_digits {
                self.pos = exp_start;
            }
        }
        let slice = std::str::from_utf8(&self.bytes[start..self.pos]).ok()?;
        let val: f64 = slice.parse().ok()?;
        val.is_finite().then_some(val)
    }
}

/// Parse an SVG path data string `d` into a [`Path2D`].
pub(super) fn parse_svg_path(d: &str) -> Path2D {
    let mut cur = SvgCursor::new(d);
    let mut path = Path2D::new();
    let (mut cx, mut cy) = (0.0_f64, 0.0_f64);
    let (mut sx, mut sy) = (0.0_f64, 0.0_f64);
    let mut last_cubic_cp: Option<(f64, f64)> = None;
    let mut last_quad_cp: Option<(f64, f64)> = None;
    let mut has_initial_move = false;

    loop {
        cur.skip_ws();
        if cur.is_eof() {
            return path;
        }
        let Some(cmd) = cur.next_command() else {
            return Path2D::new();
        };
        if !has_initial_move && !matches!(cmd, b'M' | b'm') {
            return Path2D::new();
        }
        if matches!(cmd, b'Z' | b'z') {
            path.close_path();
            cx = sx;
            cy = sy;
            last_cubic_cp = None;
            last_quad_cp = None;
            continue;
        }

        let mut active = cmd;
        let mut first_in_cmd = true;
        loop {
            match active {
                b'M' | b'm' => {
                    let Some(x) = cur.parse_number(first_in_cmd) else {
                        return Path2D::new();
                    };
                    let Some(y) = cur.parse_number(false) else {
                        return Path2D::new();
                    };
                    let (nx, ny) = if active == b'm' && has_initial_move {
                        (cx + x, cy + y)
                    } else {
                        (x, y)
                    };
                    path.move_to(nx as f32, ny as f32);
                    cx = nx;
                    cy = ny;
                    sx = nx;
                    sy = ny;
                    has_initial_move = true;
                    last_cubic_cp = None;
                    last_quad_cp = None;
                    active = if active == b'm' { b'l' } else { b'L' };
                }
                b'L' | b'l' => {
                    let Some(x) = cur.parse_number(first_in_cmd) else {
                        return Path2D::new();
                    };
                    let Some(y) = cur.parse_number(false) else {
                        return Path2D::new();
                    };
                    let (nx, ny) = if active == b'l' {
                        (cx + x, cy + y)
                    } else {
                        (x, y)
                    };
                    path.line_to(nx as f32, ny as f32);
                    cx = nx;
                    cy = ny;
                    last_cubic_cp = None;
                    last_quad_cp = None;
                }
                b'H' | b'h' => {
                    let Some(x) = cur.parse_number(first_in_cmd) else {
                        return Path2D::new();
                    };
                    cx = if active == b'h' { cx + x } else { x };
                    path.line_to(cx as f32, cy as f32);
                    last_cubic_cp = None;
                    last_quad_cp = None;
                }
                b'V' | b'v' => {
                    let Some(y) = cur.parse_number(first_in_cmd) else {
                        return Path2D::new();
                    };
                    cy = if active == b'v' { cy + y } else { y };
                    path.line_to(cx as f32, cy as f32);
                    last_cubic_cp = None;
                    last_quad_cp = None;
                }
                b'C' | b'c' => {
                    let Some(x1) = cur.parse_number(first_in_cmd) else {
                        return Path2D::new();
                    };
                    let Some(y1) = cur.parse_number(false) else {
                        return Path2D::new();
                    };
                    let Some(x2) = cur.parse_number(false) else {
                        return Path2D::new();
                    };
                    let Some(y2) = cur.parse_number(false) else {
                        return Path2D::new();
                    };
                    let Some(x) = cur.parse_number(false) else {
                        return Path2D::new();
                    };
                    let Some(y) = cur.parse_number(false) else {
                        return Path2D::new();
                    };
                    let (ax1, ay1, ax2, ay2, ax, ay) = if active == b'c' {
                        (cx + x1, cy + y1, cx + x2, cy + y2, cx + x, cy + y)
                    } else {
                        (x1, y1, x2, y2, x, y)
                    };
                    path.bezier_curve_to(
                        ax1 as f32, ay1 as f32, ax2 as f32, ay2 as f32, ax as f32, ay as f32,
                    );
                    last_cubic_cp = Some((ax2, ay2));
                    last_quad_cp = None;
                    cx = ax;
                    cy = ay;
                }
                b'S' | b's' => {
                    let Some(x2) = cur.parse_number(first_in_cmd) else {
                        return Path2D::new();
                    };
                    let Some(y2) = cur.parse_number(false) else {
                        return Path2D::new();
                    };
                    let Some(x) = cur.parse_number(false) else {
                        return Path2D::new();
                    };
                    let Some(y) = cur.parse_number(false) else {
                        return Path2D::new();
                    };
                    let (ax1, ay1) = match last_cubic_cp {
                        Some((px, py)) => (2.0 * cx - px, 2.0 * cy - py),
                        None => (cx, cy),
                    };
                    let (ax2, ay2, ax, ay) = if active == b's' {
                        (cx + x2, cy + y2, cx + x, cy + y)
                    } else {
                        (x2, y2, x, y)
                    };
                    path.bezier_curve_to(
                        ax1 as f32, ay1 as f32, ax2 as f32, ay2 as f32, ax as f32, ay as f32,
                    );
                    last_cubic_cp = Some((ax2, ay2));
                    last_quad_cp = None;
                    cx = ax;
                    cy = ay;
                }
                b'Q' | b'q' => {
                    let Some(x1) = cur.parse_number(first_in_cmd) else {
                        return Path2D::new();
                    };
                    let Some(y1) = cur.parse_number(false) else {
                        return Path2D::new();
                    };
                    let Some(x) = cur.parse_number(false) else {
                        return Path2D::new();
                    };
                    let Some(y) = cur.parse_number(false) else {
                        return Path2D::new();
                    };
                    let (ax1, ay1, ax, ay) = if active == b'q' {
                        (cx + x1, cy + y1, cx + x, cy + y)
                    } else {
                        (x1, y1, x, y)
                    };
                    path.quadratic_curve_to(ax1 as f32, ay1 as f32, ax as f32, ay as f32);
                    last_quad_cp = Some((ax1, ay1));
                    last_cubic_cp = None;
                    cx = ax;
                    cy = ay;
                }
                b'T' | b't' => {
                    let Some(x) = cur.parse_number(first_in_cmd) else {
                        return Path2D::new();
                    };
                    let Some(y) = cur.parse_number(false) else {
                        return Path2D::new();
                    };
                    let (ax1, ay1) = match last_quad_cp {
                        Some((px, py)) => (2.0 * cx - px, 2.0 * cy - py),
                        None => (cx, cy),
                    };
                    let (ax, ay) = if active == b't' {
                        (cx + x, cy + y)
                    } else {
                        (x, y)
                    };
                    path.quadratic_curve_to(ax1 as f32, ay1 as f32, ax as f32, ay as f32);
                    last_quad_cp = Some((ax1, ay1));
                    last_cubic_cp = None;
                    cx = ax;
                    cy = ay;
                }
                b'A' | b'a' => {
                    let Some(rx) = cur.parse_number(first_in_cmd) else {
                        return Path2D::new();
                    };
                    let Some(ry) = cur.parse_number(false) else {
                        return Path2D::new();
                    };
                    let Some(rot_deg) = cur.parse_number(false) else {
                        return Path2D::new();
                    };
                    let Some(large_arc) = cur.parse_flag(false) else {
                        return Path2D::new();
                    };
                    let Some(sweep) = cur.parse_flag(false) else {
                        return Path2D::new();
                    };
                    let Some(x) = cur.parse_number(false) else {
                        return Path2D::new();
                    };
                    let Some(y) = cur.parse_number(false) else {
                        return Path2D::new();
                    };
                    let (ax, ay) = if active == b'a' {
                        (cx + x, cy + y)
                    } else {
                        (x, y)
                    };
                    append_svg_arc(
                        &mut path,
                        (cx, cy),
                        (ax, ay),
                        (rx, ry),
                        rot_deg,
                        large_arc,
                        sweep,
                    );
                    cx = ax;
                    cy = ay;
                    last_cubic_cp = None;
                    last_quad_cp = None;
                }
                _ => return Path2D::new(),
            }
            first_in_cmd = false;
            if !cur.has_number_ahead() {
                break;
            }
        }
    }
}

/// Convert an SVG endpoint-parameterized arc into a center-parameterized
/// [`Path2D::ellipse`] command per W3C SVG 2 Appendix B.2.4.
fn append_svg_arc(
    path: &mut Path2D,
    p1: (f64, f64),
    p2: (f64, f64),
    radii: (f64, f64),
    rot_deg: f64,
    large_arc: bool,
    sweep: bool,
) {
    let (x1, y1) = p1;
    let (x2, y2) = p2;
    if (x1 - x2).abs() < 1e-12 && (y1 - y2).abs() < 1e-12 {
        return;
    }
    let mut rx = radii.0.abs();
    let mut ry = radii.1.abs();
    if rx == 0.0 || ry == 0.0 {
        path.line_to(x2 as f32, y2 as f32);
        return;
    }

    let phi = rot_deg.to_radians();
    let (sin_phi, cos_phi) = phi.sin_cos();
    let dx2 = (x1 - x2) * 0.5;
    let dy2 = (y1 - y2) * 0.5;
    let x1p = cos_phi * dx2 + sin_phi * dy2;
    let y1p = -sin_phi * dx2 + cos_phi * dy2;

    let mut rx_sq = rx * rx;
    let mut ry_sq = ry * ry;
    let x1p_sq = x1p * x1p;
    let y1p_sq = y1p * y1p;

    let lambda = x1p_sq / rx_sq + y1p_sq / ry_sq;
    if lambda > 1.0 {
        let scale = lambda.sqrt();
        rx *= scale;
        ry *= scale;
        rx_sq = rx * rx;
        ry_sq = ry * ry;
    }

    let num = (rx_sq * ry_sq - rx_sq * y1p_sq - ry_sq * x1p_sq).max(0.0);
    let den = rx_sq * y1p_sq + ry_sq * x1p_sq;
    if den == 0.0 {
        path.line_to(x2 as f32, y2 as f32);
        return;
    }
    let sign = if large_arc == sweep { -1.0 } else { 1.0 };
    let coef = sign * (num / den).sqrt();
    let cxp = coef * (rx * y1p / ry);
    let cyp = coef * -(ry * x1p / rx);

    let cx = cos_phi * cxp - sin_phi * cyp + (x1 + x2) * 0.5;
    let cy = sin_phi * cxp + cos_phi * cyp + (y1 + y2) * 0.5;

    let vec_angle = |ux: f64, uy: f64, vx: f64, vy: f64| -> f64 {
        let dot = ux * vx + uy * vy;
        let len = ((ux * ux + uy * uy) * (vx * vx + vy * vy)).sqrt();
        let cos_a = if len > 0.0 {
            (dot / len).clamp(-1.0, 1.0)
        } else {
            1.0
        };
        let a = cos_a.acos();
        if ux * vy - uy * vx < 0.0 {
            -a
        } else {
            a
        }
    };

    let ux = (x1p - cxp) / rx;
    let uy = (y1p - cyp) / ry;
    let vx = (-x1p - cxp) / rx;
    let vy = (-y1p - cyp) / ry;

    let start_angle = vec_angle(1.0, 0.0, ux, uy);
    let mut delta = vec_angle(ux, uy, vx, vy);
    if !sweep && delta > 0.0 {
        delta -= TAU;
    } else if sweep && delta < 0.0 {
        delta += TAU;
    }
    let end_angle = start_angle + delta;
    let ccw = !sweep;
    // Ensure angles are finite before pushing to Path2D
    if [cx, cy, rx, ry, phi, start_angle, end_angle]
        .iter()
        .all(|v| v.is_finite())
    {
        path.ellipse(
            cx as f32,
            cy as f32,
            rx as f32,
            ry as f32,
            phi as f32,
            start_angle as f32,
            end_angle as f32,
            ccw,
        );
    }
}
