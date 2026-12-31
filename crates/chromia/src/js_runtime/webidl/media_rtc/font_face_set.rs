//! Native V8 `FontFaceSet` (`201`, `[Exposed=(Window,Worker), NoInterfaceObject]`,
//! parent `EventTarget`), OS-coherent system font seeding, CSS font shorthand
//! parsing for `check()`/`load()`, and `Document.prototype.fonts` / Worker
//! `self.fonts` installation.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::font_face::{FontFaceState, MAX_FONT_FACES};
use super::shared::{
    define_getter_prop, get_event_handler, make_rejected_type_error, read_os_name,
    set_event_handler,
};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_private, get_prop, make_array_iterator, make_rejected_promise,
    make_resolved_promise, set_private, set_symbol_iterator_alias, throw_type_error,
    to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_FFS_FACES: &str = "__bo_ffs_faces__";
const PRIV_FFS_READY_PROM: &str = "__bo_ffs_ready_prom__";
const PRIV_FFS_ONLOADING: &str = "__bo_ffs_onloading__";
const PRIV_FFS_ONLOADINGDONE: &str = "__bo_ffs_onloadingdone__";
const PRIV_FFS_ONLOADINGERROR: &str = "__bo_ffs_onloadingerror__";
pub(super) const PRIV_REALM_FONTS: &str = "__bo_realm_font_face_set__";

const WINDOWS_FONTS: &[&str] = &[
    "Aldhabi",
    "Arial",
    "Arial Black",
    "Bahnschrift",
    "Calibri",
    "Cambria",
    "Cambria Math",
    "Comic Sans MS",
    "Consolas",
    "Courier New",
    "Gadugi",
    "Georgia",
    "HoloLens MDL2 Assets",
    "Impact",
    "Ink Free",
    "Javanese Text",
    "Leelawadee UI",
    "Lucida Console",
    "Myanmar Text",
    "Nirmala UI",
    "Segoe Fluent Icons",
    "Segoe MDL2 Assets",
    "Segoe UI",
    "Segoe UI Emoji",
    "Tahoma",
    "Times New Roman",
    "Trebuchet MS",
    "Verdana",
];

const MACOS_FONTS: &[&str] = &[
    "American Typewriter",
    "American Typewriter Semibold",
    "Apple SD Gothic Neo",
    "Apple SD Gothic Neo ExtraBold",
    "Arial",
    "Arial Black",
    "Courier New",
    "Futura",
    "Futura Bold",
    "Galvji",
    "Geneva",
    "Georgia",
    "Helvetica",
    "Helvetica Neue",
    "InaiMathi",
    "InaiMathi Bold",
    "Kohinoor Devanagari",
    "Kohinoor Devanagari Medium",
    "Lucida Grande",
    "Luminari",
    "Menlo",
    "Monaco",
    "MuktaMahee Regular",
    "PingFang HK",
    "PingFang HK Light",
    "PingFang SC",
    "SF Pro",
    "STIX Two Math Regular",
    "STIX Two Text Regular",
    "SignPainter-HouseScript Semibold",
    "Times New Roman",
    "Trebuchet MS",
    "Verdana",
];

const LINUX_FONTS: &[&str] = &[
    "Arial",
    "Courier New",
    "DejaVu Sans",
    "DejaVu Sans Mono",
    "DejaVu Serif",
    "Liberation Mono",
    "Liberation Sans",
    "Liberation Serif",
    "Noto Color Emoji",
    "Noto Sans",
    "Times New Roman",
    "Ubuntu",
    "Verdana",
];

struct FontFaceSetState {
    status: &'static str,
}

fn system_fonts_for_os(os_name: &str) -> &'static [&'static str] {
    match os_name {
        "Windows" => WINDOWS_FONTS,
        "macOS" => MACOS_FONTS,
        _ => LINUX_FONTS,
    }
}

/// Returns `true` when `family` is installed in the OS-coherent system font
/// allowlist for `os_name` (used by both `document.fonts.check` and
/// `FontFace.prototype.load()` for `local(...)` descriptors).
pub(super) fn is_system_font_installed(os_name: &str, family: &str) -> bool {
    let clean = family.trim().trim_matches(|c| c == '"' || c == '\'').trim();
    if clean.is_empty() {
        return false;
    }
    system_fonts_for_os(os_name)
        .iter()
        .any(|f| f.eq_ignore_ascii_case(clean))
}

fn ffs_faces_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<v8::Object>,
) -> v8::Local<'s, v8::Array> {
    if let Some(val) = get_private(scope, this, PRIV_FFS_FACES)
        && let Ok(arr) = v8::Local::<v8::Array>::try_from(val)
    {
        return arr;
    }
    let arr = v8::Array::new(scope, 0);
    set_private(scope, this, PRIV_FFS_FACES, arr.into());
    arr
}

fn parse_css_font_families(font_spec: &str) -> Vec<String> {
    // Strip CSS font-size shorthand prefix (e.g. "bold 12px 'Times New Roman', Arial").
    let mut after_size = font_spec;
    let bytes = font_spec.as_bytes();
    for unit in ["px", "pt", "em", "rem", "%", "vh", "vw"] {
        if let Some(pos) = font_spec.to_ascii_lowercase().find(unit)
            && pos > 0
            && bytes[pos - 1].is_ascii_digit()
        {
            let end = pos + unit.len();
            let mut rest = font_spec[end..].trim_start();
            if let Some(stripped) = rest.strip_prefix('/') {
                rest = stripped
                    .trim_start_matches(|c: char| !c.is_whitespace())
                    .trim_start();
            }
            after_size = rest;
            break;
        }
    }
    after_size
        .split(',')
        .map(|part| {
            part.trim()
                .trim_matches(|c| c == '"' || c == '\'')
                .trim()
                .to_ascii_lowercase()
        })
        .filter(|s| !s.is_empty())
        .collect()
}

fn ffs_check_matches(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    font_spec: &str,
) -> bool {
    let families = parse_css_font_families(font_spec);
    if families.is_empty() {
        return false;
    }
    let arr = ffs_faces_array(scope, this);
    for i in 0..arr.length() {
        let Some(el) = arr.get_index(scope, i) else {
            continue;
        };
        if let Some(rc) = WebIdlStore::clone_rc::<FontFaceState>(scope, el, InterfaceId::FontFace) {
            let st = rc.borrow();
            if st.status != "loaded" {
                continue;
            }
            let fam = st
                .family
                .trim_matches(|c| c == '"' || c == '\'')
                .to_ascii_lowercase();
            if families.iter().any(|q| q == &fam) {
                return true;
            }
        }
    }
    let os_name = read_os_name(scope);
    families
        .iter()
        .any(|q| is_system_font_installed(&os_name, q))
}

fn ffs_get_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let arr = ffs_faces_array(scope, args.this());
    rv.set_uint32(arr.length());
}

fn ffs_get_status<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let status = WebIdlStore::clone_rc::<FontFaceSetState>(
        scope,
        args.this().into(),
        InterfaceId::FontFaceSet,
    )
    .map(|rc| rc.borrow().status)
    .unwrap_or("loaded");
    if let Some(s) = v8_str(scope, status) {
        rv.set(s.into());
    }
}

fn ffs_get_ready<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(existing) = get_private(scope, this, PRIV_FFS_READY_PROM)
        && existing.is_promise()
    {
        rv.set(existing);
        return;
    }
    if let Some(p) = make_resolved_promise(scope, this.into()) {
        set_private(scope, this, PRIV_FFS_READY_PROM, p.into());
        rv.set(p.into());
    }
}

fn ffs_check<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'check' on 'FontFaceSet': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(font) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    rv.set_bool(ffs_check_matches(scope, args.this(), &font));
}

fn ffs_load<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::FontFaceSet) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if args.length() < 1 {
        if let Some(p) = make_rejected_type_error(
            scope,
            "Failed to execute 'load' on 'FontFaceSet': 1 argument required, but only 0 present.",
        ) {
            rv.set(p.into());
        }
        return;
    }
    let font = {
        v8::tc_scope!(let tc, scope);
        let parsed = to_rust_string(tc, args.get(0));
        if tc.has_caught() {
            if let Some(exc) = tc.exception()
                && let Some(p) = make_rejected_promise(tc, exc)
            {
                rv.set(p.into());
            }
            return;
        }
        let Some(f) = parsed else {
            return;
        };
        f
    };
    let families = parse_css_font_families(&font);
    let arr = ffs_faces_array(scope, this);
    let mut matched = Vec::new();
    for i in 0..arr.length() {
        let Some(el) = arr.get_index(scope, i) else {
            continue;
        };
        if let Some(rc) = WebIdlStore::clone_rc::<FontFaceState>(scope, el, InterfaceId::FontFace) {
            let fam = rc
                .borrow()
                .family
                .trim_matches(|c| c == '"' || c == '\'')
                .to_ascii_lowercase();
            if families.iter().any(|q| q == &fam) {
                rc.borrow_mut().status = "loaded";
                matched.push(el);
            }
        }
    }
    let out = v8::Array::new_with_elements(scope, &matched);
    if let Some(p) = make_resolved_promise(scope, out.into()) {
        rv.set(p.into());
    }
}

fn ffs_add<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'add' on 'FontFaceSet': 1 argument required, but only 0 present.",
        );
        return;
    }
    let face = args.get(0);
    if !WebIdlStore::is_instance(scope, face, InterfaceId::FontFace) {
        throw_type_error(
            scope,
            "Failed to execute 'add' on 'FontFaceSet': parameter 1 is not of type 'FontFace'.",
        );
        return;
    }
    let this = args.this();
    let arr = ffs_faces_array(scope, this);
    let len = arr.length();
    let mut exists = false;
    for i in 0..len {
        if arr
            .get_index(scope, i)
            .is_some_and(|e| e.strict_equals(face))
        {
            exists = true;
            break;
        }
    }
    if !exists && (len as usize) < MAX_FONT_FACES {
        arr.set_index(scope, len, face);
    }
    rv.set(this.into());
}

fn ffs_delete<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'delete' on 'FontFaceSet': 1 argument required, but only 0 present.",
        );
        return;
    }
    let face = args.get(0);
    let this = args.this();
    let arr = ffs_faces_array(scope, this);
    let mut kept = Vec::new();
    let mut removed = false;
    for i in 0..arr.length() {
        if let Some(e) = arr.get_index(scope, i) {
            if !removed && e.strict_equals(face) {
                removed = true;
            } else {
                kept.push(e);
            }
        }
    }
    if removed {
        let next = v8::Array::new_with_elements(scope, &kept);
        set_private(scope, this, PRIV_FFS_FACES, next.into());
    }
    rv.set_bool(removed);
}

fn ffs_has<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'has' on 'FontFaceSet': 1 argument required, but only 0 present.",
        );
        return;
    }
    let face = args.get(0);
    let arr = ffs_faces_array(scope, args.this());
    for i in 0..arr.length() {
        if arr
            .get_index(scope, i)
            .is_some_and(|e| e.strict_equals(face))
        {
            rv.set_bool(true);
            return;
        }
    }
    rv.set_bool(false);
}

fn ffs_clear<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let empty = v8::Array::new(scope, 0);
    set_private(scope, args.this(), PRIV_FFS_FACES, empty.into());
}

fn ffs_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let arr = ffs_faces_array(scope, args.this());
    let mut elems = Vec::with_capacity(arr.length() as usize);
    for i in 0..arr.length() {
        if let Some(el) = arr.get_index(scope, i) {
            elems.push(el);
        }
    }
    if let Some(iter) = make_array_iterator(scope, &elems) {
        rv.set(iter);
    }
}

fn ffs_entries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let arr = ffs_faces_array(scope, args.this());
    let mut pairs: Vec<v8::Local<v8::Value>> = Vec::with_capacity(arr.length() as usize);
    for i in 0..arr.length() {
        if let Some(el) = arr.get_index(scope, i) {
            let pair = v8::Array::new_with_elements(scope, &[el, el]);
            pairs.push(pair.into());
        }
    }
    if let Some(iter) = make_array_iterator(scope, &pairs) {
        rv.set(iter);
    }
}

fn ffs_for_each<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(cb) = v8::Local::<v8::Function>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'forEach' on 'FontFaceSet': parameter 1 is not of type 'Function'.",
        );
        return;
    };
    let this = args.this();
    let this_arg = if args.length() >= 2 {
        args.get(1)
    } else {
        v8::undefined(scope).into()
    };
    let arr = ffs_faces_array(scope, this);
    let mut snap = Vec::with_capacity(arr.length() as usize);
    for i in 0..arr.length() {
        if let Some(el) = arr.get_index(scope, i) {
            snap.push(el);
        }
    }
    for el in snap {
        if cb.call(scope, this_arg, &[el, el, this.into()]).is_none() {
            return;
        }
    }
}

fn ffs_get_onloading<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_event_handler(scope, args.this(), PRIV_FFS_ONLOADING));
}
fn ffs_set_onloading<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_FFS_ONLOADING, args.get(0));
}
fn ffs_get_onloadingdone<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_event_handler(
        scope,
        args.this(),
        PRIV_FFS_ONLOADINGDONE,
    ));
}
fn ffs_set_onloadingdone<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_FFS_ONLOADINGDONE, args.get(0));
}
fn ffs_get_onloadingerror<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_event_handler(
        scope,
        args.this(),
        PRIV_FFS_ONLOADINGERROR,
    ));
}
fn ffs_set_onloadingerror<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_FFS_ONLOADINGERROR, args.get(0));
}

/// Get or lazily construct the realm's canonical native `FontFaceSet`.
///
/// Per CSS Font Loading and Chrome behavior, a blank document with zero
/// `@font-face` rules starts with `document.fonts.size === 0` (system fonts are
/// still queried accurately by `document.fonts.check(...)` and
/// `FontFace.prototype.load()`).
pub(super) fn get_or_create_font_face_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_REALM_FONTS)
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(existing)
        && WebIdlStore::is_instance(scope, obj.into(), InterfaceId::FontFaceSet)
    {
        return Some(obj);
    }
    let ffs = WebIdlStore::new_instance(
        scope,
        InterfaceId::FontFaceSet,
        Rc::new(RefCell::new(FontFaceSetState { status: "loaded" })),
    )?;
    let arr = v8::Array::new(scope, 0);
    set_private(scope, ffs, PRIV_FFS_FACES, arr.into());
    set_private(scope, global, PRIV_REALM_FONTS, ffs.into());
    Some(ffs)
}

fn doc_or_self_get_fonts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(ffs) = get_or_create_font_face_set(scope) {
        rv.set(ffs.into());
    }
}

/// Install `Document.prototype.fonts` (Window) or `self.fonts` (Worker).
pub(super) fn install_fonts_accessors(scope: &mut v8::PinScope, is_worker: bool) {
    if is_worker {
        let global = scope.get_current_context().global(scope);
        define_getter_prop(scope, global, "fonts", "get fonts", doc_or_self_get_fonts);
    } else if let Some(doc_proto) = WebIdlStore::get_prototype(scope, InterfaceId::Document) {
        define_getter_prop(
            scope,
            doc_proto,
            "fonts",
            "get fonts",
            doc_or_self_get_fonts,
        );
        let global = scope.get_current_context().global(scope);
        if let Some(doc_val) = get_prop(scope, global, "document")
            && let Ok(doc_obj) = v8::Local::<v8::Object>::try_from(doc_val)
            && let Some(k) = v8_str(scope, "fonts")
        {
            let _ = doc_obj.delete(scope, k.into());
        }
    }
}

/// Register native `FontFaceSet` (`[NoInterfaceObject]`, parent `EventTarget`).
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::FontFaceSet)
        .inherit(InterfaceId::EventTarget)
        .getter_setter("onloading", ffs_get_onloading, ffs_set_onloading)
        .getter_setter(
            "onloadingdone",
            ffs_get_onloadingdone,
            ffs_set_onloadingdone,
        )
        .getter_setter(
            "onloadingerror",
            ffs_get_onloadingerror,
            ffs_set_onloadingerror,
        )
        .getter("ready", ffs_get_ready)
        .getter("status", ffs_get_status)
        .getter("size", ffs_get_size)
        .method("check", ffs_check, 1)
        .method_unchecked("load", ffs_load, 1)
        .method("add", ffs_add, 1)
        .method("clear", ffs_clear, 0)
        .method("delete", ffs_delete, 1)
        .method("entries", ffs_entries, 0)
        .method("forEach", ffs_for_each, 1)
        .method("has", ffs_has, 1)
        .method("keys", ffs_values, 0)
        .method("values", ffs_values, 0)
        .finish();
    set_symbol_iterator_alias(scope, InterfaceId::FontFaceSet, "values");
}

/// Wire `[Symbol.iterator]` and `fonts` accessor in child realms as well.
pub(super) fn context_hook(scope: &mut v8::PinScope, is_worker: bool) {
    set_symbol_iterator_alias(scope, InterfaceId::FontFaceSet, "values");
    install_fonts_accessors(scope, is_worker);
}
