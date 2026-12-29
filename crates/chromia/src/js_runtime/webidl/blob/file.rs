//! Native V8 W3C `File` interface (inherits `Blob`).

use super::super::builder::{
    InterfaceBuilder, get_opt_f64, require_construct_call, throw_type_error, to_rust_string, v8_str,
};
use super::super::store::{InterfaceId, WebIdlStore};
use super::{BlobState, FileMeta, collect_blob_parts, parse_blob_options};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

fn now_epoch_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0)
}

fn file_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "File") {
        return;
    }
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct 'File': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some((mime_type, native_endings, opts)) = parse_blob_options(scope, args.get(2), "File")
    else {
        return;
    };
    let Some(bytes) = collect_blob_parts(scope, args.get(0), native_endings, "File") else {
        return;
    };
    let Some(name) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let last_modified = opts
        .and_then(|o| get_opt_f64(scope, o, "lastModified"))
        .map(|v| if v.is_finite() { v.trunc() } else { 0.0 })
        .unwrap_or_else(now_epoch_ms);

    let state = Rc::new(RefCell::new(BlobState {
        bytes,
        mime_type,
        file_meta: Some(FileMeta {
            name,
            last_modified,
            webkit_relative_path: String::new(),
        }),
    }));
    let this = args.this();
    if WebIdlStore::wrap(scope, this, InterfaceId::File, state).is_some() {
        rv.set(this.into());
    }
}

fn file_get_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<BlobState>(scope, args.this().into(), InterfaceId::File)
    else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let name = rc
        .borrow()
        .file_meta
        .as_ref()
        .map(|m| m.name.clone())
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &name) {
        rv.set(s.into());
    }
}

fn file_get_last_modified<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<BlobState>(scope, args.this().into(), InterfaceId::File)
    else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let lm = rc
        .borrow()
        .file_meta
        .as_ref()
        .map(|m| m.last_modified)
        .unwrap_or(0.0);
    rv.set(v8::Number::new(scope, lm).into());
}

fn file_get_last_modified_date<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<BlobState>(scope, args.this().into(), InterfaceId::File)
    else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let lm = rc
        .borrow()
        .file_meta
        .as_ref()
        .map(|m| m.last_modified)
        .unwrap_or(0.0);
    if let Some(date) = v8::Date::new(scope, lm) {
        rv.set(date.into());
    }
}

fn file_get_webkit_relative_path<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<BlobState>(scope, args.this().into(), InterfaceId::File)
    else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let rel = rc
        .borrow()
        .file_meta
        .as_ref()
        .map(|m| m.webkit_relative_path.clone())
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &rel) {
        rv.set(s.into());
    }
}

/// Register the native `File` interface (inherits `Blob`).
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::File, file_ctor, 2)
        .inherit(InterfaceId::Blob)
        .getter("name", file_get_name)
        .getter("lastModified", file_get_last_modified)
        .getter("lastModifiedDate", file_get_last_modified_date)
        .getter("webkitRelativePath", file_get_webkit_relative_path)
        .finish();
}
