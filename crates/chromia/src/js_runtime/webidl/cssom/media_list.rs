//! Lightweight iterable `MediaList` helper object backing `StyleSheet.media`.
//!
//! Cached per `StyleSheet` in `PRIV_SHEET_MEDIA` (`[SameObject]`) and built
//! exclusively with GC-collectable `v8::Function::builder(...)` (zero
//! per-call `v8::FunctionTemplate` leaks, zero `v8::Global` cycles).

use super::stylesheets::StyleSheetState;
use crate::js_runtime::webidl::builder::{
    get_private, make_array_iterator, set_private, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_SHEET_MEDIA: &str = "__bo_sheet_media__";

fn parse_media_items(media_text: &str) -> Vec<String> {
    media_text
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

fn media_get_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(sheet) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<StyleSheetState>(scope, sheet.into(), InterfaceId::StyleSheet)
    else {
        return;
    };
    let txt = rc.borrow().media_text.clone();
    if let Some(s) = v8_str(scope, &txt) {
        rv.set(s.into());
    }
}

fn media_set_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(sheet) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<StyleSheetState>(scope, sheet.into(), InterfaceId::StyleSheet)
    else {
        return;
    };
    let val = args.get(0);
    let txt = if val.is_null() {
        String::new()
    } else {
        let Some(s) = to_rust_string(scope, val) else {
            return;
        };
        s
    };
    rc.borrow_mut().media_text = txt;
    super::stylesheets::mark_layout_dirty(scope);
}

fn media_get_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(sheet) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<StyleSheetState>(scope, sheet.into(), InterfaceId::StyleSheet)
    else {
        return;
    };
    let len = parse_media_items(&rc.borrow().media_text).len();
    rv.set_uint32(len as u32);
}

fn media_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(sheet) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<StyleSheetState>(scope, sheet.into(), InterfaceId::StyleSheet)
    else {
        return;
    };
    let Some(idx) = args.get(0).uint32_value(scope) else {
        return;
    };
    let items = parse_media_items(&rc.borrow().media_text);
    if let Some(m) = items.get(idx as usize)
        && let Some(s) = v8_str(scope, m)
    {
        rv.set(s.into());
        return;
    }
    rv.set_null();
}

fn media_append<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(sheet) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<StyleSheetState>(scope, sheet.into(), InterfaceId::StyleSheet)
    else {
        return;
    };
    let Some(medium) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let trimmed = medium.trim();
    if trimmed.is_empty() {
        return;
    }
    let changed = {
        let mut st = rc.borrow_mut();
        let mut items = parse_media_items(&st.media_text);
        if !items.iter().any(|x| x.eq_ignore_ascii_case(trimmed)) {
            items.push(trimmed.to_string());
            st.media_text = items.join(", ");
            true
        } else {
            false
        }
    };
    if changed {
        super::stylesheets::mark_layout_dirty(scope);
    }
}

fn media_delete<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(sheet) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<StyleSheetState>(scope, sheet.into(), InterfaceId::StyleSheet)
    else {
        return;
    };
    let Some(medium) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let trimmed = medium.trim();
    let changed = {
        let mut st = rc.borrow_mut();
        let mut items = parse_media_items(&st.media_text);
        let before = items.len();
        items.retain(|x| !x.eq_ignore_ascii_case(trimmed));
        st.media_text = items.join(", ");
        items.len() != before
    };
    if changed {
        super::stylesheets::mark_layout_dirty(scope);
    }
}

fn media_iterator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(sheet) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<StyleSheetState>(scope, sheet.into(), InterfaceId::StyleSheet)
    else {
        return;
    };
    let items = parse_media_items(&rc.borrow().media_text);
    let mut vals: Vec<v8::Local<v8::Value>> = Vec::with_capacity(items.len());
    for item in &items {
        if let Some(s) = v8_str(scope, item) {
            vals.push(s.into());
        }
    }
    if let Some(iter) = make_array_iterator(scope, &vals) {
        rv.set(iter);
    }
}

fn attach_media_method(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    data: v8::Local<v8::Value>,
    name: &str,
    length: i32,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    if let (Some(k), Some(f)) = (
        v8_str(scope, name),
        v8::Function::builder(cb)
            .length(length)
            .data(data)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        f.set_name(k);
        let _ = obj.set(scope, k.into(), f.into());
    }
}

/// Lazily construct and cache `[SameObject]` `sheet.media` (`MediaList`-shaped,
/// iterable, live-linked to `StyleSheetState.media_text`).
pub(super) fn get_or_create_media_obj<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    sheet: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    if let Some(existing) = get_private(scope, sheet, PRIV_SHEET_MEDIA)
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(existing)
    {
        return Some(obj);
    }
    let obj = v8::Object::new(scope);
    let data: v8::Local<v8::Value> = sheet.into();

    let mt_get = v8::Function::builder(media_get_text)
        .length(0)
        .data(data)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)?;
    let mt_set = v8::Function::builder(media_set_text)
        .length(1)
        .data(data)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)?;
    if let Some(k) = v8_str(scope, "mediaText") {
        let mut d = v8::PropertyDescriptor::new_from_get_set(mt_get.into(), mt_set.into());
        d.set_enumerable(true);
        d.set_configurable(true);
        let _ = obj.define_property(scope, k.into(), &d);
    }

    let len_get = v8::Function::builder(media_get_length)
        .length(0)
        .data(data)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)?;
    if let Some(k) = v8_str(scope, "length") {
        let mut d =
            v8::PropertyDescriptor::new_from_get_set(len_get.into(), v8::undefined(scope).into());
        d.set_enumerable(true);
        d.set_configurable(true);
        let _ = obj.define_property(scope, k.into(), &d);
    }

    attach_media_method(scope, obj, data, "item", 1, media_item);
    attach_media_method(scope, obj, data, "appendMedium", 1, media_append);
    attach_media_method(scope, obj, data, "deleteMedium", 1, media_delete);
    attach_media_method(scope, obj, data, "toString", 0, media_get_text);

    if let Some(iter_fn) = v8::Function::builder(media_iterator)
        .length(0)
        .data(data)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        let sym = v8::Symbol::get_iterator(scope);
        let _ = obj.define_own_property(
            scope,
            sym.into(),
            iter_fn.into(),
            v8::PropertyAttribute::DONT_ENUM,
        );
    }
    if let Some(tag) = v8_str(scope, "MediaList") {
        let sym = v8::Symbol::get_to_string_tag(scope);
        let _ = obj.define_own_property(
            scope,
            sym.into(),
            tag.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
        );
    }

    set_private(scope, sheet, PRIV_SHEET_MEDIA, obj.into());
    Some(obj)
}
