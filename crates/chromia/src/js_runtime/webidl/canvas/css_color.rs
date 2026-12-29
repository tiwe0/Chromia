//! CSS color parsing and deterministic OS-installed-font `measureText`
//! micro-delta for native Canvas 2D (`CanvasGradient`, `CanvasRenderingContext2D`,
//! `TextMetrics`).

use crate::canvas::canvas2d::{make_color, Color};

// ============================================================================
// OS-installed-font measureText micro-delta (exact parity with canvas_bootstrap)
// ============================================================================

fn fnv1a_utf16(s: &str) -> u32 {
    let mut h: u32 = 2_166_136_261;
    for unit in s.encode_utf16() {
        h ^= u32::from(unit);
        h = h.wrapping_add(
            (h << 1)
                .wrapping_add(h << 4)
                .wrapping_add(h << 7)
                .wrapping_add(h << 8)
                .wrapping_add(h << 24),
        );
    }
    h
}

const GENERIC_FAMILIES: &[&str] = &[
    "sans-serif",
    "serif",
    "monospace",
    "cursive",
    "fantasy",
    "system-ui",
    "ui-sans-serif",
    "ui-serif",
    "ui-monospace",
];

const WINDOWS_FONTS: &[&str] = &[
    "arial",
    "arial black",
    "calibri",
    "cambria",
    "comic sans ms",
    "consolas",
    "courier new",
    "georgia",
    "impact",
    "lucida console",
    "segoe ui",
    "tahoma",
    "times new roman",
    "trebuchet ms",
    "verdana",
];

const MACOS_FONTS: &[&str] = &[
    "arial",
    "arial black",
    "courier new",
    "georgia",
    "helvetica",
    "helvetica neue",
    "lucida grande",
    "menlo",
    "monaco",
    "sf pro",
    "times new roman",
    "trebuchet ms",
    "verdana",
];

const LINUX_FONTS: &[&str] = &[
    "arial",
    "courier new",
    "dejavu sans",
    "dejavu sans mono",
    "dejavu serif",
    "liberation mono",
    "liberation sans",
    "liberation serif",
    "noto sans",
    "times new roman",
    "ubuntu",
    "verdana",
];

/// Extract the primary CSS font family from a `ctx.font` shorthand string.
pub(super) fn primary_font_family(font_str: &str) -> Option<String> {
    if font_str.is_empty() {
        return None;
    }
    let bytes = font_str.as_bytes();
    let mut family_list = font_str;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'.' {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
            }
            let rest = &font_str[i..];
            let unit_len = if rest.starts_with("rem") {
                3
            } else if rest.starts_with("px")
                || rest.starts_with("pt")
                || rest.starts_with("em")
                || rest.starts_with("vh")
                || rest.starts_with("vw")
            {
                2
            } else if rest.starts_with('%') {
                1
            } else {
                0
            };
            if unit_len > 0 {
                let after = &rest[unit_len..];
                if after.chars().next().is_some_and(char::is_whitespace) {
                    let trimmed = after.trim_start();
                    if !trimmed.is_empty() {
                        family_list = trimmed;
                        break;
                    }
                }
            }
        } else {
            i += 1;
        }
    }
    let first = family_list.split(',').next().unwrap_or("");
    let cleaned = first.replace(['"', '\''], "").trim().to_ascii_lowercase();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// Deterministic per-character sub-pixel width delta for OS-installed font
/// families so canvas-based font detection probes observe distinct metrics.
pub(super) fn font_family_width_delta(family: Option<&str>, os_name: &str) -> f64 {
    let Some(fam) = family else {
        return 0.0;
    };
    if GENERIC_FAMILIES.contains(&fam) {
        return 0.0;
    }
    let installed = match os_name {
        "Windows" => WINDOWS_FONTS,
        "macOS" => MACOS_FONTS,
        _ => LINUX_FONTS,
    };
    if !installed.contains(&fam) {
        return 0.0;
    }
    f64::from(fnv1a_utf16(fam) % 7000) / 2000.0
}

// ============================================================================
// CSS color parser (hex, rgb/rgba, hsl/hsla, CSS named colors)
// ============================================================================

/// Parse a CSS color string into an RGBA [`Color`].
pub(super) fn parse_css_color(raw: &str) -> Option<Color> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    if let Some(c) = named_css_color(&s) {
        return Some(c);
    }
    if let Some(hex) = s.strip_prefix('#') {
        return parse_hex(hex);
    }
    if let Some(inner) = s
        .strip_prefix("rgba(")
        .or_else(|| s.strip_prefix("rgb("))
        .and_then(|v| v.strip_suffix(')'))
    {
        return parse_rgb_fn(inner);
    }
    if let Some(inner) = s
        .strip_prefix("hsla(")
        .or_else(|| s.strip_prefix("hsl("))
        .and_then(|v| v.strip_suffix(')'))
    {
        return parse_hsl_fn(inner);
    }
    None
}

fn parse_hex(hex: &str) -> Option<Color> {
    match hex.len() {
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            Some(make_color(r, g, b, 255))
        }
        4 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            let a = u8::from_str_radix(&hex[3..4], 16).ok()? * 17;
            Some(make_color(r, g, b, a))
        }
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some(make_color(r, g, b, 255))
        }
        8 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
            Some(make_color(r, g, b, a))
        }
        _ => None,
    }
}

fn parse_channel_u8(tok: &str) -> Option<u8> {
    let t = tok.trim();
    if let Some(pct) = t.strip_suffix('%') {
        let v: f64 = pct.trim().parse().ok()?;
        Some((v.clamp(0.0, 100.0) * 2.55).round() as u8)
    } else {
        let v: f64 = t.parse().ok()?;
        Some(v.clamp(0.0, 255.0).round() as u8)
    }
}

fn parse_alpha_u8(tok: &str) -> Option<u8> {
    let t = tok.trim();
    if let Some(pct) = t.strip_suffix('%') {
        let v: f64 = pct.trim().parse().ok()?;
        Some((v.clamp(0.0, 100.0) * 2.55).round() as u8)
    } else {
        let v: f64 = t.parse().ok()?;
        Some((v.clamp(0.0, 1.0) * 255.0).round() as u8)
    }
}

fn parse_rgb_fn(inner: &str) -> Option<Color> {
    let (rgb_part, slash_alpha) = match inner.split_once('/') {
        Some((l, r)) => (l, Some(r)),
        None => (inner, None),
    };
    let parts: Vec<&str> = if rgb_part.contains(',') {
        rgb_part.split(',').collect()
    } else {
        rgb_part.split_whitespace().collect()
    };
    if parts.len() < 3 || parts.len() > 4 {
        return None;
    }
    let r = parse_channel_u8(parts[0])?;
    let g = parse_channel_u8(parts[1])?;
    let b = parse_channel_u8(parts[2])?;
    let a = if let Some(sa) = slash_alpha {
        parse_alpha_u8(sa)?
    } else if parts.len() == 4 {
        parse_alpha_u8(parts[3])?
    } else {
        255
    };
    Some(make_color(r, g, b, a))
}

fn parse_hsl_fn(inner: &str) -> Option<Color> {
    let (hsl_part, slash_alpha) = match inner.split_once('/') {
        Some((l, r)) => (l, Some(r)),
        None => (inner, None),
    };
    let parts: Vec<&str> = if hsl_part.contains(',') {
        hsl_part.split(',').collect()
    } else {
        hsl_part.split_whitespace().collect()
    };
    if parts.len() < 3 || parts.len() > 4 {
        return None;
    }
    let h_str = parts[0].trim();
    let h_deg: f64 = if let Some(d) = h_str.strip_suffix("deg") {
        d.trim().parse().ok()?
    } else if let Some(t) = h_str.strip_suffix("turn") {
        t.trim().parse::<f64>().ok()? * 360.0
    } else if let Some(r) = h_str.strip_suffix("rad") {
        r.trim().parse::<f64>().ok()?.to_degrees()
    } else {
        h_str.parse().ok()?
    };
    let s: f64 = parts[1].trim().strip_suffix('%')?.trim().parse().ok()?;
    let l: f64 = parts[2].trim().strip_suffix('%')?.trim().parse().ok()?;
    let a = if let Some(sa) = slash_alpha {
        parse_alpha_u8(sa)?
    } else if parts.len() == 4 {
        parse_alpha_u8(parts[3])?
    } else {
        255
    };
    let h = ((h_deg % 360.0) + 360.0) % 360.0;
    let s = s.clamp(0.0, 100.0) / 100.0;
    let l = l.clamp(0.0, 100.0) / 100.0;
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r1, g1, b1) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    Some(make_color(
        ((r1 + m) * 255.0).round() as u8,
        ((g1 + m) * 255.0).round() as u8,
        ((b1 + m) * 255.0).round() as u8,
        a,
    ))
}

fn named_css_color(name: &str) -> Option<Color> {
    let (r, g, b, a) = match name {
        "transparent" => (0, 0, 0, 0),
        "black" => (0, 0, 0, 255),
        "white" => (255, 255, 255, 255),
        "red" => (255, 0, 0, 255),
        "green" => (0, 128, 0, 255),
        "lime" => (0, 255, 0, 255),
        "blue" => (0, 0, 255, 255),
        "yellow" => (255, 255, 0, 255),
        "cyan" | "aqua" => (0, 255, 255, 255),
        "magenta" | "fuchsia" => (255, 0, 255, 255),
        "gray" | "grey" => (128, 128, 128, 255),
        "silver" => (192, 192, 192, 255),
        "maroon" => (128, 0, 0, 255),
        "olive" => (128, 128, 0, 255),
        "purple" => (128, 0, 128, 255),
        "teal" => (0, 128, 128, 255),
        "navy" => (0, 0, 128, 255),
        "orange" => (255, 165, 0, 255),
        "pink" => (255, 192, 203, 255),
        "brown" => (165, 42, 42, 255),
        "gold" => (255, 215, 0, 255),
        "coral" => (255, 127, 80, 255),
        "crimson" => (220, 20, 60, 255),
        "indigo" => (75, 0, 130, 255),
        "violet" => (238, 130, 238, 255),
        "rebeccapurple" => (102, 51, 153, 255),
        "darkblue" => (0, 0, 139, 255),
        "darkgreen" => (0, 100, 0, 255),
        "darkred" => (139, 0, 0, 255),
        "darkgray" | "darkgrey" => (169, 169, 169, 255),
        "lightgray" | "lightgrey" => (211, 211, 211, 255),
        "lightblue" => (173, 216, 230, 255),
        "lightgreen" => (144, 238, 144, 255),
        "skyblue" => (135, 206, 235, 255),
        "steelblue" => (70, 130, 180, 255),
        "tomato" => (255, 99, 71, 255),
        "turquoise" => (64, 224, 208, 255),
        "beige" => (245, 245, 220, 255),
        "ivory" => (255, 255, 240, 255),
        "khaki" => (240, 230, 140, 255),
        "lavender" => (230, 230, 250, 255),
        "salmon" => (250, 128, 114, 255),
        "tan" => (210, 180, 140, 255),
        "wheat" => (245, 222, 179, 255),
        _ => return None,
    };
    Some(make_color(r, g, b, a))
}
