//! Native V8 implementations of `AbstractRange` and `StaticRange`
//! (W3C DOM §5.2–§5.4, `[Exposed=Window]`), plus shared range state helpers
//! used by `Range` and `Selection`.
//!
//! Endpoint `Node` references live exclusively in `v8::Private` slots on the
//! range wrapper (zero `v8::Global` GC-cycle roots), while POD offsets live in
//! `Rc<RefCell<RangeState>>` inside `WebIdlStore`.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::dom_helpers::{get_document, node_length, require_node, to_webidl_u32, try_get_prop};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, delete_private, get_private, require_construct_call, set_private,
    throw_dom_exception, throw_type_error,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

pub(super) const PRIV_RANGE_START: &str = "__bo_range_start__";
pub(super) const PRIV_RANGE_END: &str = "__bo_range_end__";
pub(super) const PRIV_RANGE_SELECTED: &str = "__bo_range_selected__";

/// Pure-POD backing state shared by `AbstractRange`, `StaticRange`, and `Range`.
#[derive(Debug, Clone, Copy)]
pub(super) struct RangeState {
    pub start_offset: u32,
    pub end_offset: u32,
}

/// Snapshot of a range's two boundary points (`startContainer`, `startOffset`,
/// `endContainer`, `endOffset`).
pub(super) struct RangeEndpoints<'s> {
    pub start_node: v8::Local<'s, v8::Object>,
    pub start_offset: u32,
    pub end_node: v8::Local<'s, v8::Object>,
    pub end_offset: u32,
}

/// Read the POD `(start_offset, end_offset)` of any `AbstractRange` subtype.
pub(super) fn read_offsets(scope: &v8::PinScope, obj: v8::Local<v8::Object>) -> Option<(u32, u32)> {
    let rc = WebIdlStore::clone_rc::<RangeState>(scope, obj.into(), InterfaceId::AbstractRange)?;
    let st = *rc.borrow();
    Some((st.start_offset, st.end_offset))
}

/// Write POD offsets of a `Range` inside a tight `RefCell` borrow.
pub(super) fn write_offsets(
    scope: &v8::PinScope,
    obj: v8::Local<v8::Object>,
    start_offset: u32,
    end_offset: u32,
) -> bool {
    let Some(rc) = WebIdlStore::clone_rc::<RangeState>(scope, obj.into(), InterfaceId::Range)
    else {
        return false;
    };
    let mut st = rc.borrow_mut();
    st.start_offset = start_offset;
    st.end_offset = end_offset;
    true
}

/// Read both endpoint nodes + offsets of any `AbstractRange` subtype.
pub(super) fn read_endpoints<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<v8::Object>,
) -> Option<RangeEndpoints<'s>> {
    let (start_offset, end_offset) = read_offsets(scope, range)?;
    let start_val = get_private(scope, range, PRIV_RANGE_START)?;
    let end_val = get_private(scope, range, PRIV_RANGE_END)?;
    let start_node = v8::Local::<v8::Object>::try_from(start_val).ok()?;
    let end_node = v8::Local::<v8::Object>::try_from(end_val).ok()?;
    Some(RangeEndpoints {
        start_node,
        start_offset,
        end_node,
        end_offset,
    })
}

/// Update both endpoint nodes + offsets of a mutable `Range`.
pub(super) fn set_endpoints(
    scope: &mut v8::PinScope,
    range: v8::Local<v8::Object>,
    start_node: v8::Local<v8::Object>,
    start_offset: u32,
    end_node: v8::Local<v8::Object>,
    end_offset: u32,
    selected: Option<v8::Local<v8::Object>>,
) {
    set_private(scope, range, PRIV_RANGE_START, start_node.into());
    set_private(scope, range, PRIV_RANGE_END, end_node.into());
    match selected {
        Some(sel) => {
            set_private(scope, range, PRIV_RANGE_SELECTED, sel.into());
        }
        None => {
            delete_private(scope, range, PRIV_RANGE_SELECTED);
        }
    }
    let _ = write_offsets(scope, range, start_offset, end_offset);
}

/// Validate a boundary node + offset for `Range::setStart`/`setEnd` and
/// `Selection::collapse`/`extend`/`setBaseAndExtent` per W3C DOM §5.5:
/// - Rejects `DocumentType` (nodeType 10) with `InvalidNodeTypeError`.
/// - Rejects `offset > node_length(node)` with `IndexSizeError`.
pub(super) fn validate_range_boundary(
    scope: &mut v8::PinScope,
    node: v8::Local<v8::Object>,
    node_type: u32,
    offset: u32,
    caller: &str,
) -> Result<(), ()> {
    if node_type == 10 {
        throw_dom_exception(
            scope,
            &format!("{caller}: The given node is a DocumentType node."),
            "InvalidNodeTypeError",
        );
        return Err(());
    }
    let len = node_length(scope, node)?;
    if offset > len {
        throw_dom_exception(
            scope,
            &format!("{caller}: The offset {offset} is larger than the node's length ({len})."),
            "IndexSizeError",
        );
        return Err(());
    }
    Ok(())
}

/// Construct a native `StaticRange` from Rust (used by `Selection::getComposedRanges`).
pub fn new_static_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    start_node: v8::Local<'s, v8::Object>,
    start_offset: u32,
    end_node: v8::Local<'s, v8::Object>,
    end_offset: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(RangeState {
        start_offset,
        end_offset,
    }));
    let obj = WebIdlStore::new_instance(scope, InterfaceId::StaticRange, state)?;
    set_private(scope, obj, PRIV_RANGE_START, start_node.into());
    set_private(scope, obj, PRIV_RANGE_END, end_node.into());
    Some(obj)
}

/// Construct a fresh native `Range` initialized to `(document, 0) .. (document, 0)`.
pub fn new_range<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(RangeState {
        start_offset: 0,
        end_offset: 0,
    }));
    let obj = WebIdlStore::new_instance(scope, InterfaceId::Range, state)?;
    if let Some(doc) = get_document(scope) {
        set_private(scope, obj, PRIV_RANGE_START, doc.into());
        set_private(scope, obj, PRIV_RANGE_END, doc.into());
    }
    Some(obj)
}

// ============================================================================
// AbstractRange callbacks
// ============================================================================

fn abstract_range_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    throw_type_error(
        scope,
        "Failed to construct 'AbstractRange': Illegal constructor",
    );
}

fn ar_get_start_container<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match get_private(scope, args.this(), PRIV_RANGE_START) {
        Some(v) => rv.set(v),
        None => rv.set_null(),
    }
}

fn ar_get_start_offset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some((start_offset, _)) = read_offsets(scope, args.this()) {
        rv.set_uint32(start_offset);
    }
}

fn ar_get_end_container<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match get_private(scope, args.this(), PRIV_RANGE_END) {
        Some(v) => rv.set(v),
        None => rv.set_null(),
    }
}

fn ar_get_end_offset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some((_, end_offset)) = read_offsets(scope, args.this()) {
        rv.set_uint32(end_offset);
    }
}

fn ar_get_collapsed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some((so, eo)) = read_offsets(scope, this) else {
        return;
    };
    let sc = get_private(scope, this, PRIV_RANGE_START);
    let ec = get_private(scope, this, PRIV_RANGE_END);
    let collapsed = so == eo && sc == ec;
    rv.set_bool(collapsed);
}

// ============================================================================
// StaticRange constructor
// ============================================================================

fn read_required_static_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dict: v8::Local<v8::Object>,
    key: &str,
) -> Result<v8::Local<'s, v8::Value>, ()> {
    let v = try_get_prop(scope, dict, key)?;
    if v.is_undefined() {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct 'StaticRange': Failed to read the '{key}' property from 'StaticRangeInit': Required member is undefined."
            ),
        );
        return Err(());
    }
    Ok(v)
}

fn static_range_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "StaticRange") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'StaticRange': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Ok(dict) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to construct 'StaticRange': The provided value is not of type 'StaticRangeInit'.",
        );
        return;
    };

    let caller = "Failed to construct 'StaticRange'";
    let Ok(sc_val) = read_required_static_field(scope, dict, "startContainer") else {
        return;
    };
    let Ok((sc_node, sc_nt)) = require_node(scope, sc_val, caller, "member startContainer") else {
        return;
    };
    let Ok(so_val) = read_required_static_field(scope, dict, "startOffset") else {
        return;
    };
    let Ok(start_offset) = to_webidl_u32(scope, so_val) else {
        return;
    };
    let Ok(ec_val) = read_required_static_field(scope, dict, "endContainer") else {
        return;
    };
    let Ok((ec_node, ec_nt)) = require_node(scope, ec_val, caller, "member endContainer") else {
        return;
    };
    let Ok(eo_val) = read_required_static_field(scope, dict, "endOffset") else {
        return;
    };
    let Ok(end_offset) = to_webidl_u32(scope, eo_val) else {
        return;
    };

    // Per W3C DOM §5.4: StaticRange rejects DocumentType (10) and Attr (2).
    if matches!(sc_nt, 2 | 10) || matches!(ec_nt, 2 | 10) {
        throw_dom_exception(
            scope,
            "Failed to construct 'StaticRange': Neither startContainer nor endContainer may be a DocumentType or Attr node.",
            "InvalidNodeTypeError",
        );
        return;
    }

    let this = args.this();
    let state = Rc::new(RefCell::new(RangeState {
        start_offset,
        end_offset,
    }));
    set_private(scope, this, PRIV_RANGE_START, sc_node.into());
    set_private(scope, this, PRIV_RANGE_END, ec_node.into());
    WebIdlStore::wrap(scope, this, InterfaceId::StaticRange, state);
}

/// Install `AbstractRange` and `StaticRange` into the current Window context.
pub(super) fn install_abstract_and_static(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::AbstractRange, abstract_range_ctor, 0)
        .getter("startContainer", ar_get_start_container)
        .getter("startOffset", ar_get_start_offset)
        .getter("endContainer", ar_get_end_container)
        .getter("endOffset", ar_get_end_offset)
        .getter("collapsed", ar_get_collapsed)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::StaticRange, static_range_ctor, 1)
        .inherit(InterfaceId::AbstractRange)
        .finish();
}
