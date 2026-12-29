//! Native V8 `MutationRecord` interface (`v8::FunctionTemplate` +
//! `v8::Signature`, non-constructable) and record construction helper.
//!
//! All JS-referenced fields (`target`, `addedNodes`, `removedNodes`,
//! `previousSibling`, `nextSibling`) live in `v8::Private` slots on the JS
//! wrapper (zero `v8::Global` strong roots).

use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_private, set_private, throw_type_error, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

const PRIV_MR_TARGET: &str = "__bo_mr_target__";
const PRIV_MR_ADDED: &str = "__bo_mr_added__";
const PRIV_MR_REMOVED: &str = "__bo_mr_removed__";
const PRIV_MR_PREV: &str = "__bo_mr_prev__";
const PRIV_MR_NEXT: &str = "__bo_mr_next__";

/// Pure POD backing state for a native `MutationRecord`.
struct MutationRecordData {
    record_type: String,
    attribute_name: Option<String>,
    attribute_namespace: Option<String>,
    old_value: Option<String>,
}

/// Inputs used to construct a native `MutationRecord` wrapper.
pub(super) struct RecordParts<'s> {
    pub record_type: String,
    pub target: v8::Local<'s, v8::Value>,
    pub added_nodes: v8::Local<'s, v8::Array>,
    pub removed_nodes: v8::Local<'s, v8::Array>,
    pub previous_sibling: v8::Local<'s, v8::Value>,
    pub next_sibling: v8::Local<'s, v8::Value>,
    pub attribute_name: Option<String>,
    pub attribute_namespace: Option<String>,
    pub old_value: Option<String>,
}

fn mr_require_rc(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
) -> Option<Rc<RefCell<MutationRecordData>>> {
    match WebIdlStore::clone_rc::<MutationRecordData>(
        scope,
        this.into(),
        InterfaceId::MutationRecord,
    ) {
        Some(rc) => Some(rc),
        None => {
            throw_type_error(scope, "Illegal invocation");
            None
        }
    }
}

fn mr_get_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = mr_require_rc(scope, args.this()) else {
        return;
    };
    let ty = rc.borrow().record_type.clone();
    if let Some(s) = v8_str(scope, &ty) {
        rv.set(s.into());
    }
}

fn mr_get_opt_str_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    pick: impl FnOnce(&MutationRecordData) -> Option<String>,
) {
    let Some(rc) = mr_require_rc(scope, args.this()) else {
        return;
    };
    let val = pick(&rc.borrow());
    match val {
        Some(s) => {
            if let Some(vs) = v8_str(scope, &s) {
                rv.set(vs.into());
            }
        }
        None => rv.set(v8::null(scope).into()),
    }
}

fn mr_get_attribute_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mr_get_opt_str_field(scope, args, rv, |d| d.attribute_name.clone());
}

fn mr_get_attribute_namespace<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mr_get_opt_str_field(scope, args, rv, |d| d.attribute_namespace.clone());
}

fn mr_get_old_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mr_get_opt_str_field(scope, args, rv, |d| d.old_value.clone());
}

fn mr_get_private_or_null<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    key: &str,
) {
    let this = args.this();
    if mr_require_rc(scope, this).is_none() {
        return;
    }
    match get_private(scope, this, key) {
        Some(v) if !v.is_undefined() => rv.set(v),
        _ => rv.set(v8::null(scope).into()),
    }
}

fn mr_get_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mr_get_private_or_null(scope, args, rv, PRIV_MR_TARGET);
}

fn mr_get_added_nodes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mr_get_private_or_null(scope, args, rv, PRIV_MR_ADDED);
}

fn mr_get_removed_nodes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mr_get_private_or_null(scope, args, rv, PRIV_MR_REMOVED);
}

fn mr_get_previous_sibling<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mr_get_private_or_null(scope, args, rv, PRIV_MR_PREV);
}

fn mr_get_next_sibling<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mr_get_private_or_null(scope, args, rv, PRIV_MR_NEXT);
}

/// Construct a genuine native `MutationRecord` wrapper in the current context.
pub(super) fn new_mutation_record<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parts: RecordParts<'s>,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(MutationRecordData {
        record_type: parts.record_type,
        attribute_name: parts.attribute_name,
        attribute_namespace: parts.attribute_namespace,
        old_value: parts.old_value,
    }));
    let obj = WebIdlStore::new_instance(scope, InterfaceId::MutationRecord, state)?;
    set_private(scope, obj, PRIV_MR_TARGET, parts.target);
    set_private(scope, obj, PRIV_MR_ADDED, parts.added_nodes.into());
    set_private(scope, obj, PRIV_MR_REMOVED, parts.removed_nodes.into());
    set_private(scope, obj, PRIV_MR_PREV, parts.previous_sibling);
    set_private(scope, obj, PRIV_MR_NEXT, parts.next_sibling);
    Some(obj)
}

/// Register the non-constructable `MutationRecord` interface.
pub(super) fn install_mutation_record(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::MutationRecord)
        .getter("type", mr_get_type)
        .getter("target", mr_get_target)
        .getter("addedNodes", mr_get_added_nodes)
        .getter("removedNodes", mr_get_removed_nodes)
        .getter("previousSibling", mr_get_previous_sibling)
        .getter("nextSibling", mr_get_next_sibling)
        .getter("attributeName", mr_get_attribute_name)
        .getter("attributeNamespace", mr_get_attribute_namespace)
        .getter("oldValue", mr_get_old_value)
        .finish();
}
