//! Zero-footprint native V8 CDP `console.*` and `Document.prototype.{open,write,writeln,close}`
//! hooks emitting `CdpEventOut::ConsoleApiCalled` and how far a written document is:
//! `DocumentOpened`, `DocumentParsed` and `DocumentContentUpdated` (supporting Playwright's `page.setContent(html)` without leaking any main-window properties).

use std::time::{SystemTime, UNIX_EPOCH};

use deno_core::v8;

use crate::cdp::runtime_state::{
    emit_cdp_event, serialize_remote_object, with_cdp_state, with_cdp_state_mut,
};
use crate::cdp::types::{CdpEventOut, RemoteObject};
use crate::dom::NodeId;
use crate::js_runtime::internal_state::set_document_ready_state;
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, set_private, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::dom::document::rewrite::{empty_page, show_draft};
use crate::js_runtime::webidl::dom::spa_loader::get_current_script;
use crate::js_runtime::webidl::dom::spa_loader::written_document::{self, Progress};
use crate::js_runtime::webidl::dom::wrapper::{try_node_id, wrap_node};
use crate::js_runtime::webidl::events::{dispatch_event_on, mark_event_trusted, new_event};
use crate::js_runtime::webidl::navigation::current_href;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

/// Private slot on `document` tracking whether `document.open()` was called.
const PRIV_DOC_OPENED: &str = "__chromia_cdp_doc_opened__";
/// Private slot on `document` buffering `document.write(...)` chunks after `document.open()`.
const PRIV_DOC_WRITE_BUF: &str = "__chromia_cdp_doc_write_buf__";

fn now_epoch_secs_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn cdp_console_hook_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(meta) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let orig_fn = meta
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok());
    let kind = meta
        .get_index(scope, 1)
        .map(|v| v.to_rust_string_lossy(scope))
        .unwrap_or_else(|| "log".to_string());

    let argc = args.length();
    let mut call_args = Vec::with_capacity(argc.max(0) as usize);
    for i in 0..argc {
        call_args.push(args.get(i));
    }

    if let Some(orig) = orig_fn {
        v8::tc_scope!(let tc, scope);
        if let Some(res) = orig.call(tc, args.this().into(), &call_args) {
            rv.set(res);
        }
    }

    let has_sink = with_cdp_state(scope, |st| st.event_sink.is_some());
    if !has_sink {
        return;
    }
    let ctx_id = with_cdp_state(scope, |st| st.active_context_id);
    let mut remote_args = Vec::with_capacity(call_args.len());
    for val in call_args {
        if let Ok(ro) = serialize_remote_object(scope, val, false, None, ctx_id) {
            remote_args.push(ro);
        } else {
            remote_args.push(RemoteObject::undefined());
        }
    }
    emit_cdp_event(
        scope,
        CdpEventOut::ConsoleApiCalled {
            kind,
            args: remote_args,
            execution_context_id: ctx_id,
            timestamp: now_epoch_secs_f64(),
        },
    );
}

fn cdp_doc_open_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let is_main_doc = try_node_id(scope, this.into()) == Some(NodeId::DOCUMENT.to_raw());
    if is_main_doc {
        // A script of a document that is still parsed writes into that.
        if written_document::is_loading(scope) && get_current_script(scope).is_some() {
            rv.set(this.into());
            return;
        }
        empty_page(scope);
        set_document_ready_state(scope, "loading");
        let yes = v8::Boolean::new(scope, true);
        set_private(scope, this, PRIV_DOC_OPENED, yes.into());
        if let Some(empty) = v8_str(scope, "") {
            set_private(scope, this, PRIV_DOC_WRITE_BUF, empty.into());
        }
        let url = current_href(scope);
        emit_cdp_event(scope, CdpEventOut::DocumentOpened { url });
        rv.set(this.into());
        return;
    }
    if let Ok(orig) = v8::Local::<v8::Function>::try_from(args.data()) {
        v8::tc_scope!(let tc, scope);
        if let Some(res) = orig.call(tc, this.into(), &[]) {
            rv.set(res);
        }
    } else {
        rv.set(this.into());
    }
}

fn cdp_doc_write_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Ok(meta) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let orig = meta
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok());
    let add_nl = meta
        .get_index(scope, 1)
        .is_some_and(|v| v.boolean_value(scope));

    let opened = try_node_id(scope, this.into()) == Some(NodeId::DOCUMENT.to_raw())
        && get_private(scope, this, PRIV_DOC_OPENED).is_some_and(|v| v.is_true());

    if opened {
        let mut buf = get_private(scope, this, PRIV_DOC_WRITE_BUF)
            .filter(|v| v.is_string())
            .map(|v| v.to_rust_string_lossy(scope))
            .unwrap_or_default();
        for i in 0..args.length() {
            if let Some(part) = to_rust_string(scope, args.get(i)) {
                buf.push_str(&part);
            }
        }
        if add_nl {
            buf.push('\n');
        }
        if let Some(s) = v8_str(scope, &buf) {
            set_private(scope, this, PRIV_DOC_WRITE_BUF, s.into());
        }
        show_draft(scope, &buf);
        return;
    }

    if let Some(f) = orig {
        let mut call_args = Vec::with_capacity(args.length().max(0) as usize);
        for i in 0..args.length() {
            call_args.push(args.get(i));
        }
        v8::tc_scope!(let tc, scope);
        let _ = f.call(tc, this.into(), &call_args);
    }
}

fn cdp_doc_close_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Ok(orig) = v8::Local::<v8::Function>::try_from(args.data()) {
        v8::tc_scope!(let tc, scope);
        let _ = orig.call(tc, this.into(), &[]);
    }
    let is_main_doc = try_node_id(scope, this.into()) == Some(NodeId::DOCUMENT.to_raw());
    if !is_main_doc {
        return;
    }
    let was_opened = get_private(scope, this, PRIV_DOC_OPENED).is_some_and(|v| v.is_true());
    delete_private(scope, this, PRIV_DOC_OPENED);
    delete_private(scope, this, PRIV_DOC_WRITE_BUF);

    if was_opened {
        written_document::start(scope, document_goes_on);
    } else if !written_document::is_loading(scope) {
        emit_cdp_event(scope, CdpEventOut::DocumentParsed);
        tell_of_new_content(scope, this);
    }
}

fn document_goes_on(scope: &mut v8::PinScope, progress: Progress) {
    let Some(document) = wrap_node(scope, NodeId::DOCUMENT.to_raw()) else {
        return;
    };
    let window = scope.get_current_context().global(scope);
    let (state, events) = match progress {
        Progress::Parsed => (
            "interactive",
            vec![
                (document, "readystatechange", false),
                (document, "DOMContentLoaded", true),
                (window, "DOMContentLoaded", true),
            ],
        ),
        Progress::Loaded => (
            "complete",
            vec![
                (document, "readystatechange", false),
                (window, "load", false),
            ],
        ),
    };
    set_document_ready_state(scope, state);
    for (target, ev_type, bubbles) in events {
        if let Some(ev) = new_event(scope, ev_type, bubbles, false) {
            let _ = mark_event_trusted(scope, ev.into());
            let _ = dispatch_event_on(scope, target, ev);
        }
    }
    match progress {
        Progress::Parsed => emit_cdp_event(scope, CdpEventOut::DocumentParsed),
        Progress::Loaded => tell_of_new_content(scope, document),
    }
}

fn tell_of_new_content(scope: &mut v8::PinScope, document: v8::Local<v8::Object>) {
    let url = current_href(scope);
    let title = get_prop(scope, document, "title")
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();

    emit_cdp_event(scope, CdpEventOut::DocumentContentUpdated { url, title });
}

/// Install idempotent native V8 hooks on `console.*` and
/// `Document.prototype.{open,write,writeln,close}` (zero main-window leaks).
pub(crate) fn ensure_cdp_hooks_installed(scope: &mut v8::PinScope) {
    let already = with_cdp_state(scope, |st| st.hooks_installed);
    if already {
        return;
    }
    with_cdp_state_mut(scope, |st| st.hooks_installed = true);

    let global = scope.get_current_context().global(scope);
    if let Some(console_obj) =
        get_prop(scope, global, "console").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        for &(method, kind) in &[
            ("log", "log"),
            ("info", "info"),
            ("debug", "debug"),
            ("warn", "warning"),
            ("error", "error"),
            ("trace", "trace"),
        ] {
            if let Some(orig) = get_prop(scope, console_obj, method).filter(|v| v.is_function())
                && let (Some(k), Some(kind_v8)) = (v8_str(scope, method), v8_str(scope, kind))
            {
                let data = v8::Array::new_with_elements(scope, &[orig, kind_v8.into()]);
                if let Some(wrapped) = v8::Function::builder(cdp_console_hook_cb)
                    .length(0)
                    .data(data.into())
                    .constructor_behavior(v8::ConstructorBehavior::Throw)
                    .build(scope)
                {
                    wrapped.set_name(k);
                    let _ = console_obj.define_own_property(
                        scope,
                        k.into(),
                        wrapped.into(),
                        v8::PropertyAttribute::NONE,
                    );
                }
            }
        }
    }

    if let Some(doc_proto) = WebIdlStore::get_prototype(scope, InterfaceId::Document) {
        if let Some(orig_open) = get_prop(scope, doc_proto, "open").filter(|v| v.is_function())
            && let Some(k) = v8_str(scope, "open")
            && let Some(wrapped) = v8::Function::builder(cdp_doc_open_cb)
                .length(0)
                .data(orig_open)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(scope)
        {
            wrapped.set_name(k);
            let _ = doc_proto.define_own_property(
                scope,
                k.into(),
                wrapped.into(),
                v8::PropertyAttribute::NONE,
            );
        }
        for &(name, add_nl) in &[("write", false), ("writeln", true)] {
            if let Some(orig) = get_prop(scope, doc_proto, name).filter(|v| v.is_function())
                && let Some(k) = v8_str(scope, name)
            {
                let nl_v = v8::Boolean::new(scope, add_nl);
                let data = v8::Array::new_with_elements(scope, &[orig, nl_v.into()]);
                if let Some(wrapped) = v8::Function::builder(cdp_doc_write_cb)
                    .length(1)
                    .data(data.into())
                    .constructor_behavior(v8::ConstructorBehavior::Throw)
                    .build(scope)
                {
                    wrapped.set_name(k);
                    let _ = doc_proto.define_own_property(
                        scope,
                        k.into(),
                        wrapped.into(),
                        v8::PropertyAttribute::NONE,
                    );
                }
            }
        }
        if let Some(orig_close) = get_prop(scope, doc_proto, "close").filter(|v| v.is_function())
            && let Some(k) = v8_str(scope, "close")
            && let Some(wrapped) = v8::Function::builder(cdp_doc_close_cb)
                .length(0)
                .data(orig_close)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(scope)
        {
            wrapped.set_name(k);
            let _ = doc_proto.define_own_property(
                scope,
                k.into(),
                wrapped.into(),
                v8::PropertyAttribute::NONE,
            );
        }
    }
}
