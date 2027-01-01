//! Viewport/UA emulation overrides and pure-Rust minimal valid PNG encoding
//! (`Page.captureScreenshot`), factored out of `runtime.rs`.

use base64::Engine as _;

use crate::cdp::types::ViewportOverride;
use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::state::DomState;
use crate::layout::Viewport;
use crate::page::Page;

/// Apply or clear a viewport override on a live [`Page`] (updating `StealthState`,
/// `DomState`, and `LayoutEngine` immediately). Passing `None` restores the
/// standard 1280x720 desktop defaults.
pub(crate) fn apply_viewport_override(page: &mut Page, vp_override: Option<ViewportOverride>) {
    let vp = vp_override.unwrap_or(ViewportOverride {
        width: 1280,
        height: 720,
        device_scale_factor: 1.0,
        mobile: false,
    });
    let w = vp.width.max(1);
    let h = vp.height.max(1);
    let dpr = if vp.device_scale_factor.is_finite() && vp.device_scale_factor > 0.0 {
        vp.device_scale_factor
    } else {
        1.0
    };
    let op_state = page.event_loop.runtime_mut().op_state();
    let mut borrowed = op_state.borrow_mut();
    if let Some(ss) = borrowed.try_borrow_mut::<StealthState>()
        && let Some(ref mut p) = ss.profile
    {
        p.inner_width = w;
        p.inner_height = h;
        p.outer_width = w;
        p.outer_height = h;
        p.screen_width = w;
        p.screen_height = h;
        p.device_pixel_ratio = dpr;
    }
    if let Some(ds) = borrowed.try_borrow_mut::<DomState>() {
        if let Some(ref mut p) = ds.stealth_profile {
            p.inner_width = w;
            p.inner_height = h;
            p.outer_width = w;
            p.outer_height = h;
            p.screen_width = w;
            p.screen_height = h;
            p.device_pixel_ratio = dpr;
        }
        ds.layout_engine.set_viewport(Viewport {
            width: w as f32,
            height: h as f32,
            device_pixel_ratio: dpr as f32,
        });
        ds.bump_style_epoch();
    }
}

/// Apply user agent / language / platform override to a live [`Page`].
pub(crate) fn apply_user_agent_override(
    page: &mut Page,
    user_agent: &str,
    accept_language: Option<&str>,
    platform: Option<&str>,
) {
    let op_state = page.event_loop.runtime_mut().op_state();
    let mut borrowed = op_state.borrow_mut();
    if let Some(ss) = borrowed.try_borrow_mut::<StealthState>()
        && let Some(ref mut p) = ss.profile
    {
        if !user_agent.is_empty() {
            p.user_agent = user_agent.to_string();
        }
        if let Some(lang) = accept_language.filter(|s| !s.is_empty()) {
            let primary = lang.split(',').next().unwrap_or(lang).trim().to_string();
            if !primary.is_empty() {
                p.language = primary;
            }
        }
        if let Some(plat) = platform.filter(|s| !s.is_empty()) {
            p.platform = plat.to_string();
        }
    }
    if let Some(ds) = borrowed.try_borrow_mut::<DomState>()
        && let Some(ref mut p) = ds.stealth_profile
    {
        if !user_agent.is_empty() {
            p.user_agent = user_agent.to_string();
        }
        if let Some(lang) = accept_language.filter(|s| !s.is_empty()) {
            let primary = lang.split(',').next().unwrap_or(lang).trim().to_string();
            if !primary.is_empty() {
                p.language = primary;
            }
        }
        if let Some(plat) = platform.filter(|s| !s.is_empty()) {
            p.platform = plat.to_string();
        }
    }
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn adler32(bytes: &[u8]) -> u32 {
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in bytes {
        s1 = (s1 + u32::from(b)) % 65_521;
        s2 = (s2 + s1) % 65_521;
    }
    (s2 << 16) | s1
}

fn push_png_chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let crc_start = out.len();
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    let c = crc32(&out[crc_start..]);
    out.extend_from_slice(&c.to_be_bytes());
}

/// Produce a valid minimal 1x1 white PNG (base64-encoded) with genuine PNG
/// headers, CRC32 checksums, and RFC 1950 zlib stream.
pub(crate) fn capture_screenshot_base64(
    _page: &mut Page,
    _format: Option<&str>,
    _quality: Option<u8>,
) -> String {
    let mut png = Vec::with_capacity(80);
    png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);

    let ihdr = [0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0];
    push_png_chunk(&mut png, b"IHDR", &ihdr);

    let raw = [0u8, 255, 255, 255];
    let len = raw.len() as u16;
    let nlen = !len;
    let mut zlib = Vec::with_capacity(2 + 5 + raw.len() + 4);
    zlib.push(0x78);
    zlib.push(0x01);
    zlib.push(0x01);
    zlib.extend_from_slice(&len.to_le_bytes());
    zlib.extend_from_slice(&nlen.to_le_bytes());
    zlib.extend_from_slice(&raw);
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
    push_png_chunk(&mut png, b"IDAT", &zlib);

    push_png_chunk(&mut png, b"IEND", &[]);
    base64::engine::general_purpose::STANDARD.encode(&png)
}
