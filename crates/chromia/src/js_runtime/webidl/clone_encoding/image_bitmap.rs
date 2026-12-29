//! Native V8 implementation of WHATWG HTML §4.12.5.1.18 `ImageBitmap` and
//! `createImageBitmap` (`[Exposed=(Window,Worker)]`).
//!
//! Safety & GC invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero `v8::Global` cycles.
//! - Pixel data is stored in pure-Rust `Vec<u8>` guarded by strict dimension
//!   and byte-size caps (`MAX_BITMAP_DIM`, `MAX_BITMAP_BYTES`).
//! - `ImageData.data` reads use `v8::ArrayBufferView::copy_contents` (never
//!   raw `get_backing_store` slicing).

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use crate::dom::node::NodeData;
use crate::dom::NodeId;
use crate::js_runtime::webidl::blob;
use crate::js_runtime::webidl::builder::{
    get_prop, make_rejected_promise, make_resolved_promise, try_get_opt_string, try_get_opt_u32,
    try_get_prop, InterfaceBuilder,
};
use crate::js_runtime::webidl::dom;
use crate::js_runtime::webidl::dom_exception::new_dom_exception;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

/// Maximum permitted `ImageBitmap` dimension along either axis (matches Chrome
/// texture/canvas bounds and prevents DoS allocations).
pub(crate) const MAX_BITMAP_DIM: u32 = 16_384;

/// Maximum RGBA pixel buffer size stored inside an `ImageBitmap` (64 MiB).
pub(crate) const MAX_BITMAP_BYTES: usize = 64 * 1024 * 1024;

/// Pure-Rust backing state for a native `ImageBitmap` instance.
#[derive(Debug, Clone)]
pub(crate) struct ImageBitmapState {
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Optional tightly packed RGBA8 pixels (`width * height * 4` bytes) or
    /// empty when constructed from an unbacked synthetic canvas/element source.
    pub(crate) pixels: Vec<u8>,
    pub(crate) closed: bool,
}

/// Construct a native `ImageBitmap` instance directly from Rust state.
pub(crate) fn new_image_bitmap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: ImageBitmapState,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::ImageBitmap,
        Rc::new(RefCell::new(state)),
    )
}

/// Clone an `ImageBitmap`'s backing state for `structuredClone`, returning
/// `Ok(None)` if `val` is not an `ImageBitmap` and `Err(())` if it is detached.
pub(crate) fn clone_image_bitmap_state(
    scope: &v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Result<Option<ImageBitmapState>, ()> {
    let Some(rc) = WebIdlStore::clone_rc::<ImageBitmapState>(scope, val, InterfaceId::ImageBitmap)
    else {
        return Ok(None);
    };
    let st = rc.borrow();
    if st.closed {
        return Err(());
    }
    Ok(Some(ImageBitmapState {
        width: st.width,
        height: st.height,
        pixels: st.pixels.clone(),
        closed: false,
    }))
}

/// Clone an `ImageBitmap`'s `(width, height, pixels)` for Canvas2D `drawImage` /
/// `createPattern`, returning `Ok(None)` if not an `ImageBitmap` and `Err(())`
/// if detached.
pub(crate) fn clone_image_bitmap_pixels(
    scope: &v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Result<Option<(u32, u32, Vec<u8>)>, ()> {
    Ok(clone_image_bitmap_state(scope, val)?.map(|st| (st.width, st.height, st.pixels)))
}

/// Check whether an `ImageBitmap` is already closed/detached.
pub(crate) fn is_image_bitmap_detached(scope: &v8::PinScope, val: v8::Local<v8::Value>) -> bool {
    WebIdlStore::clone_rc::<ImageBitmapState>(scope, val, InterfaceId::ImageBitmap)
        .map(|rc| rc.borrow().closed)
        .unwrap_or(false)
}

/// Transfer an `ImageBitmap`'s state out and detach (close) the source.
pub(crate) fn take_image_bitmap_for_transfer(
    scope: &v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Option<ImageBitmapState> {
    let rc = WebIdlStore::clone_rc::<ImageBitmapState>(scope, val, InterfaceId::ImageBitmap)?;
    let mut st = rc.borrow_mut();
    if st.closed {
        return None;
    }
    let moved = ImageBitmapState {
        width: st.width,
        height: st.height,
        pixels: std::mem::take(&mut st.pixels),
        closed: false,
    };
    st.closed = true;
    st.width = 0;
    st.height = 0;
    Some(moved)
}

fn ib_get_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<ImageBitmapState>(
        scope,
        args.this().into(),
        InterfaceId::ImageBitmap,
    ) {
        let st = rc.borrow();
        rv.set_uint32(if st.closed { 0 } else { st.width });
    }
}

fn ib_get_height<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<ImageBitmapState>(
        scope,
        args.this().into(),
        InterfaceId::ImageBitmap,
    ) {
        let st = rc.borrow();
        rv.set_uint32(if st.closed { 0 } else { st.height });
    }
}

fn ib_close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<ImageBitmapState>(
        scope,
        args.this().into(),
        InterfaceId::ImageBitmap,
    ) {
        let mut st = rc.borrow_mut();
        st.closed = true;
        st.width = 0;
        st.height = 0;
        st.pixels.clear();
        st.pixels.shrink_to_fit();
    }
}

/// Register the `ImageBitmap` WebIDL interface into the current context.
pub(super) fn install_interface(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::ImageBitmap)
        .getter("width", ib_get_width)
        .getter("height", ib_get_height)
        .method("close", ib_close, 0)
        .finish();
}

// ============================================================================
// createImageBitmap(image, [sx, sy, sw, sh], [options])
// ============================================================================

enum BitmapErr {
    Type(String),
    Range(String),
    Dom(&'static str, String),
    JsException,
}

fn reject_err<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    err: BitmapErr,
    caught: Option<v8::Local<'s, v8::Value>>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let reason: v8::Local<v8::Value> = match err {
        BitmapErr::JsException => caught.unwrap_or_else(|| {
            v8::String::new(scope, "createImageBitmap failed")
                .map(|s| v8::Exception::type_error(scope, s))
                .unwrap_or_else(|| v8::undefined(scope).into())
        }),
        BitmapErr::Type(msg) => v8::String::new(scope, &msg)
            .map(|s| v8::Exception::type_error(scope, s))
            .unwrap_or_else(|| v8::undefined(scope).into()),
        BitmapErr::Range(msg) => v8::String::new(scope, &msg)
            .map(|s| v8::Exception::range_error(scope, s))
            .unwrap_or_else(|| v8::undefined(scope).into()),
        BitmapErr::Dom(name, msg) => new_dom_exception(scope, &msg, name)
            .map(Into::into)
            .unwrap_or_else(|| {
                v8::String::new(scope, &msg)
                    .map(|s| v8::Exception::error(scope, s))
                    .unwrap_or_else(|| v8::undefined(scope).into())
            }),
    };
    make_rejected_promise(scope, reason)
}

#[derive(Default)]
struct ParsedOptions {
    resize_width: Option<u32>,
    resize_height: Option<u32>,
    flip_y: bool,
}

fn parse_options(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Result<ParsedOptions, BitmapErr> {
    if val.is_undefined() || val.is_null() {
        return Ok(ParsedOptions::default());
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(val) else {
        return Err(BitmapErr::Type(
            "Failed to execute 'createImageBitmap': parameter 'options' is not an object."
                .to_string(),
        ));
    };

    let mut opts = ParsedOptions::default();
    if let Some(orient) =
        try_get_opt_string(scope, obj, "imageOrientation").map_err(|()| BitmapErr::JsException)?
    {
        match orient.as_str() {
            "none" | "from-image" => {}
            "flipY" => opts.flip_y = true,
            other => {
                return Err(BitmapErr::Type(format!(
                    "Failed to execute 'createImageBitmap': The provided value '{other}' is not a valid enum value of type ImageOrientation."
                )));
            }
        }
    }
    if let Some(pm) =
        try_get_opt_string(scope, obj, "premultiplyAlpha").map_err(|()| BitmapErr::JsException)?
    {
        if !matches!(pm.as_str(), "none" | "premultiply" | "default") {
            return Err(BitmapErr::Type(format!(
                "Failed to execute 'createImageBitmap': The provided value '{pm}' is not a valid enum value of type PremultiplyAlpha."
            )));
        }
    }
    if let Some(cs) = try_get_opt_string(scope, obj, "colorSpaceConversion")
        .map_err(|()| BitmapErr::JsException)?
    {
        if !matches!(cs.as_str(), "none" | "default") {
            return Err(BitmapErr::Type(format!(
                "Failed to execute 'createImageBitmap': The provided value '{cs}' is not a valid enum value of type ColorSpaceConversion."
            )));
        }
    }
    if let Some(rq) =
        try_get_opt_string(scope, obj, "resizeQuality").map_err(|()| BitmapErr::JsException)?
    {
        if !matches!(rq.as_str(), "pixelated" | "low" | "medium" | "high") {
            return Err(BitmapErr::Type(format!(
                "Failed to execute 'createImageBitmap': The provided value '{rq}' is not a valid enum value of type ResizeQuality."
            )));
        }
    }
    if let Some(rw) =
        try_get_opt_u32(scope, obj, "resizeWidth").map_err(|()| BitmapErr::JsException)?
    {
        if rw == 0 {
            return Err(BitmapErr::Dom(
                "InvalidStateError",
                "Failed to execute 'createImageBitmap': The resize width is 0.".to_string(),
            ));
        }
        opts.resize_width = Some(rw);
    }
    if let Some(rh) =
        try_get_opt_u32(scope, obj, "resizeHeight").map_err(|()| BitmapErr::JsException)?
    {
        if rh == 0 {
            return Err(BitmapErr::Dom(
                "InvalidStateError",
                "Failed to execute 'createImageBitmap': The resize height is 0.".to_string(),
            ));
        }
        opts.resize_height = Some(rh);
    }
    Ok(opts)
}

fn read_u32_dim(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Result<Option<u32>, BitmapErr> {
    let val = try_get_prop(scope, obj, key).map_err(|()| BitmapErr::JsException)?;
    if val.is_undefined() || val.is_null() {
        return Ok(None);
    }
    let Some(n) = val.number_value(scope) else {
        return Err(BitmapErr::JsException);
    };
    if !n.is_finite() || n < 0.0 {
        return Ok(Some(0));
    }
    Ok(Some((n as u64).min(u32::MAX as u64) as u32))
}

enum JsSourceKind {
    ImageData,
    OffscreenCanvas,
    HtmlCanvas,
    HtmlImage,
    HtmlVideo,
    SvgImage,
}

fn invalid_source_err() -> BitmapErr {
    BitmapErr::Type(
        "Failed to execute 'createImageBitmap': The provided value is not of type '(Blob or HTMLCanvasElement or HTMLImageElement or HTMLVideoElement or ImageBitmap or ImageData or OffscreenCanvas or SVGImageElement)'.".to_string(),
    )
}

fn proto_matches_ctor(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    global: v8::Local<v8::Object>,
    ctor_name: &str,
) -> bool {
    v8::tc_scope!(let tc, scope);
    let Some(ctor_val) = get_prop(tc, global, ctor_name) else {
        return false;
    };
    if tc.has_caught() {
        return false;
    }
    let Ok(ctor_obj) = v8::Local::<v8::Object>::try_from(ctor_val) else {
        return false;
    };
    let Some(target_proto) = get_prop(tc, ctor_obj, "prototype") else {
        return false;
    };
    if tc.has_caught() || !target_proto.is_object() {
        return false;
    }
    let mut cur = obj.get_prototype(tc);
    for _ in 0..32 {
        let Some(proto_val) = cur else {
            break;
        };
        if tc.has_caught() || proto_val.is_null() || proto_val.is_undefined() {
            break;
        }
        if proto_val.strict_equals(target_proto) {
            return true;
        }
        let Ok(proto_obj) = v8::Local::<v8::Object>::try_from(proto_val) else {
            break;
        };
        cur = proto_obj.get_prototype(tc);
    }
    false
}

fn has_global_prototype(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    ctor_name: &str,
) -> bool {
    let cur_global = scope.get_current_context().global(scope);
    if proto_matches_ctor(scope, obj, cur_global, ctor_name) {
        return true;
    }
    if let Some(creation_ctx) = obj.get_creation_context(scope) {
        let creation_global = creation_ctx.global(scope);
        if !creation_global.same_value(cur_global.into()) {
            return proto_matches_ctor(scope, obj, creation_global, ctor_name);
        }
    }
    false
}

fn classify_js_source(
    scope: &mut v8::PinScope,
    source: v8::Local<v8::Value>,
    obj: v8::Local<v8::Object>,
) -> Option<JsSourceKind> {
    if WebIdlStore::is_instance(scope, source, InterfaceId::Element) {
        let node_id = dom::try_node_id(scope, source)?;
        let is_svg = WebIdlStore::is_instance(scope, source, InterfaceId::SvgElement);
        let tag_lower = dom::arena_ops::with_dom(scope, |arena| {
            let node = arena.get(NodeId::from_raw(node_id))?;
            match &node.data {
                NodeData::Element(el) => Some(el.name.local.to_ascii_lowercase()),
                _ => None,
            }
        })
        .flatten()?;
        return if is_svg {
            (tag_lower == "image").then_some(JsSourceKind::SvgImage)
        } else {
            match tag_lower.as_str() {
                "canvas" => Some(JsSourceKind::HtmlCanvas),
                "img" => Some(JsSourceKind::HtmlImage),
                "video" => Some(JsSourceKind::HtmlVideo),
                _ => None,
            }
        };
    }
    match WebIdlStore::interface_of(scope, source) {
        Some(InterfaceId::OffscreenCanvas) => Some(JsSourceKind::OffscreenCanvas),
        Some(InterfaceId::ImageData) => Some(JsSourceKind::ImageData),
        None | Some(InterfaceId::EventTarget)
            if has_global_prototype(scope, obj, "OffscreenCanvas") =>
        {
            Some(JsSourceKind::OffscreenCanvas)
        }
        None if has_global_prototype(scope, obj, "ImageData") => Some(JsSourceKind::ImageData),
        _ => None,
    }
}

fn extract_source(
    scope: &mut v8::PinScope,
    source: v8::Local<v8::Value>,
) -> Result<(u32, u32, Vec<u8>), BitmapErr> {
    // 1. Existing ImageBitmap
    if WebIdlStore::is_instance(scope, source, InterfaceId::ImageBitmap) {
        let st = clone_image_bitmap_state(scope, source)
            .map_err(|()| {
                BitmapErr::Dom(
                    "InvalidStateError",
                    "Failed to execute 'createImageBitmap': The input ImageBitmap has been detached."
                        .to_string(),
                )
            })?
            .ok_or_else(|| {
                BitmapErr::Type("Failed to execute 'createImageBitmap': invalid ImageBitmap.".into())
            })?;
        return Ok((st.width, st.height, st.pixels));
    }

    // 2. Blob / File — enforce dimension & allocation limits BEFORE decoding
    if WebIdlStore::is_instance(scope, source, InterfaceId::Blob) {
        let decode_err = || {
            BitmapErr::Dom(
                "InvalidStateError",
                "Failed to execute 'createImageBitmap': The source image could not be decoded."
                    .to_string(),
            )
        };
        let (bytes, _mime) = blob::blob_bytes_and_type(scope, source).ok_or_else(decode_err)?;
        if bytes.is_empty() {
            return Err(decode_err());
        }
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_BITMAP_DIM);
        limits.max_image_height = Some(MAX_BITMAP_DIM);
        limits.max_alloc = Some(MAX_BITMAP_BYTES as u64);

        let mut dim_reader = image::ImageReader::new(std::io::Cursor::new(&bytes))
            .with_guessed_format()
            .map_err(|_| decode_err())?;
        dim_reader.limits(limits.clone());
        let (hdr_w, hdr_h) = dim_reader.into_dimensions().map_err(|_| decode_err())?;
        let hdr_bytes = (hdr_w as u64)
            .saturating_mul(hdr_h as u64)
            .saturating_mul(4);
        if hdr_w == 0
            || hdr_h == 0
            || hdr_w > MAX_BITMAP_DIM
            || hdr_h > MAX_BITMAP_DIM
            || hdr_bytes > MAX_BITMAP_BYTES as u64
        {
            return Err(BitmapErr::Dom(
                "InvalidStateError",
                "Failed to execute 'createImageBitmap': Decoded image dimensions are out of bounds."
                    .to_string(),
            ));
        }

        let mut reader = image::ImageReader::new(std::io::Cursor::new(&bytes))
            .with_guessed_format()
            .map_err(|_| decode_err())?;
        reader.limits(limits);
        let img = reader.decode().map_err(|_| decode_err())?;
        let w = img.width();
        let h = img.height();
        let byte_len = (w as usize).saturating_mul(h as usize).saturating_mul(4);
        if w == 0
            || h == 0
            || w > MAX_BITMAP_DIM
            || h > MAX_BITMAP_DIM
            || byte_len > MAX_BITMAP_BYTES
        {
            return Err(BitmapErr::Dom(
                "InvalidStateError",
                "Failed to execute 'createImageBitmap': Decoded image dimensions are out of bounds."
                    .to_string(),
            ));
        }
        return Ok((w, h, img.to_rgba8().into_raw()));
    }

    // 3. Strictly validated spec JS object sources: ImageData, OffscreenCanvas,
    //    HTMLCanvasElement, HTMLImageElement, HTMLVideoElement, SVGImageElement
    let Ok(obj) = v8::Local::<v8::Object>::try_from(source) else {
        return Err(invalid_source_err());
    };
    let Some(kind) = classify_js_source(scope, source, obj) else {
        return Err(invalid_source_err());
    };

    if matches!(kind, JsSourceKind::ImageData) {
        let data_val = try_get_prop(scope, obj, "data").map_err(|()| BitmapErr::JsException)?;
        let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(data_val) else {
            return Err(invalid_source_err());
        };
        if view.buffer(scope).is_some_and(|ab| ab.was_detached()) {
            return Err(BitmapErr::Dom(
                "InvalidStateError",
                "Failed to execute 'createImageBitmap': The source ImageData buffer is detached."
                    .to_string(),
            ));
        }
        let w = read_u32_dim(scope, obj, "width")?.unwrap_or(0);
        let h = read_u32_dim(scope, obj, "height")?.unwrap_or(0);
        let expected = (w as usize).saturating_mul(h as usize).saturating_mul(4);
        if w == 0 || h == 0 || w > MAX_BITMAP_DIM || h > MAX_BITMAP_DIM {
            return Err(BitmapErr::Dom(
                "InvalidStateError",
                "Failed to execute 'createImageBitmap': The source ImageData width or height is 0."
                    .to_string(),
            ));
        }
        let mut pixels = Vec::new();
        if expected > 0 && expected <= MAX_BITMAP_BYTES && view.byte_length() >= expected {
            pixels.resize(expected, 0);
            let _ = view.copy_contents(&mut pixels);
        }
        return Ok((w, h, pixels));
    }

    let (w, h) = match kind {
        JsSourceKind::HtmlImage => {
            let nw = read_u32_dim(scope, obj, "naturalWidth")?.unwrap_or(0);
            let nh = read_u32_dim(scope, obj, "naturalHeight")?.unwrap_or(0);
            if nw > 0 && nh > 0 {
                (nw, nh)
            } else {
                (
                    read_u32_dim(scope, obj, "width")?.unwrap_or(0),
                    read_u32_dim(scope, obj, "height")?.unwrap_or(0),
                )
            }
        }
        JsSourceKind::HtmlVideo => {
            let vw = read_u32_dim(scope, obj, "videoWidth")?.unwrap_or(0);
            let vh = read_u32_dim(scope, obj, "videoHeight")?.unwrap_or(0);
            if vw > 0 && vh > 0 {
                (vw, vh)
            } else {
                (
                    read_u32_dim(scope, obj, "width")?.unwrap_or(0),
                    read_u32_dim(scope, obj, "height")?.unwrap_or(0),
                )
            }
        }
        JsSourceKind::HtmlCanvas | JsSourceKind::OffscreenCanvas | JsSourceKind::SvgImage => (
            read_u32_dim(scope, obj, "width")?.unwrap_or(0),
            read_u32_dim(scope, obj, "height")?.unwrap_or(0),
        ),
        JsSourceKind::ImageData => unreachable!(),
    };
    if w == 0 || h == 0 {
        return Err(BitmapErr::Dom(
            "InvalidStateError",
            "Failed to execute 'createImageBitmap': The source image width or height is 0."
                .to_string(),
        ));
    }
    Ok((w.min(MAX_BITMAP_DIM), h.min(MAX_BITMAP_DIM), Vec::new()))
}

fn crop_pixels(
    src_w: u32,
    src_h: u32,
    src: &[u8],
    sx: i32,
    sy: i32,
    sw: i32,
    sh: i32,
) -> (u32, u32, Vec<u8>) {
    let out_w = sw.unsigned_abs().min(MAX_BITMAP_DIM);
    let out_h = sh.unsigned_abs().min(MAX_BITMAP_DIM);
    let origin_x = if sw < 0 { sx.saturating_add(sw) } else { sx };
    let origin_y = if sh < 0 { sy.saturating_add(sh) } else { sy };

    let expected_src = (src_w as usize)
        .saturating_mul(src_h as usize)
        .saturating_mul(4);
    let expected_out = (out_w as usize)
        .saturating_mul(out_h as usize)
        .saturating_mul(4);
    if src.len() != expected_src || expected_out == 0 || expected_out > MAX_BITMAP_BYTES {
        return (out_w, out_h, Vec::new());
    }

    let mut dst = vec![0u8; expected_out];
    for y in 0..out_h {
        let sy_i = i64::from(origin_y) + i64::from(y);
        if sy_i < 0 || sy_i >= i64::from(src_h) {
            continue;
        }
        for x in 0..out_w {
            let sx_i = i64::from(origin_x) + i64::from(x);
            if sx_i < 0 || sx_i >= i64::from(src_w) {
                continue;
            }
            let s_off = ((sy_i as usize) * (src_w as usize) + (sx_i as usize)) * 4;
            let d_off = ((y as usize) * (out_w as usize) + (x as usize)) * 4;
            dst[d_off..d_off + 4].copy_from_slice(&src[s_off..s_off + 4]);
        }
    }
    (out_w, out_h, dst)
}

fn flip_pixels_y(w: u32, h: u32, pixels: &mut [u8]) {
    let row_bytes = (w as usize).saturating_mul(4);
    if row_bytes == 0 || pixels.len() != row_bytes.saturating_mul(h as usize) {
        return;
    }
    for y in 0..(h as usize) / 2 {
        let top = y * row_bytes;
        let bot = (h as usize - 1 - y) * row_bytes;
        for i in 0..row_bytes {
            pixels.swap(top + i, bot + i);
        }
    }
}

fn run_create_image_bitmap(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
) -> Result<ImageBitmapState, BitmapErr> {
    let argc = args.length();
    if argc < 1 {
        return Err(BitmapErr::Type(
            "Failed to execute 'createImageBitmap': 1 argument required, but only 0 present."
                .to_string(),
        ));
    }

    let (crop, opts_val) = match argc {
        1 => (None, v8::undefined(scope).into()),
        2 => (None, args.get(1)),
        3 | 4 => {
            return Err(BitmapErr::Type(format!(
                "Failed to execute 'createImageBitmap': Valid arities are: [1, 2, 5, 6], but {argc} arguments provided."
            )));
        }
        5 => {
            let sx = args
                .get(1)
                .int32_value(scope)
                .ok_or(BitmapErr::JsException)?;
            let sy = args
                .get(2)
                .int32_value(scope)
                .ok_or(BitmapErr::JsException)?;
            let sw = args
                .get(3)
                .int32_value(scope)
                .ok_or(BitmapErr::JsException)?;
            let sh = args
                .get(4)
                .int32_value(scope)
                .ok_or(BitmapErr::JsException)?;
            (Some((sx, sy, sw, sh)), v8::undefined(scope).into())
        }
        _ => {
            let sx = args
                .get(1)
                .int32_value(scope)
                .ok_or(BitmapErr::JsException)?;
            let sy = args
                .get(2)
                .int32_value(scope)
                .ok_or(BitmapErr::JsException)?;
            let sw = args
                .get(3)
                .int32_value(scope)
                .ok_or(BitmapErr::JsException)?;
            let sh = args
                .get(4)
                .int32_value(scope)
                .ok_or(BitmapErr::JsException)?;
            (Some((sx, sy, sw, sh)), args.get(5))
        }
    };

    if let Some((_, _, sw, sh)) = crop {
        if sw == 0 || sh == 0 {
            return Err(BitmapErr::Range(
                "Failed to execute 'createImageBitmap': The crop rect width or height is 0."
                    .to_string(),
            ));
        }
    }

    let opts = parse_options(scope, opts_val)?;
    let (mut w, mut h, mut pixels) = extract_source(scope, args.get(0))?;

    if let Some((sx, sy, sw, sh)) = crop {
        let (cw, ch, cp) = crop_pixels(w, h, &pixels, sx, sy, sw, sh);
        w = cw;
        h = ch;
        pixels = cp;
    }

    if opts.flip_y && !pixels.is_empty() {
        flip_pixels_y(w, h, &mut pixels);
    }

    match (opts.resize_width, opts.resize_height) {
        (Some(rw), Some(rh)) => {
            w = rw.min(MAX_BITMAP_DIM);
            h = rh.min(MAX_BITMAP_DIM);
            pixels.clear();
        }
        (Some(rw), None) => {
            let scaled_h = ((h as f64) * (rw as f64) / (w.max(1) as f64))
                .round()
                .max(1.0) as u32;
            w = rw.min(MAX_BITMAP_DIM);
            h = scaled_h.min(MAX_BITMAP_DIM);
            pixels.clear();
        }
        (None, Some(rh)) => {
            let scaled_w = ((w as f64) * (rh as f64) / (h.max(1) as f64))
                .round()
                .max(1.0) as u32;
            w = scaled_w.min(MAX_BITMAP_DIM);
            h = rh.min(MAX_BITMAP_DIM);
            pixels.clear();
        }
        (None, None) => {}
    }

    Ok(ImageBitmapState {
        width: w,
        height: h,
        pixels,
        closed: false,
    })
}

/// Native V8 callback for `globalThis.createImageBitmap(image, ...)`.
pub(super) fn create_image_bitmap_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let result = {
        v8::tc_scope!(let tc, scope);
        match run_create_image_bitmap(tc, &args) {
            Ok(state) => Ok(state),
            Err(err) => {
                let exc = tc.exception();
                Err((err, exc))
            }
        }
    };
    match result {
        Ok(state) => {
            if let Some(bm) = new_image_bitmap(scope, state) {
                if let Some(p) = make_resolved_promise(scope, bm.into()) {
                    rv.set(p.into());
                }
            }
        }
        Err((err, caught)) => {
            if let Some(p) = reject_err(scope, err, caught) {
                rv.set(p.into());
            }
        }
    }
}
