//! A Path2D that accumulates drawing commands, then converts to `skia_safe::Path`.
//!
//! Kept as a command queue rather than mutating a Skia path directly so that
//! `Path2D` remains cheaply cloneable (JS `new Path2D(other)`) and so tests can
//! inspect the command list without depending on Skia.

use skia_safe::{Matrix as SkMatrix, Path as SkPath, PathBuilder as SkPathBuilder, Rect as SkRect};

/// Upper bound on total accumulated commands in a single `Path2D` (prevents
/// exponential memory DoS from `p.addPath(p)` loops).
const MAX_PATH_COMMANDS: usize = 250_000;
/// Maximum nesting depth for transformed sub-paths.
const MAX_SUBPATH_DEPTH: usize = 64;

#[derive(Debug, Clone, Default)]
pub struct Path2D {
    commands: Vec<PathCommand>,
}

#[derive(Debug, Clone)]
enum PathCommand {
    MoveTo(f32, f32),
    LineTo(f32, f32),
    BezierCurveTo(f32, f32, f32, f32, f32, f32),
    QuadraticCurveTo(f32, f32, f32, f32),
    Arc(f32, f32, f32, f32, f32, bool),
    /// Canvas `arcTo(x1, y1, x2, y2, radius)` — tangent arc between
    /// the current point and (x2, y2) via control point (x1, y1).
    ArcTo(f32, f32, f32, f32, f32),
    /// Canvas `ellipse(x, y, rx, ry, rotation, startAngle, endAngle, ccw)`.
    Ellipse(f32, f32, f32, f32, f32, f32, f32, bool),
    Rect(f32, f32, f32, f32),
    /// A nested sub-path appended with an affine 2D transform `[a, b, c, d, e, f]`.
    SubPath {
        commands: Vec<PathCommand>,
        matrix: [f32; 6],
    },
    ClosePath,
}

impl Path2D {
    pub fn new() -> Self {
        Self::default()
    }

    /// Construct a `Path2D` from an SVG path data string (W3C SVG 2 §9.3.9).
    pub fn from_svg(d: &str) -> Self {
        super::svg_path::parse_svg_path(d)
    }

    /// Append another `Path2D` with an optional 2D affine transform `[a, b, c, d, e, f]`.
    pub fn add_path(&mut self, other: &Path2D, transform: Option<[f32; 6]>) {
        if other.commands.is_empty() {
            return;
        }
        let cur_total = count_commands(&self.commands, 0);
        let add_total = count_commands(&other.commands, 0);
        if cur_total.saturating_add(add_total) > MAX_PATH_COMMANDS {
            return;
        }
        match transform {
            None | Some([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]) => {
                self.commands.extend(other.commands.iter().cloned());
            }
            Some(matrix) => {
                self.commands.push(PathCommand::SubPath {
                    commands: other.commands.clone(),
                    matrix,
                });
            }
        }
    }

    /// Append a rounded rectangle per HTML §4.12.5.1.14 (`CanvasPath.roundRect`).
    pub fn round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, radii: [(f32, f32); 4]) {
        let (mut rx, mut ry, mut rw, mut rh) = (x, y, w, h);
        let [mut tl, mut tr, mut br, mut bl] = radii;
        if rw < 0.0 {
            rx += rw;
            rw = -rw;
            std::mem::swap(&mut tl, &mut tr);
            std::mem::swap(&mut bl, &mut br);
        }
        if rh < 0.0 {
            ry += rh;
            rh = -rh;
            std::mem::swap(&mut tl, &mut bl);
            std::mem::swap(&mut tr, &mut br);
        }
        let mut scale = 1.0_f32;
        for (sum, limit) in [
            (tl.0 + tr.0, rw),
            (bl.0 + br.0, rw),
            (tl.1 + bl.1, rh),
            (tr.1 + br.1, rh),
        ] {
            if sum > limit && sum > 0.0 {
                scale = scale.min(limit / sum);
            }
        }
        if scale < 1.0 {
            for c in [&mut tl, &mut tr, &mut br, &mut bl] {
                c.0 *= scale;
                c.1 *= scale;
            }
        }
        let half_pi = std::f32::consts::FRAC_PI_2;
        let pi = std::f32::consts::PI;
        self.move_to(rx + tl.0, ry);
        self.line_to(rx + rw - tr.0, ry);
        if tr.0 > 0.0 && tr.1 > 0.0 {
            self.ellipse(
                rx + rw - tr.0,
                ry + tr.1,
                tr.0,
                tr.1,
                0.0,
                -half_pi,
                0.0,
                false,
            );
        }
        self.line_to(rx + rw, ry + rh - br.1);
        if br.0 > 0.0 && br.1 > 0.0 {
            self.ellipse(
                rx + rw - br.0,
                ry + rh - br.1,
                br.0,
                br.1,
                0.0,
                0.0,
                half_pi,
                false,
            );
        }
        self.line_to(rx + bl.0, ry + rh);
        if bl.0 > 0.0 && bl.1 > 0.0 {
            self.ellipse(
                rx + bl.0,
                ry + rh - bl.1,
                bl.0,
                bl.1,
                0.0,
                half_pi,
                pi,
                false,
            );
        }
        self.line_to(rx, ry + tl.1);
        if tl.0 > 0.0 && tl.1 > 0.0 {
            self.ellipse(rx + tl.0, ry + tl.1, tl.0, tl.1, 0.0, pi, 1.5 * pi, false);
        }
        self.close_path();
    }

    /// Number of top-level commands accumulated in this path.
    pub fn command_count(&self) -> usize {
        self.commands.len()
    }

    pub fn move_to(&mut self, x: f32, y: f32) {
        self.commands.push(PathCommand::MoveTo(x, y));
    }

    pub fn line_to(&mut self, x: f32, y: f32) {
        self.commands.push(PathCommand::LineTo(x, y));
    }

    pub fn bezier_curve_to(&mut self, cp1x: f32, cp1y: f32, cp2x: f32, cp2y: f32, x: f32, y: f32) {
        self.commands
            .push(PathCommand::BezierCurveTo(cp1x, cp1y, cp2x, cp2y, x, y));
    }

    pub fn quadratic_curve_to(&mut self, cpx: f32, cpy: f32, x: f32, y: f32) {
        self.commands
            .push(PathCommand::QuadraticCurveTo(cpx, cpy, x, y));
    }

    pub fn arc(
        &mut self,
        x: f32,
        y: f32,
        radius: f32,
        start_angle: f32,
        end_angle: f32,
        counter_clockwise: bool,
    ) {
        self.commands.push(PathCommand::Arc(
            x,
            y,
            radius,
            start_angle,
            end_angle,
            counter_clockwise,
        ));
    }

    pub fn arc_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, radius: f32) {
        self.commands
            .push(PathCommand::ArcTo(x1, y1, x2, y2, radius));
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "path builder takes many coordinate args; struct-wrapping adds churn without clarity"
    )]
    pub fn ellipse(
        &mut self,
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        rotation: f32,
        start_angle: f32,
        end_angle: f32,
        counter_clockwise: bool,
    ) {
        self.commands.push(PathCommand::Ellipse(
            cx,
            cy,
            rx,
            ry,
            rotation,
            start_angle,
            end_angle,
            counter_clockwise,
        ));
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.commands.push(PathCommand::Rect(x, y, w, h));
    }

    pub fn close_path(&mut self) {
        self.commands.push(PathCommand::ClosePath);
    }

    pub fn clear(&mut self) {
        self.commands.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    /// Build a `skia_safe::Path` from the accumulated commands.
    /// Returns `None` if the command list is empty.
    pub fn to_skia_path(&self) -> Option<SkPath> {
        build_skia_path(&self.commands, 0)
    }
}

fn count_commands(commands: &[PathCommand], depth: usize) -> usize {
    if depth > MAX_SUBPATH_DEPTH {
        return MAX_PATH_COMMANDS;
    }
    let mut total = 0usize;
    for cmd in commands {
        total = total.saturating_add(match cmd {
            PathCommand::SubPath { commands: sub, .. } => count_commands(sub, depth + 1),
            _ => 1,
        });
        if total >= MAX_PATH_COMMANDS {
            return MAX_PATH_COMMANDS;
        }
    }
    total
}

fn build_skia_path(commands: &[PathCommand], depth: usize) -> Option<SkPath> {
    if commands.is_empty() || depth > MAX_SUBPATH_DEPTH {
        return None;
    }

    let mut builder = SkPathBuilder::new();
    for cmd in commands {
        match cmd {
            PathCommand::MoveTo(x, y) => {
                builder.move_to((*x, *y));
            }
            PathCommand::LineTo(x, y) => {
                builder.line_to((*x, *y));
            }
            PathCommand::BezierCurveTo(cp1x, cp1y, cp2x, cp2y, x, y) => {
                builder.cubic_to((*cp1x, *cp1y), (*cp2x, *cp2y), (*x, *y));
            }
            PathCommand::QuadraticCurveTo(cpx, cpy, x, y) => {
                builder.quad_to((*cpx, *cpy), (*x, *y));
            }
            PathCommand::Arc(cx, cy, r, start, end, ccw) => {
                append_arc(&mut builder, *cx, *cy, *r, *start, *end, *ccw);
            }
            PathCommand::ArcTo(x1, y1, x2, y2, r) => {
                builder.arc_to_tangent((*x1, *y1), (*x2, *y2), *r);
            }
            PathCommand::Ellipse(cx, cy, rx, ry, rot, start, end, ccw) => {
                append_ellipse(&mut builder, *cx, *cy, *rx, *ry, *rot, *start, *end, *ccw);
            }
            PathCommand::Rect(x, y, w, h) => {
                builder.add_rect(SkRect::from_xywh(*x, *y, *w, *h), None, None);
            }
            PathCommand::SubPath {
                commands: sub,
                matrix: [a, b, c, d, e, f],
            } => {
                if let Some(sub_path) = build_skia_path(sub, depth + 1) {
                    let mut sk_mat = SkMatrix::new_identity();
                    sk_mat.set_9(&[*a, *c, *e, *b, *d, *f, 0.0, 0.0, 1.0]);
                    builder.add_path_with_transform(&sub_path, &sk_mat, None);
                }
            }
            PathCommand::ClosePath => {
                builder.close();
            }
        }
    }
    Some(builder.detach())
}

/// Append a circular arc to the path builder.
///
/// Canvas 2D's `arc(x, y, r, start, end, counterclockwise)` specifies angles
/// in radians measured clockwise from the positive x axis (y axis points
/// down in canvas space). Skia's `arc_to(oval, start, sweep, forceMoveTo)`
/// takes degrees, where positive sweep is also clockwise — so we just
/// convert and compute the sweep with the wrap-around semantics the HTML
/// spec requires.
fn append_arc(
    builder: &mut SkPathBuilder,
    cx: f32,
    cy: f32,
    r: f32,
    start: f32,
    end: f32,
    ccw: bool,
) {
    let oval = SkRect::from_ltrb(cx - r, cy - r, cx + r, cy + r);
    let tau = std::f32::consts::TAU;

    // Normalise start/end into a canonical sweep per the HTML Canvas spec.
    let start_deg = start.to_degrees();
    let mut sweep = end - start;
    if !ccw {
        // Clockwise: sweep must be positive and at most 2π.
        while sweep < 0.0 {
            sweep += tau;
        }
        if sweep > tau {
            sweep = tau;
        }
    } else {
        // Counter-clockwise: sweep must be negative.
        while sweep > 0.0 {
            sweep -= tau;
        }
        if sweep < -tau {
            sweep = -tau;
        }
    }
    let sweep_deg = sweep.to_degrees();

    // `false` force_move_to = continue the current contour from the implicit
    // start of the arc, matching Canvas 2D's behavior of connecting the
    // current path point to the arc start with a straight line.
    builder.arc_to(oval, start_deg, sweep_deg, false);
}

/// Append a rotated ellipse arc using cubic-bezier approximation.
///
/// Canvas's `ellipse(cx, cy, rx, ry, rotation, startAngle, endAngle, ccw)`
/// is split into ⌈|sweep|/(π/2)⌉ bezier segments. For a unit circle, each
/// 90° quarter is approximated by a cubic with control-point magnitude
/// α = (4/3)·tan(θ/4) where θ is the segment sweep. Unit-circle endpoints
/// and tangents are then scaled by (rx, ry), rotated by `rotation`, and
/// translated by (cx, cy). This is the standard approximation Blink and
/// Servo use, and the output is byte-stable.
#[allow(
    clippy::too_many_arguments,
    reason = "path builder takes many coordinate args; struct-wrapping adds churn without clarity"
)]
fn append_ellipse(
    builder: &mut SkPathBuilder,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    rotation: f32,
    start: f32,
    end: f32,
    ccw: bool,
) {
    let tau = std::f32::consts::TAU;
    let half_pi = std::f32::consts::FRAC_PI_2;

    let mut sweep = end - start;
    if !ccw {
        while sweep < 0.0 {
            sweep += tau;
        }
        if sweep > tau {
            sweep = tau;
        }
    } else {
        while sweep > 0.0 {
            sweep -= tau;
        }
        if sweep < -tau {
            sweep = -tau;
        }
    }

    let cos_rot = rotation.cos();
    let sin_rot = rotation.sin();
    // Map a unit-circle point (ux, uy) to ellipse coords.
    let map = |ux: f32, uy: f32| -> (f32, f32) {
        let sx = ux * rx;
        let sy = uy * ry;
        let rxp = sx * cos_rot - sy * sin_rot;
        let ryp = sx * sin_rot + sy * cos_rot;
        (cx + rxp, cy + ryp)
    };

    // First point: ensure the contour starts at the arc start.
    // Per Canvas spec, ellipse implicitly connects with a line from the
    // current point if there is one — Skia's default line_to-on-implicit-
    // start handles this when we line_to the first endpoint instead of
    // move_to. But conservatively emit line_to so we match spec semantics
    // even when this is the first command.
    let (sx0, sy0) = (start.cos(), start.sin());
    let (px0, py0) = map(sx0, sy0);
    builder.line_to((px0, py0));

    if sweep == 0.0 {
        return;
    }

    let n_segs = (sweep.abs() / half_pi).ceil().max(1.0) as i32;
    let seg_sweep = sweep / n_segs as f32;
    let alpha = (4.0_f32 / 3.0) * (seg_sweep / 4.0).tan();

    let mut a0 = start;
    for _ in 0..n_segs {
        let a1 = a0 + seg_sweep;
        let (cos0, sin0) = (a0.cos(), a0.sin());
        let (cos1, sin1) = (a1.cos(), a1.sin());
        // Unit-circle tangent at angle a is (-sin a, cos a).
        let cp0 = (cos0 - alpha * sin0, sin0 + alpha * cos0);
        let cp1 = (cos1 + alpha * sin1, sin1 - alpha * cos1);
        let p1 = (cos1, sin1);
        builder.cubic_to(map(cp0.0, cp0.1), map(cp1.0, cp1.1), map(p1.0, p1.1));
        a0 = a1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_path() {
        let mut p = Path2D::new();
        p.rect(0.0, 0.0, 100.0, 50.0);
        assert!(p.to_skia_path().is_some());
    }

    #[test]
    fn line_path() {
        let mut p = Path2D::new();
        p.move_to(0.0, 0.0);
        p.line_to(100.0, 100.0);
        assert!(p.to_skia_path().is_some());
    }

    #[test]
    fn arc_path() {
        let mut p = Path2D::new();
        p.arc(50.0, 50.0, 25.0, 0.0, std::f32::consts::PI, false);
        assert!(p.to_skia_path().is_some());
    }

    #[test]
    fn empty_path_returns_none() {
        let p = Path2D::new();
        assert!(p.to_skia_path().is_none());
    }

    #[test]
    fn arc_to_path() {
        let mut p = Path2D::new();
        p.move_to(20.0, 20.0);
        p.arc_to(80.0, 20.0, 80.0, 80.0, 20.0);
        assert!(p.to_skia_path().is_some());
    }

    #[test]
    fn ellipse_path() {
        let mut p = Path2D::new();
        p.ellipse(
            50.0,
            50.0,
            30.0,
            20.0,
            0.0,
            0.0,
            std::f32::consts::TAU,
            false,
        );
        assert!(p.to_skia_path().is_some());
    }

    #[test]
    fn ellipse_with_rotation() {
        let mut p = Path2D::new();
        p.ellipse(
            50.0,
            50.0,
            30.0,
            20.0,
            std::f32::consts::FRAC_PI_4,
            0.0,
            std::f32::consts::PI,
            false,
        );
        assert!(p.to_skia_path().is_some());
    }

    #[test]
    fn svg_path_parsing_and_invalid_returns_empty() {
        let p = Path2D::from_svg(
            "M 10 20 L 30 40 h 10 v -5 C 1 2 3 4 5 6 S 7 8 9 10 Q 1 2 3 4 T 5 6 A 10 10 0 0120 20 Z",
        );
        assert!(p.command_count() >= 8);
        assert!(p.to_skia_path().is_some());

        let empty = Path2D::from_svg("not valid svg");
        assert!(empty.is_empty());
    }

    #[test]
    fn add_path_with_transform_and_round_rect() {
        let mut a = Path2D::new();
        a.round_rect(10.0, 10.0, 100.0, 60.0, [(8.0, 8.0); 4]);
        let mut b = Path2D::new();
        b.add_path(&a, Some([2.0, 0.0, 0.0, 2.0, 5.0, 10.0]));
        assert!(b.to_skia_path().is_some());
    }
}
