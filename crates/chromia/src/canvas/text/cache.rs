//! Thread-local font-resolution, `rustybuzz::Face`, and Skia `FontMgr` /
//! `Typeface` caches for Canvas 2D text shaping and rendering.
//!
//! Eliminates three per-call hot-path bottlenecks identified by
//! `CHROMIA_PROFILE` on `fillText()` / `measureText()`:
//! 1. Constructing a fresh Skia `FontMgr::new()` (Fontconfig init) + reparsing
//!    the TTF into a new `Typeface` with a new `unique_id` on every `fillText`
//!    (which defeated Skia's internal glyph strike atlas).
//! 2. Reparsing OpenType GPOS/GSUB/cmap tables in `rustybuzz::Face::from_slice`
//!    on every `fillText` / `measureText` / `strokeText`.
//! 3. Re-running `fontdb` family fallback matching in `FontDatabase::query_chain`
//!    for repeated `(families, weight, italic, os_name)` queries.
//!
//! All caches are thread-local (`RefCell`) with bounded capacities — zero lock
//! contention, zero `Send`/`Sync` hazards with Skia internals, and 100.00%
//! bit-for-bit identical pixel and metric output.

use fontdb::ID;
use rustybuzz::Face as RustybuzzFace;
use skia_safe::{FontMgr, Typeface};
use std::cell::RefCell;
use std::collections::HashMap;

/// Maximum distinct static face entries retained per thread (covers all 14
/// bundled faces with >4x headroom while keeping memory strictly bounded).
const MAX_FACE_CACHE_ENTRIES: usize = 64;

/// Maximum distinct `query_chain` entries retained per thread.
const MAX_QUERY_CACHE_ENTRIES: usize = 256;

type FaceKey = (usize, usize, u32);

#[inline]
fn face_key(data: &'static [u8], face_index: u32) -> FaceKey {
    (data.as_ptr() as usize, data.len(), face_index)
}

struct SkiaTypefaceCache {
    font_mgr: FontMgr,
    typefaces: HashMap<FaceKey, Option<Typeface>>,
}

impl SkiaTypefaceCache {
    fn new() -> Self {
        Self {
            font_mgr: FontMgr::new(),
            typefaces: HashMap::with_capacity(16),
        }
    }
}

struct QueryCacheEntry {
    families: Vec<String>,
    weight: u16,
    italic: bool,
    os_name: String,
    id: Option<ID>,
}

impl QueryCacheEntry {
    #[inline]
    fn matches(&self, families: &[String], weight: u16, italic: bool, os_name: &str) -> bool {
        self.weight == weight
            && self.italic == italic
            && self.os_name == os_name
            && self.families.as_slice() == families
    }
}

struct QueryChainCache {
    buckets: HashMap<u64, Vec<QueryCacheEntry>>,
    total_entries: usize,
}

impl QueryChainCache {
    fn new() -> Self {
        Self {
            buckets: HashMap::with_capacity(32),
            total_entries: 0,
        }
    }
}

thread_local! {
    static SKIA_TYPEFACE_CACHE: RefCell<SkiaTypefaceCache> =
        RefCell::new(SkiaTypefaceCache::new());
    static RUSTYBUZZ_FACE_CACHE: RefCell<HashMap<FaceKey, Option<RustybuzzFace<'static>>>> =
        RefCell::new(HashMap::with_capacity(16));
    static QUERY_CHAIN_CACHE: RefCell<QueryChainCache> =
        RefCell::new(QueryChainCache::new());
}

/// Return a cached ref-counted Skia [`Typeface`] for the static font face bytes
/// `(data, face_index)`, reusing one thread-local [`FontMgr`] and preserving
/// `Typeface::unique_id()` so Skia's glyph strike atlas hits across `fillText`
/// calls.
pub(crate) fn skia_typeface(data: &'static [u8], face_index: u32) -> Option<Typeface> {
    let key = face_key(data, face_index);
    SKIA_TYPEFACE_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some(cached) = cache.typefaces.get(&key) {
            return cached.clone();
        }
        if cache.typefaces.len() >= MAX_FACE_CACHE_ENTRIES {
            cache.typefaces.clear();
        }
        let parsed = cache
            .font_mgr
            .new_from_data(data, Some(face_index as usize));
        cache.typefaces.insert(key, parsed.clone());
        parsed
    })
}

/// Borrow a cached [`RustybuzzFace`] parsed once from static font bytes
/// `(data, face_index)` and invoke `f`. Returns `None` if the face fails to
/// parse.
///
/// Must not be called re-entrantly from within `f`.
pub(crate) fn with_rustybuzz_face<R>(
    data: &'static [u8],
    face_index: u32,
    f: impl FnOnce(&RustybuzzFace<'static>) -> R,
) -> Option<R> {
    let key = face_key(data, face_index);
    RUSTYBUZZ_FACE_CACHE.with(|cell| {
        {
            let mut cache = cell.borrow_mut();
            if !cache.contains_key(&key) {
                if cache.len() >= MAX_FACE_CACHE_ENTRIES {
                    cache.clear();
                }
                cache.insert(key, RustybuzzFace::from_slice(data, face_index));
            }
        }
        let cache = cell.borrow();
        let face = cache.get(&key)?.as_ref()?;
        Some(f(face))
    })
}

#[inline]
fn hash_query_key(families: &[String], weight: u16, italic: bool, os_name: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mix_bytes = |h: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *h ^= u64::from(b);
            *h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    mix_bytes(&mut h, &weight.to_le_bytes());
    mix_bytes(&mut h, &[u8::from(italic)]);
    mix_bytes(&mut h, os_name.as_bytes());
    mix_bytes(&mut h, &[0xff]);
    for fam in families {
        mix_bytes(&mut h, fam.as_bytes());
        mix_bytes(&mut h, &[0xff]);
    }
    h
}

/// Zero-allocation-on-hit thread-local cache wrapper for
/// [`super::font_database::FontDatabase::query_chain`].
pub(crate) fn cached_query_chain(
    families: &[String],
    weight: u16,
    italic: bool,
    os_name: &str,
    resolve: impl FnOnce() -> Option<ID>,
) -> Option<ID> {
    let hash = hash_query_key(families, weight, italic, os_name);
    let hit = QUERY_CHAIN_CACHE.with(|cell| {
        let cache = cell.borrow();
        cache.buckets.get(&hash).and_then(|bucket| {
            bucket
                .iter()
                .find(|entry| entry.matches(families, weight, italic, os_name))
                .map(|entry| entry.id)
        })
    });
    if let Some(id) = hit {
        return id;
    }

    let id = resolve();
    QUERY_CHAIN_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if cache.total_entries >= MAX_QUERY_CACHE_ENTRIES {
            cache.buckets.clear();
            cache.total_entries = 0;
        }
        let bucket = cache.buckets.entry(hash).or_default();
        if !bucket
            .iter()
            .any(|entry| entry.matches(families, weight, italic, os_name))
        {
            bucket.push(QueryCacheEntry {
                families: families.to_vec(),
                weight,
                italic,
                os_name: os_name.to_string(),
                id,
            });
            cache.total_entries += 1;
        }
    });
    id
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::canvas2d::Canvas2D;
    use crate::canvas::text::font_database::FontDatabase;
    use crate::canvas::text::{ParsedFont, measure_text_metrics, shaper};
    use skia_safe::{
        AlphaType, Color4f, ColorType, Font, FontHinting, ImageInfo, Paint, PaintStyle, Point,
        surfaces,
    };

    #[test]
    fn skia_typeface_preserves_unique_id_across_calls() {
        let db = FontDatabase::get();
        let arial_id = db.query("Arial", 400, false, "Linux").unwrap();
        let times_id = db.query("Times New Roman", 400, false, "Linux").unwrap();
        let (arial_data, arial_idx) = db.face_data(arial_id).unwrap();
        let (times_data, times_idx) = db.face_data(times_id).unwrap();

        let tf1 = skia_typeface(arial_data, arial_idx).expect("Arial typeface");
        let tf2 = skia_typeface(arial_data, arial_idx).expect("cached Arial typeface");
        let tf_times = skia_typeface(times_data, times_idx).expect("Times typeface");

        assert_eq!(
            tf1.unique_id(),
            tf2.unique_id(),
            "cached Skia Typeface must keep the exact same unique_id so Skia glyph atlas hits"
        );
        assert_ne!(tf1.unique_id(), tf_times.unique_id());
    }

    #[test]
    fn cached_fill_text_matches_uncached_rgba_and_png_bit_for_bit() {
        let samples = [
            ("16px Arial", "Hello, World! 0123456789", 10.0_f32, 30.0_f32),
            ("bold 22px Times New Roman", "Chromia Parity", 10.0, 62.0),
            ("italic 14px monospace", "const x = 42;", 10.0, 90.0),
            ("18px Noto Sans", "Привет Ελλάδα", 10.0, 118.0),
        ];

        // 1. Render via production cached Canvas2D::fill_text.
        let mut cached_canvas = Canvas2D::new(320, 140, "Linux".to_string(), 0).unwrap();
        cached_canvas.set_fill_color(0, 0, 0, 1.0);
        for (font_str, text, x, y) in samples {
            cached_canvas.set_font(font_str);
            cached_canvas.fill_text(text, x, y);
        }

        // 2. Render identical sequence using brand-new uncached FontMgr + uncached shaper.
        let mut uncached_pixels = vec![0u8; 320 * 140 * 4];
        let info = ImageInfo::new((320, 140), ColorType::RGBA8888, AlphaType::Premul, None);
        let db = FontDatabase::get();
        for (font_str, text, x, y) in samples {
            let parsed = ParsedFont::parse(font_str).unwrap();
            let id = db
                .query_chain(&parsed.families, parsed.weight, parsed.italic, "Linux")
                .unwrap();
            let (data, idx) = db.face_data(id).unwrap();
            let uncached_run = shaper::shape(text, data, idx, parsed.size_px);
            let cached_run = shaper::shape_static(text, data, idx, parsed.size_px);
            assert_eq!(uncached_run.width, cached_run.width);
            assert_eq!(uncached_run.ascent, cached_run.ascent);
            assert_eq!(uncached_run.descent, cached_run.descent);
            assert_eq!(uncached_run.bbox_left, cached_run.bbox_left);
            assert_eq!(uncached_run.bbox_right, cached_run.bbox_right);
            assert_eq!(uncached_run.bbox_ascent, cached_run.bbox_ascent);
            assert_eq!(uncached_run.bbox_descent, cached_run.bbox_descent);
            assert_eq!(uncached_run.glyphs.len(), cached_run.glyphs.len());

            let typeface = FontMgr::new()
                .new_from_data(data, Some(idx as usize))
                .expect("uncached typeface");
            let mut sk_font = Font::from_typeface(typeface, Some(parsed.size_px));
            sk_font.set_edging(skia_safe::font::Edging::AntiAlias);
            sk_font.set_subpixel(true);
            sk_font.set_hinting(FontHinting::None);

            let mut ids = Vec::with_capacity(uncached_run.glyphs.len());
            let mut pos = Vec::with_capacity(uncached_run.glyphs.len());
            let mut cx = x;
            for g in &uncached_run.glyphs {
                ids.push(g.glyph_id as u16);
                pos.push(Point::new(cx + g.x_offset, y - g.y_offset));
                cx += g.x_advance;
            }
            let mut paint = Paint::new(Color4f::new(0.0, 0.0, 0.0, 1.0), None);
            paint.set_style(PaintStyle::Fill);
            paint.set_anti_alias(true);
            let mut surface =
                surfaces::wrap_pixels(&info, &mut uncached_pixels, 320 * 4, None).unwrap();
            surface
                .canvas()
                .draw_glyphs_at(&ids, &pos[..], Point::new(0.0, 0.0), &sk_font, &paint);
        }

        assert!(
            cached_canvas.pixels().iter().any(|&b| b != 0),
            "canvas must contain non-zero rendered text pixels"
        );
        assert_eq!(
            cached_canvas.pixels(),
            uncached_pixels.as_slice(),
            "cached fillText RGBA pixels must match uncached rendering bit-for-bit"
        );

        // Verify deterministic PNG byte parity across fresh cached Canvas2D instances.
        let mut second_canvas = Canvas2D::new(320, 140, "Linux".to_string(), 0).unwrap();
        second_canvas.set_fill_color(0, 0, 0, 1.0);
        for (font_str, text, x, y) in samples {
            second_canvas.set_font(font_str);
            second_canvas.fill_text(text, x, y);
        }
        assert_eq!(
            cached_canvas.to_png_bytes(),
            second_canvas.to_png_bytes(),
            "cached fillText PNG output must be bit-for-bit deterministic"
        );
    }

    #[test]
    fn repeated_fill_text_and_measure_text_stay_fast_and_bounded() {
        let mut canvas = Canvas2D::new(300, 100, "Linux".to_string(), 0).unwrap();
        canvas.set_fill_color(0, 0, 0, 1.0);
        let fonts = [
            "16px Arial",
            "bold 16px Times New Roman",
            "italic 14px monospace",
            "18px sans-serif",
        ];
        // Warm caches first, then execute 200x fillText + measureText.
        for f in fonts {
            canvas.set_font(f);
            canvas.fill_text("Warmup", 4.0, 20.0);
        }
        let parsed = ParsedFont::parse("16px Arial").unwrap();
        let expected_w = measure_text_metrics("Benchmark 200x", &parsed, "Linux").width;
        let start = std::time::Instant::now();
        for i in 0..200 {
            let f = fonts[i % fonts.len()];
            canvas.set_font(f);
            canvas.fill_text("Benchmark 200x", 4.0, 40.0);
            let m = measure_text_metrics("Benchmark 200x", &parsed, "Linux");
            assert_eq!(m.width, expected_w);
        }
        let elapsed = start.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "200x cached fillText + measureText unexpectedly slow: {elapsed:?}"
        );

        // Verify query_chain cache stays strictly bounded even with >256 distinct keys.
        let db = FontDatabase::get();
        let fallback_id = db.query("sans-serif", 400, false, "Linux");
        for i in 0..320 {
            let chain = vec![format!("SyntheticUnknownFont{i}"), "sans-serif".to_string()];
            assert_eq!(db.query_chain(&chain, 400, false, "Linux"), fallback_id);
        }
        let cache_len = QUERY_CHAIN_CACHE.with(|c| c.borrow().total_entries);
        assert!(
            cache_len <= MAX_QUERY_CACHE_ENTRIES,
            "query_chain cache exceeded bound: {cache_len}"
        );
    }
}
