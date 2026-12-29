//! CSS `<transform-list>` parser for `DOMMatrix` / `DOMMatrixReadOnly`
//! (W3C Geometry Interfaces Level 1 §6.1).

use std::f64::consts::PI;

use super::matrix_math::Matrix4;

/// Parse a CSS `<transform-list>` string per W3C Geometry §6.1.
pub fn parse_css_transform(input: &str) -> Result<Matrix4, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return Ok(Matrix4::identity());
    }

    let mut acc = Matrix4::identity();
    let mut rest = trimmed;
    while !rest.is_empty() {
        let open = rest
            .find('(')
            .ok_or_else(|| format!("Failed to parse '{input}'"))?;
        let fn_name = rest[..open].trim().to_ascii_lowercase();
        let after_open = &rest[open + 1..];
        let close = after_open
            .find(')')
            .ok_or_else(|| format!("Failed to parse '{input}'"))?;
        let args_str = &after_open[..close];
        let raw_args: Vec<&str> = args_str
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();

        apply_css_function(&mut acc, &fn_name, &raw_args)?;
        rest = after_open[close + 1..].trim();
    }

    Ok(acc)
}

fn apply_css_function(acc: &mut Matrix4, fn_name: &str, raw_args: &[&str]) -> Result<(), String> {
    match fn_name {
        "matrix" => {
            if raw_args.len() != 6 {
                return Err("matrix() requires 6 arguments".into());
            }
            let n = parse_numbers(raw_args)?;
            let m = Matrix4::from_2d(n[0], n[1], n[2], n[3], n[4], n[5]);
            acc.multiply_self(&m);
        }
        "matrix3d" => {
            if raw_args.len() != 16 {
                return Err("matrix3d() requires 16 arguments".into());
            }
            let n = parse_numbers(raw_args)?;
            let mut arr = [0.0; 16];
            arr.copy_from_slice(&n);
            acc.multiply_self(&Matrix4::from_3d(arr));
        }
        "translate" => {
            if raw_args.is_empty() || raw_args.len() > 2 {
                return Err("translate() requires 1 or 2 arguments".into());
            }
            let tx = parse_length_px(raw_args[0])?;
            let ty = if raw_args.len() == 2 {
                parse_length_px(raw_args[1])?
            } else {
                0.0
            };
            acc.translate_self(tx, ty, 0.0);
        }
        "translatex" => {
            if raw_args.len() != 1 {
                return Err("translateX() requires 1 argument".into());
            }
            acc.translate_self(parse_length_px(raw_args[0])?, 0.0, 0.0);
        }
        "translatey" => {
            if raw_args.len() != 1 {
                return Err("translateY() requires 1 argument".into());
            }
            acc.translate_self(0.0, parse_length_px(raw_args[0])?, 0.0);
        }
        "translatez" => {
            if raw_args.len() != 1 {
                return Err("translateZ() requires 1 argument".into());
            }
            let mut t = Matrix4::identity();
            t.m[14] = parse_length_px(raw_args[0])?;
            t.is_2d = false;
            acc.multiply_self(&t);
        }
        "translate3d" => {
            if raw_args.len() != 3 {
                return Err("translate3d() requires 3 arguments".into());
            }
            let mut t = Matrix4::identity();
            t.m[12] = parse_length_px(raw_args[0])?;
            t.m[13] = parse_length_px(raw_args[1])?;
            t.m[14] = parse_length_px(raw_args[2])?;
            t.is_2d = false;
            acc.multiply_self(&t);
        }
        "scale" => {
            if raw_args.is_empty() || raw_args.len() > 2 {
                return Err("scale() requires 1 or 2 arguments".into());
            }
            let sx = parse_scale_factor(raw_args[0])?;
            let sy = if raw_args.len() == 2 {
                parse_scale_factor(raw_args[1])?
            } else {
                sx
            };
            acc.scale_self(sx, sy, 1.0, 0.0, 0.0, 0.0);
        }
        "scalex" => {
            if raw_args.len() != 1 {
                return Err("scaleX() requires 1 argument".into());
            }
            acc.scale_self(parse_scale_factor(raw_args[0])?, 1.0, 1.0, 0.0, 0.0, 0.0);
        }
        "scaley" => {
            if raw_args.len() != 1 {
                return Err("scaleY() requires 1 argument".into());
            }
            acc.scale_self(1.0, parse_scale_factor(raw_args[0])?, 1.0, 0.0, 0.0, 0.0);
        }
        "scalez" => {
            if raw_args.len() != 1 {
                return Err("scaleZ() requires 1 argument".into());
            }
            let mut s = Matrix4::identity();
            s.m[10] = parse_scale_factor(raw_args[0])?;
            s.is_2d = false;
            acc.multiply_self(&s);
        }
        "scale3d" => {
            if raw_args.len() != 3 {
                return Err("scale3d() requires 3 arguments".into());
            }
            let mut s = Matrix4::identity();
            s.m[0] = parse_scale_factor(raw_args[0])?;
            s.m[5] = parse_scale_factor(raw_args[1])?;
            s.m[10] = parse_scale_factor(raw_args[2])?;
            s.is_2d = false;
            acc.multiply_self(&s);
        }
        "rotate" => {
            if raw_args.len() != 1 {
                return Err("rotate() requires 1 argument".into());
            }
            acc.rotate_axis_angle_self(0.0, 0.0, 1.0, parse_angle_deg(raw_args[0])?);
        }
        "rotatex" => {
            if raw_args.len() != 1 {
                return Err("rotateX() requires 1 argument".into());
            }
            let mut r = Matrix4::identity();
            r.is_2d = false;
            r.rotate_axis_angle_self(1.0, 0.0, 0.0, parse_angle_deg(raw_args[0])?);
            acc.multiply_self(&r);
        }
        "rotatey" => {
            if raw_args.len() != 1 {
                return Err("rotateY() requires 1 argument".into());
            }
            let mut r = Matrix4::identity();
            r.is_2d = false;
            r.rotate_axis_angle_self(0.0, 1.0, 0.0, parse_angle_deg(raw_args[0])?);
            acc.multiply_self(&r);
        }
        "rotatez" => {
            if raw_args.len() != 1 {
                return Err("rotateZ() requires 1 argument".into());
            }
            let mut r = Matrix4::identity();
            r.rotate_axis_angle_self(0.0, 0.0, 1.0, parse_angle_deg(raw_args[0])?);
            r.is_2d = false;
            acc.multiply_self(&r);
        }
        "rotate3d" => {
            if raw_args.len() != 4 {
                return Err("rotate3d() requires 4 arguments".into());
            }
            let x = parse_number(raw_args[0])?;
            let y = parse_number(raw_args[1])?;
            let z = parse_number(raw_args[2])?;
            let deg = parse_angle_deg(raw_args[3])?;
            let mut r = Matrix4::identity();
            r.rotate_axis_angle_self(x, y, z, deg);
            r.is_2d = false;
            acc.multiply_self(&r);
        }
        "skew" => {
            if raw_args.is_empty() || raw_args.len() > 2 {
                return Err("skew() requires 1 or 2 arguments".into());
            }
            let ax = parse_angle_deg(raw_args[0])? * PI / 180.0;
            let ay = if raw_args.len() == 2 {
                parse_angle_deg(raw_args[1])? * PI / 180.0
            } else {
                0.0
            };
            let sk = Matrix4::from_2d(1.0, ay.tan(), ax.tan(), 1.0, 0.0, 0.0);
            acc.multiply_self(&sk);
        }
        "skewx" => {
            if raw_args.len() != 1 {
                return Err("skewX() requires 1 argument".into());
            }
            acc.skew_x_self(parse_angle_deg(raw_args[0])?);
        }
        "skewy" => {
            if raw_args.len() != 1 {
                return Err("skewY() requires 1 argument".into());
            }
            acc.skew_y_self(parse_angle_deg(raw_args[0])?);
        }
        "perspective" => {
            if raw_args.len() != 1 {
                return Err("perspective() requires 1 argument".into());
            }
            let d = parse_length_px(raw_args[0])?;
            if d < 0.0 {
                return Err("perspective() length must be non-negative".into());
            }
            let mut p = Matrix4::identity();
            p.is_2d = false;
            if d > 0.0 {
                p.m[11] = -1.0 / d;
            }
            acc.multiply_self(&p);
        }
        other => return Err(format!("Unknown CSS transform function '{other}'")),
    }
    Ok(())
}

fn parse_number(s: &str) -> Result<f64, String> {
    let v = s
        .trim()
        .parse::<f64>()
        .map_err(|_| format!("Invalid number '{s}'"))?;
    if !v.is_finite() {
        return Err(format!("Non-finite number '{s}'"));
    }
    Ok(v)
}

fn parse_numbers(args: &[&str]) -> Result<Vec<f64>, String> {
    args.iter().map(|s| parse_number(s)).collect()
}

fn parse_scale_factor(s: &str) -> Result<f64, String> {
    let t = s.trim();
    if let Some(pct) = t.strip_suffix('%') {
        Ok(parse_number(pct)? / 100.0)
    } else {
        parse_number(t)
    }
}

/// Parse an absolute CSS `<length>` (px, cm, mm, in, pt, pc, q) or unitless `0`.
fn parse_length_px(s: &str) -> Result<f64, String> {
    let lower = s.trim().to_ascii_lowercase();
    if lower == "0" || lower == "+0" || lower == "-0" {
        return Ok(0.0);
    }
    for (unit, factor) in [
        ("px", 1.0),
        ("in", 96.0),
        ("cm", 96.0 / 2.54),
        ("mm", 96.0 / 25.4),
        ("pt", 96.0 / 72.0),
        ("pc", 16.0),
        ("q", 96.0 / 101.6),
    ] {
        if let Some(num) = lower.strip_suffix(unit) {
            return Ok(parse_number(num)? * factor);
        }
    }
    Err(format!("Invalid CSS length '{s}'"))
}

/// Parse a CSS `<angle>` (`deg`, `rad`, `grad`, `turn`) or unitless `0`.
fn parse_angle_deg(s: &str) -> Result<f64, String> {
    let lower = s.trim().to_ascii_lowercase();
    if lower == "0" || lower == "+0" || lower == "-0" {
        return Ok(0.0);
    }
    if let Some(n) = lower.strip_suffix("deg") {
        return parse_number(n);
    }
    if let Some(n) = lower.strip_suffix("grad") {
        return Ok(parse_number(n)? * 0.9);
    }
    if let Some(n) = lower.strip_suffix("rad") {
        return Ok(parse_number(n)? * 180.0 / PI);
    }
    if let Some(n) = lower.strip_suffix("turn") {
        return Ok(parse_number(n)? * 360.0);
    }
    Err(format!("Invalid CSS angle '{s}'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_css_transform_and_serialize_matches_chrome() {
        let m = parse_css_transform("translate(10px, 20px) scale(2)").unwrap();
        assert!(m.is_2d);
        assert_eq!(m.to_css_string().unwrap(), "matrix(2, 0, 0, 2, 10, 20)");

        let mut m3 = Matrix4::identity();
        m3.translate_self(1.0, 2.0, 3.0);
        assert!(!m3.is_2d);
        assert_eq!(
            m3.to_css_string().unwrap(),
            "matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 1, 2, 3, 1)"
        );

        assert!(parse_css_transform("").unwrap().is_identity());
        assert!(parse_css_transform("none").unwrap().is_identity());
        assert!(parse_css_transform("bogus(1)").is_err());
        assert!(parse_css_transform("translate(10em)").is_err());
    }

    #[test]
    fn invert_2d_and_3d_roundtrips_and_singular_sets_nan() {
        let mut m2 = parse_css_transform("translate(10px, 20px) scale(2, 4)").unwrap();
        let orig2 = m2;
        m2.invert_self();
        m2.multiply_self(&orig2);
        assert!(m2.is_2d);
        assert!(m2.is_identity());

        let mut m3 = Matrix4::identity();
        m3.translate_self(3.0, -4.0, 5.0);
        m3.rotate_axis_angle_self(1.0, 1.0, 0.0, 45.0);
        let orig3 = m3;
        m3.invert_self();
        m3.multiply_self(&orig3);
        for (i, (&got, &exp)) in m3.m.iter().zip(Matrix4::identity().m.iter()).enumerate() {
            assert!((got - exp).abs() < 1e-12, "idx {i}: got {got}, exp {exp}");
        }

        let mut singular = Matrix4::from_2d(0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        singular.invert_self();
        assert!(!singular.is_2d);
        assert!(singular.m.iter().all(|v| v.is_nan()));
        assert!(singular.to_css_string().is_err());
    }
}
