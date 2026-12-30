//! Native V8 WHATWG XMLHttpRequest §5 `FormData` interface
//! (`v8::FunctionTemplate` + `v8::Signature`).
//!
//! Preserves insertion order, supports string as well as native `Blob`/`File`
//! entries (upgrading `Blob` entries or `filename`-overridden entries to `File`
//! per WHATWG XHR §5.1), and exposes `serialize_multipart` for Fetch body
//! serialization.

mod codec;

pub use codec::{FormDataData, FormDataEntry, FormDataValue};
pub(crate) use codec::{ParsedFormValue, is_blob_value, new_form_data_object, serialize_multipart};

use super::builder::{
    InterfaceBuilder, make_array_iterator, require_construct_call, set_symbol_iterator_alias,
    throw_type_error, to_rust_string, v8_str,
};
use super::store::{InterfaceId, WebIdlStore};
use codec::{delete_blob_slot, parse_entry_args, populate_from_form_element, set_blob_slot};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

fn form_data_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "FormData") {
        return;
    }
    let this = args.this();
    let mut data = FormDataData::default();
    if args.length() >= 1 && !args.get(0).is_undefined() {
        let arg0 = args.get(0);
        if let Ok(form_obj) = v8::Local::<v8::Object>::try_from(arg0) {
            populate_from_form_element(scope, this, &mut data, form_obj);
        } else {
            throw_type_error(
                scope,
                "Failed to construct 'FormData': parameter 1 is not of type 'HTMLFormElement'.",
            );
            return;
        }
    }
    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::FormData,
        Rc::new(RefCell::new(data)),
    );
}

fn require_form_data_rc(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
) -> Option<Rc<RefCell<FormDataData>>> {
    match WebIdlStore::clone_rc::<FormDataData>(scope, this.into(), InterfaceId::FormData) {
        Some(rc) => Some(rc),
        None => {
            throw_type_error(scope, "Illegal invocation");
            None
        }
    }
}

fn form_data_append<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_form_data_rc(scope, this) else {
        return;
    };
    let Some((name, parsed_val)) = parse_entry_args(scope, &args, "append") else {
        return;
    };
    let value = match parsed_val {
        ParsedFormValue::String(s) => FormDataValue::String(s),
        ParsedFormValue::Blob(blob_obj) => {
            let slot = rc.borrow_mut().alloc_blob_slot();
            set_blob_slot(scope, this, slot, blob_obj);
            FormDataValue::BlobSlot(slot)
        }
    };
    rc.borrow_mut().entries.push(FormDataEntry { name, value });
}

fn form_data_delete<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_form_data_rc(scope, this) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'delete' on 'FormData': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let mut removed_slots = Vec::new();
    rc.borrow_mut().entries.retain(|e| {
        if e.name == name {
            if let FormDataValue::BlobSlot(slot) = e.value {
                removed_slots.push(slot);
            }
            false
        } else {
            true
        }
    });
    for slot in removed_slots {
        delete_blob_slot(scope, this, slot);
    }
}

fn form_data_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_form_data_rc(scope, this) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'get' on 'FormData': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let found_val = rc
        .borrow()
        .entries
        .iter()
        .find(|e| e.name == name)
        .map(|e| e.value.clone());
    if let Some(val) = found_val {
        if let Some(v) = FormDataData::value_to_v8(scope, this, &val) {
            rv.set(v);
        }
    } else {
        rv.set(v8::null(scope).into());
    }
}

fn form_data_get_all<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_form_data_rc(scope, this) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getAll' on 'FormData': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let matching: Vec<FormDataValue> = rc
        .borrow()
        .entries
        .iter()
        .filter(|e| e.name == name)
        .map(|e| e.value.clone())
        .collect();
    let elems: Vec<v8::Local<v8::Value>> = matching
        .iter()
        .filter_map(|v| FormDataData::value_to_v8(scope, this, v))
        .collect();
    let arr = v8::Array::new_with_elements(scope, &elems);
    rv.set(arr.into());
}

fn form_data_has<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_form_data_rc(scope, args.this()) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'has' on 'FormData': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let found = rc.borrow().entries.iter().any(|e| e.name == name);
    rv.set(v8::Boolean::new(scope, found).into());
}

fn form_data_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_form_data_rc(scope, this) else {
        return;
    };
    let Some((name, parsed_val)) = parse_entry_args(scope, &args, "set") else {
        return;
    };
    let value = match parsed_val {
        ParsedFormValue::String(s) => FormDataValue::String(s),
        ParsedFormValue::Blob(blob_obj) => {
            let slot = rc.borrow_mut().alloc_blob_slot();
            set_blob_slot(scope, this, slot, blob_obj);
            FormDataValue::BlobSlot(slot)
        }
    };
    let new_entry = FormDataEntry {
        name: name.clone(),
        value,
    };
    let mut new_opt = Some(new_entry);
    let mut removed_slots = Vec::new();
    {
        let mut borrowed = rc.borrow_mut();
        borrowed.entries.retain_mut(|e| {
            if e.name != name {
                return true;
            }
            if let FormDataValue::BlobSlot(old_slot) = e.value {
                removed_slots.push(old_slot);
            }
            if let Some(replacement) = new_opt.take() {
                *e = replacement;
                true
            } else {
                false
            }
        });
        if let Some(remaining) = new_opt {
            borrowed.entries.push(remaining);
        }
    }
    for slot in removed_slots {
        delete_blob_slot(scope, this, slot);
    }
}

fn form_data_for_each<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_form_data_rc(scope, this) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'forEach' on 'FormData': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Ok(cb) = v8::Local::<v8::Function>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'forEach' on 'FormData': parameter 1 is not of type 'Function'.",
        );
        return;
    };
    let this_arg = if args.length() >= 2 {
        args.get(1)
    } else {
        v8::undefined(scope).into()
    };
    // Snapshot entries before V8 conversions so `rc` is NEVER borrowed across
    // any V8 call or user callback invocation.
    let cloned_entries = rc.borrow().entries.clone();
    let snapshot: Vec<(String, v8::Local<v8::Value>)> = cloned_entries
        .iter()
        .filter_map(|e| {
            FormDataData::value_to_v8(scope, this, &e.value).map(|v| (e.name.clone(), v))
        })
        .collect();
    let receiver: v8::Local<v8::Value> = this.into();
    for (k, vv) in snapshot {
        let Some(kv) = v8_str(scope, &k) else {
            return;
        };
        if cb
            .call(scope, this_arg, &[vv, kv.into(), receiver])
            .is_none()
        {
            return;
        }
    }
}

fn form_data_entries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_form_data_rc(scope, this) else {
        return;
    };
    let cloned_entries = rc.borrow().entries.clone();
    let mut items: Vec<v8::Local<v8::Value>> = Vec::with_capacity(cloned_entries.len());
    for entry in &cloned_entries {
        let Some(kv) = v8_str(scope, &entry.name) else {
            return;
        };
        let Some(vv) = FormDataData::value_to_v8(scope, this, &entry.value) else {
            return;
        };
        let pair = v8::Array::new_with_elements(scope, &[kv.into(), vv]);
        items.push(pair.into());
    }
    if let Some(iter) = make_array_iterator(scope, &items) {
        rv.set(iter);
    }
}

fn form_data_keys<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_form_data_rc(scope, args.this()) else {
        return;
    };
    let names: Vec<String> = rc.borrow().entries.iter().map(|e| e.name.clone()).collect();
    let items: Vec<v8::Local<v8::Value>> = names
        .iter()
        .filter_map(|n| v8_str(scope, n).map(Into::into))
        .collect();
    if let Some(iter) = make_array_iterator(scope, &items) {
        rv.set(iter);
    }
}

fn form_data_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_form_data_rc(scope, this) else {
        return;
    };
    let cloned_entries = rc.borrow().entries.clone();
    let items: Vec<v8::Local<v8::Value>> = cloned_entries
        .iter()
        .filter_map(|e| FormDataData::value_to_v8(scope, this, &e.value))
        .collect();
    if let Some(iter) = make_array_iterator(scope, &items) {
        rv.set(iter);
    }
}

fn form_data_context_hook(scope: &mut v8::PinScope) {
    set_symbol_iterator_alias(scope, InterfaceId::FormData, "entries");
}

/// Register the native `FormData` interface on the current isolate & context.
pub fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::FormData, form_data_ctor, 0)
        .method("append", form_data_append, 2)
        .method("delete", form_data_delete, 1)
        .method("get", form_data_get, 1)
        .method("getAll", form_data_get_all, 1)
        .method("has", form_data_has, 1)
        .method("set", form_data_set, 2)
        .method("entries", form_data_entries, 0)
        .method("forEach", form_data_for_each, 1)
        .method("keys", form_data_keys, 0)
        .method("values", form_data_values, 0)
        .finish();
    form_data_context_hook(scope);
    WebIdlStore::register_context_hook(scope, form_data_context_hook);
}
