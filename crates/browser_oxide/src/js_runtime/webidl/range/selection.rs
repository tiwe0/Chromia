//! Native V8 implementation of the W3C Selection API (`Selection` and
//! `window.getSelection`, `[Exposed=Window]`): state, getters, canonical
//! per-realm singleton management, warm-reuse reset, and interface installer.
//!
//! Architecture & safety invariants:
//! - Canonical `[SameObject]` `Selection` singleton per Window realm is cached
//!   in `v8::Private` (`PRIV_WIN_SELECTION`) on `globalThis` (zero `v8::Global`
//!   roots, zero per-realm `v8::FunctionTemplate` leaks).
//! - The active `Range` (if any) is stored in `v8::Private` (`PRIV_SEL_RANGE`)
//!   on the `Selection` wrapper so cyclic references collect cleanly.
//! - `reset_selection_for_reuse(scope)` clears the canonical singleton's range
//!   and restores `window.getSelection` even if page JS shadowed or deleted it.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::abstract_range::{read_endpoints, RangeEndpoints};
use super::selection_ops::{
    sel_add_range, sel_collapse, sel_collapse_to_end, sel_collapse_to_start, sel_contains_node,
    sel_delete_from_document, sel_extend, sel_get_composed_ranges, sel_get_range_at, sel_modify,
    sel_remove_all_ranges, sel_remove_range, sel_select_all_children, sel_set_base_and_extent,
    sel_to_string,
};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, set_private, throw_type_error, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_WIN_SELECTION: &str = "__bo_win_selection__";
const PRIV_SEL_RANGE: &str = "__bo_sel_range__";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SelectionDirection {
    None,
    Forward,
    Backward,
}

struct SelectionState {
    direction: SelectionDirection,
}

fn read_direction(scope: &v8::PinScope, sel: v8::Local<v8::Object>) -> SelectionDirection {
    WebIdlStore::clone_rc::<SelectionState>(scope, sel.into(), InterfaceId::Selection)
        .map(|rc| rc.borrow().direction)
        .unwrap_or(SelectionDirection::None)
}

fn write_direction(scope: &v8::PinScope, sel: v8::Local<v8::Object>, dir: SelectionDirection) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<SelectionState>(scope, sel.into(), InterfaceId::Selection)
    {
        rc.borrow_mut().direction = dir;
    }
}

pub(super) fn active_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    sel: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let val = get_private(scope, sel, PRIV_SEL_RANGE)?;
    v8::Local::<v8::Object>::try_from(val).ok()
}

pub(super) fn clear_selection(scope: &mut v8::PinScope, sel: v8::Local<v8::Object>) {
    delete_private(scope, sel, PRIV_SEL_RANGE);
    write_direction(scope, sel, SelectionDirection::None);
}

pub(super) fn set_selection_range(
    scope: &mut v8::PinScope,
    sel: v8::Local<v8::Object>,
    range: v8::Local<v8::Object>,
    dir: SelectionDirection,
) {
    set_private(scope, sel, PRIV_SEL_RANGE, range.into());
    write_direction(scope, sel, dir);
}

pub(super) struct AnchorFocus<'s> {
    pub anchor_node: v8::Local<'s, v8::Object>,
    pub anchor_offset: u32,
    pub focus_node: v8::Local<'s, v8::Object>,
    pub focus_offset: u32,
    pub collapsed: bool,
    pub direction: SelectionDirection,
}

pub(super) fn read_anchor_focus<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    sel: v8::Local<v8::Object>,
) -> Option<AnchorFocus<'s>> {
    let range = active_range(scope, sel)?;
    let ep: RangeEndpoints<'s> = read_endpoints(scope, range)?;
    let collapsed = ep.start_node == ep.end_node && ep.start_offset == ep.end_offset;
    let raw_dir = read_direction(scope, sel);
    let direction = if collapsed {
        SelectionDirection::None
    } else if raw_dir == SelectionDirection::Backward {
        SelectionDirection::Backward
    } else {
        SelectionDirection::Forward
    };
    if direction == SelectionDirection::Backward {
        Some(AnchorFocus {
            anchor_node: ep.end_node,
            anchor_offset: ep.end_offset,
            focus_node: ep.start_node,
            focus_offset: ep.start_offset,
            collapsed,
            direction,
        })
    } else {
        Some(AnchorFocus {
            anchor_node: ep.start_node,
            anchor_offset: ep.start_offset,
            focus_node: ep.end_node,
            focus_offset: ep.end_offset,
            collapsed,
            direction,
        })
    }
}

/// Return (or lazily create) the canonical `[SameObject]` `Selection` singleton
/// for the current Window context.
pub fn get_window_selection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_WIN_SELECTION) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            return Some(obj);
        }
    }
    let state = Rc::new(RefCell::new(SelectionState {
        direction: SelectionDirection::None,
    }));
    let inst = WebIdlStore::new_instance(scope, InterfaceId::Selection, state)?;
    set_private(scope, global, PRIV_WIN_SELECTION, inst.into());
    Some(inst)
}

fn win_get_selection_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(sel) = get_window_selection(scope) {
        rv.set(sel.into());
    } else {
        rv.set_null();
    }
}

/// Install `window.getSelection` (enumerable, writable, configurable, len 0)
/// using a GC-collectable `v8::Function::builder` (zero per-realm template leak).
pub(super) fn install_get_selection_in_context(scope: &mut v8::PinScope) {
    let Some(func) = v8::Function::builder(win_get_selection_cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(name) = v8_str(scope, "getSelection") {
        func.set_name(name);
    }
    let global = scope.get_current_context().global(scope);
    if let Some(key) = v8_str(scope, "getSelection") {
        let _ =
            global.define_own_property(scope, key.into(), func.into(), v8::PropertyAttribute::NONE);
    }
}

/// Reset the canonical `Selection` singleton and restore `window.getSelection`
/// during warm page reuse (safe even if page JS shadowed `window.getSelection`).
pub(super) fn reset_selection_for_reuse(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_WIN_SELECTION) {
        if let Ok(sel) = v8::Local::<v8::Object>::try_from(existing) {
            clear_selection(scope, sel);
        }
    }
    install_get_selection_in_context(scope);
}

// ============================================================================
// Selection constructor & attribute getters
// ============================================================================

fn selection_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    throw_type_error(
        scope,
        "Failed to construct 'Selection': Illegal constructor",
    );
}

fn sel_get_anchor_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match read_anchor_focus(scope, args.this()) {
        Some(af) => rv.set(af.anchor_node.into()),
        None => rv.set_null(),
    }
}

fn sel_get_anchor_offset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(
        read_anchor_focus(scope, args.this())
            .map(|af| af.anchor_offset)
            .unwrap_or(0),
    );
}

fn sel_get_focus_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match read_anchor_focus(scope, args.this()) {
        Some(af) => rv.set(af.focus_node.into()),
        None => rv.set_null(),
    }
}

fn sel_get_focus_offset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(
        read_anchor_focus(scope, args.this())
            .map(|af| af.focus_offset)
            .unwrap_or(0),
    );
}

fn sel_get_is_collapsed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let collapsed = read_anchor_focus(scope, args.this())
        .map(|af| af.collapsed)
        .unwrap_or(true);
    rv.set_bool(collapsed);
}

fn sel_get_range_count<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let count = u32::from(active_range(scope, args.this()).is_some());
    rv.set_uint32(count);
}

fn sel_get_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let label = match read_anchor_focus(scope, args.this()) {
        None => "None",
        Some(af) if af.collapsed => "Caret",
        Some(_) => "Range",
    };
    if let Some(s) = v8_str(scope, label) {
        rv.set(s.into());
    }
}

fn sel_get_direction<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let label = match read_anchor_focus(scope, args.this()) {
        None => "none",
        Some(af) => match af.direction {
            SelectionDirection::None => "none",
            SelectionDirection::Forward => "forward",
            SelectionDirection::Backward => "backward",
        },
    };
    if let Some(s) = v8_str(scope, label) {
        rv.set(s.into());
    }
}

/// Install `Selection` and `window.getSelection` into the current Window context.
pub(super) fn install_selection(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::Selection, selection_ctor, 0)
        .getter("anchorNode", sel_get_anchor_node)
        .getter("anchorOffset", sel_get_anchor_offset)
        .getter("focusNode", sel_get_focus_node)
        .getter("focusOffset", sel_get_focus_offset)
        .getter("isCollapsed", sel_get_is_collapsed)
        .getter("rangeCount", sel_get_range_count)
        .getter("type", sel_get_type)
        .getter("direction", sel_get_direction)
        .getter("baseNode", sel_get_anchor_node)
        .getter("baseOffset", sel_get_anchor_offset)
        .getter("extentNode", sel_get_focus_node)
        .getter("extentOffset", sel_get_focus_offset)
        .method("getRangeAt", sel_get_range_at, 1)
        .method("addRange", sel_add_range, 1)
        .method("removeRange", sel_remove_range, 1)
        .method("removeAllRanges", sel_remove_all_ranges, 0)
        .method("empty", sel_remove_all_ranges, 0)
        .method("collapse", sel_collapse, 1)
        .method("setPosition", sel_collapse, 1)
        .method("collapseToStart", sel_collapse_to_start, 0)
        .method("collapseToEnd", sel_collapse_to_end, 0)
        .method("extend", sel_extend, 1)
        .method("setBaseAndExtent", sel_set_base_and_extent, 4)
        .method("selectAllChildren", sel_select_all_children, 1)
        .method("deleteFromDocument", sel_delete_from_document, 0)
        .method("containsNode", sel_contains_node, 1)
        .method("getComposedRanges", sel_get_composed_ranges, 0)
        .method("modify", sel_modify, 0)
        .method("toString", sel_to_string, 0)
        .finish();

    install_get_selection_in_context(scope);
    WebIdlStore::register_context_hook(scope, install_get_selection_in_context);
}
