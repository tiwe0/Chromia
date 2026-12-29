//! Pure-POD per-context state, WebGL context attributes (single-read WebIDL
//! §3.2.2 dictionary parser), private slot keys, and safe TypedArray helpers
//! for native `WebGLRenderingContext` and `WebGL2RenderingContext`.
//!
//! Architecture & safety invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global` cycles.
//! - All JS object references (`canvas`, currently bound program/buffers/
//!   textures/framebuffers/renderbuffers/VAO) live in `v8::Private` slots on
//!   the context object so V8 traces and collects cycles natively.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use deno_core::v8;

use crate::js_runtime::webidl::builder::{to_rust_string, try_get_prop, v8_str};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

/// Private slot holding the owning `HTMLCanvasElement` or `OffscreenCanvas`.
pub(super) const PRIV_WEBGL_CANVAS: &str = "__bo_webgl_canvas__";

/// Private slots for currently bound WebGL handles so `getParameter(*_BINDING)`
/// returns the exact JS handle object without any `v8::Global` cycle.
pub(super) const PRIV_BIND_PROGRAM: &str = "__bo_webgl_cur_program__";
pub(super) const PRIV_BIND_ARRAY_BUF: &str = "__bo_webgl_array_buf__";
pub(super) const PRIV_BIND_ELEM_BUF: &str = "__bo_webgl_elem_buf__";
pub(super) const PRIV_BIND_FBO: &str = "__bo_webgl_fbo__";
pub(super) const PRIV_BIND_RBO: &str = "__bo_webgl_rbo__";
pub(super) const PRIV_BIND_TEX_2D: &str = "__bo_webgl_tex_2d__";
pub(super) const PRIV_BIND_TEX_CUBE: &str = "__bo_webgl_tex_cube__";
pub(super) const PRIV_BIND_VAO: &str = "__bo_webgl_vao__";
pub(super) const PRIV_BIND_TFO: &str = "__bo_webgl_tfo__";

/// Maximum tracked handles per context to bound memory under adversarial JS.
pub(super) const MAX_HANDLES_PER_CTX: usize = 65_536;

/// Maximum byte length accepted by `bufferData` / `readPixels` (64 MiB cap).
pub(super) const MAX_WEBGL_BUFFER_BYTES: usize = 64 * 1024 * 1024;

/// Maximum source size per shader (1 MiB) and aggregate across a context (16 MiB).
pub(super) const MAX_SHADER_SOURCE_BYTES: usize = 1024 * 1024;
pub(super) const MAX_TOTAL_SHADER_SOURCE_BYTES: usize = 16 * 1024 * 1024;

/// Maximum explicit attribute bindings per program (`bindAttribLocation`).
pub(super) const MAX_ATTRIB_LOCATIONS_PER_PROGRAM: usize = 256;

/// Maximum dimension accepted for drawing buffer / canvas storage (16,384 px).
pub(super) const MAX_WEBGL_DIM: u32 = 16_384;

/// `WebGLContextAttributes` dictionary captured at `getContext` time.
#[derive(Debug, Clone)]
pub(super) struct WebGlContextAttrs {
    pub alpha: bool,
    pub antialias: bool,
    pub depth: bool,
    pub desynchronized: bool,
    pub fail_if_major_performance_caveat: bool,
    pub power_preference: String,
    pub premultiplied_alpha: bool,
    pub preserve_drawing_buffer: bool,
    pub stencil: bool,
    pub xr_compatible: bool,
}

impl Default for WebGlContextAttrs {
    fn default() -> Self {
        Self {
            alpha: true,
            antialias: true,
            depth: true,
            desynchronized: false,
            fail_if_major_performance_caveat: false,
            power_preference: "default".to_string(),
            premultiplied_alpha: true,
            preserve_drawing_buffer: false,
            stencil: false,
            xr_compatible: false,
        }
    }
}

fn read_opt_bool(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    name: &str,
    slot: &mut bool,
) -> Result<(), ()> {
    let v = try_get_prop(scope, obj, name)?;
    if !v.is_undefined() {
        *slot = v.boolean_value(scope);
    }
    Ok(())
}

/// WebIDL §3.2.2 single-read conversion of `WebGLContextAttributes`, propagating
/// any throwing property getter cleanly.
pub(super) fn parse_context_attrs(
    scope: &mut v8::PinScope,
    raw: Option<v8::Local<v8::Value>>,
) -> Result<WebGlContextAttrs, ()> {
    let mut out = WebGlContextAttrs::default();
    let Some(val) = raw else {
        return Ok(out);
    };
    if val.is_undefined() || val.is_null() {
        return Ok(out);
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(val) else {
        return Ok(out);
    };

    read_opt_bool(scope, obj, "alpha", &mut out.alpha)?;
    read_opt_bool(scope, obj, "antialias", &mut out.antialias)?;
    read_opt_bool(scope, obj, "depth", &mut out.depth)?;
    read_opt_bool(scope, obj, "desynchronized", &mut out.desynchronized)?;
    read_opt_bool(
        scope,
        obj,
        "failIfMajorPerformanceCaveat",
        &mut out.fail_if_major_performance_caveat,
    )?;
    {
        let v = try_get_prop(scope, obj, "powerPreference")?;
        if !v.is_undefined() {
            let s = to_rust_string(scope, v).ok_or(())?;
            if s == "default" || s == "low-power" || s == "high-performance" {
                out.power_preference = s;
            }
        }
    }
    read_opt_bool(
        scope,
        obj,
        "premultipliedAlpha",
        &mut out.premultiplied_alpha,
    )?;
    read_opt_bool(
        scope,
        obj,
        "preserveDrawingBuffer",
        &mut out.preserve_drawing_buffer,
    )?;
    read_opt_bool(scope, obj, "stencil", &mut out.stencil)?;
    read_opt_bool(scope, obj, "xrCompatible", &mut out.xr_compatible)?;
    Ok(out)
}

/// Serialize `WebGlContextAttrs` into a fresh plain JS object matching Chrome 148.
pub(super) fn attrs_to_v8_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    attrs: &WebGlContextAttrs,
) -> v8::Local<'s, v8::Object> {
    let obj = v8::Object::new(scope);
    let bool_fields: [(&str, bool); 9] = [
        ("alpha", attrs.alpha),
        ("antialias", attrs.antialias),
        ("depth", attrs.depth),
        ("desynchronized", attrs.desynchronized),
        (
            "failIfMajorPerformanceCaveat",
            attrs.fail_if_major_performance_caveat,
        ),
        ("premultipliedAlpha", attrs.premultiplied_alpha),
        ("preserveDrawingBuffer", attrs.preserve_drawing_buffer),
        ("stencil", attrs.stencil),
        ("xrCompatible", attrs.xr_compatible),
    ];
    for (k, v) in bool_fields {
        if let Some(ks) = v8_str(scope, k) {
            let bv = v8::Boolean::new(scope, v);
            let _ = obj.set(scope, ks.into(), bv.into());
        }
    }
    if let (Some(ks), Some(vs)) = (
        v8_str(scope, "powerPreference"),
        v8_str(scope, &attrs.power_preference),
    ) {
        let _ = obj.set(scope, ks.into(), vs.into());
    }
    obj
}

/// Per-shader metadata tracked inside [`WebGlContextState`].
#[derive(Debug, Clone)]
pub(super) struct ShaderRecord {
    pub shader_type: u32,
    pub source: String,
    pub compiled: bool,
    pub deleted: bool,
}

/// Per-program metadata tracked inside [`WebGlContextState`].
#[derive(Debug, Clone, Default)]
pub(super) struct ProgramRecord {
    pub attached_shaders: Vec<u32>,
    pub linked: bool,
    pub validated: bool,
    pub deleted: bool,
    pub attrib_locations: HashMap<String, i32>,
    pub active_attribs: Vec<(String, i32, u32)>,
    pub active_uniforms: Vec<(String, i32, u32)>,
}

/// Per-buffer metadata tracked inside [`WebGlContextState`].
#[derive(Debug, Clone, Default)]
pub(super) struct BufferRecord {
    pub size: usize,
    pub usage: u32,
}

/// Per-context WebGL 1 / WebGL 2 state stored in `WebIdlStore`.
pub(super) struct WebGlContextState {
    pub ctx_id: u64,
    pub is_webgl2: bool,
    pub canvas_id: i32,
    pub custom_storage_dims: bool,
    pub width: u32,
    pub height: u32,
    pub viewport: [i32; 4],
    pub scissor_box: [i32; 4],
    pub clear_color: [f32; 4],
    pub clear_depth: f32,
    pub clear_stencil: i32,
    pub color_mask: [bool; 4],
    pub depth_mask: bool,
    pub blend_color: [f32; 4],
    pub depth_range: [f32; 2],
    pub line_width: f32,
    pub active_texture: u32,
    pub pack_alignment: i32,
    pub unpack_alignment: i32,
    pub unpack_flip_y: bool,
    pub unpack_premultiply_alpha: bool,
    pub unpack_colorspace_conversion: u32,
    pub enabled_caps: HashSet<u32>,
    pub drawing_buffer_color_space: String,
    pub unpack_color_space: String,
    pub drawing_buffer_format: u32,
    pub context_lost: bool,
    pub last_error: u32,
    pub attrs: WebGlContextAttrs,
    pub next_handle_id: u32,
    pub total_shader_source_bytes: usize,
    pub shaders: HashMap<u32, ShaderRecord>,
    pub programs: HashMap<u32, ProgramRecord>,
    pub buffers: HashMap<u32, BufferRecord>,
    pub textures: HashSet<u32>,
    pub framebuffers: HashSet<u32>,
    pub renderbuffers: HashSet<u32>,
    pub queries: HashSet<u32>,
    pub samplers: HashSet<u32>,
    pub syncs: HashSet<u32>,
    pub transform_feedbacks: HashSet<u32>,
    pub vertex_arrays: HashSet<u32>,
    pub bound_array_buffer: Option<u32>,
    pub bound_element_buffer: Option<u32>,
    pub bound_texture_2d: Option<u32>,
    pub bound_texture_cube: Option<u32>,
    pub bound_framebuffer: Option<u32>,
    pub bound_renderbuffer: Option<u32>,
    pub bound_vertex_array: Option<u32>,
    pub bound_transform_feedback: Option<u32>,
    pub current_program: Option<u32>,
}

impl WebGlContextState {
    pub(super) fn new(
        ctx_id: u64,
        is_webgl2: bool,
        canvas_id: i32,
        width: u32,
        height: u32,
        attrs: WebGlContextAttrs,
    ) -> Self {
        let w = width.min(MAX_WEBGL_DIM);
        let h = height.min(MAX_WEBGL_DIM);
        let mut enabled_caps = HashSet::new();
        enabled_caps.insert(0x0BD0); // DITHER is enabled by default in WebGL
        Self {
            ctx_id,
            is_webgl2,
            canvas_id,
            custom_storage_dims: false,
            width: w,
            height: h,
            viewport: [0, 0, w as i32, h as i32],
            scissor_box: [0, 0, w as i32, h as i32],
            clear_color: [0.0, 0.0, 0.0, 0.0],
            clear_depth: 1.0,
            clear_stencil: 0,
            color_mask: [true, true, true, true],
            depth_mask: true,
            blend_color: [0.0, 0.0, 0.0, 0.0],
            depth_range: [0.0, 1.0],
            line_width: 1.0,
            active_texture: 0x84C0, // TEXTURE0
            pack_alignment: 4,
            unpack_alignment: 4,
            unpack_flip_y: false,
            unpack_premultiply_alpha: false,
            unpack_colorspace_conversion: 0x9244, // BROWSER_DEFAULT_WEBGL
            enabled_caps,
            drawing_buffer_color_space: "srgb".to_string(),
            unpack_color_space: "srgb".to_string(),
            drawing_buffer_format: 0x8058, // RGBA8
            context_lost: false,
            last_error: 0,
            attrs,
            next_handle_id: 1,
            total_shader_source_bytes: 0,
            shaders: HashMap::new(),
            programs: HashMap::new(),
            buffers: HashMap::new(),
            textures: HashSet::new(),
            framebuffers: HashSet::new(),
            renderbuffers: HashSet::new(),
            queries: HashSet::new(),
            samplers: HashSet::new(),
            syncs: HashSet::new(),
            transform_feedbacks: HashSet::new(),
            vertex_arrays: HashSet::new(),
            bound_array_buffer: None,
            bound_element_buffer: None,
            bound_texture_2d: None,
            bound_texture_cube: None,
            bound_framebuffer: None,
            bound_renderbuffer: None,
            bound_vertex_array: None,
            bound_transform_feedback: None,
            current_program: None,
        }
    }

    /// Prune a deleted shader once no live program references it.
    pub(super) fn maybe_prune_shader(&mut self, sid: u32) {
        let is_deleted = self.shaders.get(&sid).is_some_and(|s| s.deleted);
        if !is_deleted {
            return;
        }
        let still_attached = self
            .programs
            .values()
            .any(|p| !p.deleted && p.attached_shaders.contains(&sid));
        if !still_attached {
            if let Some(sh) = self.shaders.remove(&sid) {
                self.total_shader_source_bytes = self
                    .total_shader_source_bytes
                    .saturating_sub(sh.source.len());
            }
        }
    }

    /// Allocate a monotonically increasing handle ID (returns `None` if cap hit).
    pub(super) fn alloc_id(&mut self, current_len: usize) -> Option<u32> {
        if current_len >= MAX_HANDLES_PER_CTX {
            self.record_error(0x0505); // OUT_OF_MEMORY
            return None;
        }
        let id = self.next_handle_id;
        self.next_handle_id = self.next_handle_id.wrapping_add(1).max(1);
        Some(id)
    }

    /// Record the first WebGL error code until cleared by `getError()`.
    pub(super) fn record_error(&mut self, code: u32) {
        if self.last_error == 0 {
            self.last_error = code;
        }
    }
}

/// Per-isolate monotonic context ID allocator stored in `WebIdlStore`.
#[derive(Default)]
pub(super) struct WebGlModuleState {
    pub next_ctx_id: u64,
}

impl WebGlModuleState {
    pub(super) fn alloc_ctx_id(scope: &mut v8::PinScope) -> u64 {
        let Some(rc) = WebIdlStore::clone_module_rc(scope, Self::default) else {
            return 1;
        };
        let mut st = rc.borrow_mut();
        st.next_ctx_id = st.next_ctx_id.wrapping_add(1).max(1);
        st.next_ctx_id
    }
}

/// Extract [`WebGlContextState`] from either a `WebGLRenderingContext` or
/// `WebGL2RenderingContext` receiver (V8's `Signature` already guarantees the
/// receiver matches the specific prototype being invoked).
pub(super) fn clone_ctx_state(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
) -> Option<Rc<RefCell<WebGlContextState>>> {
    WebIdlStore::clone_rc::<WebGlContextState>(
        scope,
        this.into(),
        InterfaceId::WebGlRenderingContext,
    )
    .or_else(|| {
        WebIdlStore::clone_rc::<WebGlContextState>(
            scope,
            this.into(),
            InterfaceId::WebGl2RenderingContext,
        )
    })
}

/// Construct a V8 `Float32Array` populated safely from `vals` (zero `unsafe`,
/// zero `get_backing_store`).
pub(super) fn new_f32_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    vals: &[f32],
) -> Option<v8::Local<'s, v8::Value>> {
    let mut bytes = Vec::with_capacity(vals.len() * 4);
    for &f in vals {
        bytes.extend_from_slice(&f.to_ne_bytes());
    }
    let store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
    let ab = v8::ArrayBuffer::with_backing_store(scope, &store);
    v8::Float32Array::new(scope, ab, 0, vals.len()).map(Into::into)
}

/// Construct a V8 `Int32Array` populated safely from `vals` (zero `unsafe`,
/// zero `get_backing_store`).
pub(super) fn new_i32_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    vals: &[i32],
) -> Option<v8::Local<'s, v8::Value>> {
    let mut bytes = Vec::with_capacity(vals.len() * 4);
    for &i in vals {
        bytes.extend_from_slice(&i.to_ne_bytes());
    }
    let store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
    let ab = v8::ArrayBuffer::with_backing_store(scope, &store);
    v8::Int32Array::new(scope, ab, 0, vals.len()).map(Into::into)
}
