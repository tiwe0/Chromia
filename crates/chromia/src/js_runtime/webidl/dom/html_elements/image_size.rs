//! How large an image is, from the first bytes of its file.
//!
//! Like a browser, this goes by what the file says of itself and not by the
//! type that the server gives. Nothing is decoded.

/// Where the description of an AVIF image has to end.
const MAX_AVIF_HEAD: usize = 64 << 10;

/// The width and height of an image that Chrome can show, `None` for anything
/// else. Pictures in SVG have no signature, so the caller has to know that it
/// has one: see [`of_svg`].
pub(super) fn of(file: &[u8]) -> Option<(u32, u32)> {
    let size = if file.starts_with(b"\x89PNG\r\n\x1a\n") {
        (be32(file, 16)?, be32(file, 20)?)
    } else if file.starts_with(b"\xff\xd8\xff") {
        of_jpeg(file)?
    } else if file.starts_with(b"GIF87a") || file.starts_with(b"GIF89a") {
        (le16(file, 6)?, le16(file, 8)?)
    } else if file.starts_with(b"RIFF") && file.get(8..12)? == b"WEBP" {
        of_webp(file)?
    } else if file.get(4..8)? == b"ftyp" {
        of_avif(file)?
    } else if file.starts_with(b"BM") {
        of_bmp(file)?
    } else if file.starts_with(&[0, 0, 1, 0]) {
        of_icon(file)?
    } else {
        return None;
    };
    (size.0 > 0 && size.1 > 0).then_some(size)
}

/// The size that a picture in SVG asks for, or the one that browsers take if
/// it does not ask for any.
pub(super) fn of_svg(text: &str) -> Option<(u32, u32)> {
    let lower = text.to_ascii_lowercase();
    if !lower.contains("<svg") {
        return None;
    }
    let extract = |attr: &str| -> Option<u32> {
        let needle = format!("{attr}=");
        let idx = lower.find(&needle)?;
        let rest = text.get(idx + needle.len()..)?.trim_start();
        let val = if let Some(stripped) = rest.strip_prefix('"') {
            stripped.split('"').next()?
        } else if let Some(stripped) = rest.strip_prefix('\'') {
            stripped.split('\'').next()?
        } else {
            rest.split_whitespace().next()?
        };
        let digits: String = val
            .trim()
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        let f: f64 = digits.parse().ok()?;
        (f.is_finite() && f >= 1.0).then_some(f.round() as u32)
    };
    let w = extract("width").unwrap_or(300);
    let h = extract("height").unwrap_or(150);
    Some((w.max(1), h.max(1)))
}

/// It is in the frame header, behind any number of other segments.
fn of_jpeg(file: &[u8]) -> Option<(u32, u32)> {
    let mut at = 2;
    loop {
        if *file.get(at)? != 0xff {
            return None;
        }
        match *file.get(at + 1)? {
            0xff => at += 1, // filling
            0x01 | 0xd0..=0xd8 => at += 2,
            // SOF0 to SOF15, without the three that mean something else.
            0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => {
                return Some((be16(file, at + 7)?, be16(file, at + 5)?));
            }
            _ => at += 2 + be16(file, at + 2)? as usize,
        }
    }
}

fn of_webp(file: &[u8]) -> Option<(u32, u32)> {
    match file.get(12..16)? {
        b"VP8 " => Some((le16(file, 26)? & 0x3fff, le16(file, 28)? & 0x3fff)),
        b"VP8L" => {
            let bits = le32(file, 21)?;
            Some(((bits & 0x3fff) + 1, (bits >> 14 & 0x3fff) + 1))
        }
        b"VP8X" => {
            let less_one = |at| Some(le32(file, at)? & 0xff_ffff);
            Some((less_one(24)? + 1, less_one(27)? + 1))
        }
        _ => None,
    }
}

/// The largest size in an `ispe` box: an image can consist of tiles, which have
/// sizes too.
fn of_avif(file: &[u8]) -> Option<(u32, u32)> {
    let brands = file.get(8..be32(file, 0)? as usize)?;
    let (brands, _) = brands.as_chunks();
    if !brands
        .iter()
        .any(|brand| matches!(brand, b"avif" | b"avis"))
    {
        return None;
    }
    let in_head = file.windows(4).take(MAX_AVIF_HEAD).enumerate();
    in_head
        .filter(|(_, name)| *name == b"ispe")
        .filter_map(|(at, _)| Some((be32(file, at + 8)?, be32(file, at + 12)?)))
        .max_by_key(|&(width, height)| u64::from(width) * u64::from(height))
}

fn of_bmp(file: &[u8]) -> Option<(u32, u32)> {
    if le32(file, 14)? == 12 {
        return Some((le16(file, 18)?, le16(file, 20)?));
    }
    let length = |at| Some(le32(file, at)?.cast_signed().unsigned_abs());
    Some((length(18)?, length(22)?)) // below zero if the first line is on top
}

/// The largest of the images in the file. 256 is written as 0.
fn of_icon(file: &[u8]) -> Option<(u32, u32)> {
    let side = |byte: u8| if byte == 0 { 256 } else { u32::from(byte) };
    let (entries, _) = file.get(6..)?.as_chunks::<16>();
    entries
        .iter()
        .take(le16(file, 4)? as usize)
        .map(|entry| (side(entry[0]), side(entry[1])))
        .max_by_key(|(width, height)| width * height)
}

fn bytes<const N: usize>(file: &[u8], at: usize) -> Option<[u8; N]> {
    file.get(at..at.checked_add(N)?)?.try_into().ok()
}

fn be16(file: &[u8], at: usize) -> Option<u32> {
    bytes(file, at).map(|b| u16::from_be_bytes(b).into())
}

fn be32(file: &[u8], at: usize) -> Option<u32> {
    bytes(file, at).map(u32::from_be_bytes)
}

fn le16(file: &[u8], at: usize) -> Option<u32> {
    bytes(file, at).map(|b| u16::from_le_bytes(b).into())
}

fn le32(file: &[u8], at: usize) -> Option<u32> {
    bytes(file, at).map(u32::from_le_bytes)
}

#[cfg(test)]
mod tests {
    use super::{of, of_svg};

    fn hex(digits: &str) -> Vec<u8> {
        let digits: Vec<u32> = digits.chars().filter_map(|c| c.to_digit(16)).collect();
        digits
            .chunks(2)
            .map(|pair| (pair[0] * 16 + pair[1]) as u8)
            .collect()
    }

    /// The heads of files that Pillow has written, and two by hand: a JPEG
    /// image with filling, and an AVIF image of tiles.
    const IMAGES: &[(&str, &str)] = &[
        (
            "PNG",
            "89504e470d0a1a0a 0000000d49484452 00000025 00000015 0802000000",
        ),
        ("GIF", "474946383761 2500 1500 810000"),
        (
            "JPEG",
            "ffd8 ffe0 0010 4a46494600010100000100010000 ffff db 0003 00 \
             ffc2 0011 08 0015 0025 03012200",
        ),
        (
            "WebP with loss",
            "52494646 4c000000 57454250 56503820 40000000 500300 9d012a 2500 1500 3e6d",
        ),
        (
            "WebP without loss",
            "52494646 1e000000 57454250 5650384c 11000000 2f 24000500 07508f22",
        ),
        (
            "WebP with more",
            "52494646 6c000000 57454250 56503858 0a000000 10000000 240000 140000 414c",
        ),
        (
            "AVIF",
            "0000001c 66747970 61766966 00000000 6d696631 61766966 6d696166 \
             00000014 69737065 00000000 00000010 00000010 \
             00000014 69737065 00000000 00000025 00000015",
        ),
        (
            "BMP",
            "424d 660900000000000036000000 28000000 25000000 ebffffff 01001800",
        ),
    ];

    #[test]
    fn of_every_kind() {
        for (kind, head) in IMAGES {
            assert_eq!(of(&hex(head)), Some((37, 21)), "{kind}");
        }
        let icon = hex("0000 0100 0200 \
             10100000010020005e00000036000000 00400000010020009e00000094000000");
        assert_eq!(of(&icon), Some((256, 64)));
    }

    #[test]
    fn of_something_else() {
        for (kind, head) in IMAGES {
            let head = hex(head);
            for len in 0..head.len() {
                let size = of(&head[..len]);
                assert!(matches!(size, None | Some((37 | 16, 21 | 16))), "{kind}");
            }
        }
        assert_eq!(of(b"<!doctype html><title>Not found</title>"), None);
        assert_eq!(of(&[0xff; 64]), None);
        // Without any pixels.
        assert_eq!(of(b"GIF89a\0\0\x01\0\0\0\0"), None);
    }

    #[test]
    fn of_a_picture_in_svg() {
        let svg = "<svg xmlns='http://www.w3.org/2000/svg' width='37' height=\"21px\"/>";
        assert_eq!(of_svg(svg), Some((37, 21)));
        assert_eq!(of_svg("<svg viewBox='0 0 1 1'/>"), Some((300, 150)));
        assert_eq!(of_svg("<p>"), None);
    }
}
