//! Zero-footprint native V8 CDP `console.*` and `Document.prototype.{open,write,writeln,close}`
//! hooks emitting `CdpEventOut::ConsoleApiCalled` and `CdpEventOut::DocumentContentUpdated`
//! (supporting Playwright's `page.setContent(html)` without leaking any main-window properties).

use std::time::{SystemTime, UNIX_EPOCH};

use deno_core::v8;

use crate::cdp::runtime_state::{
    emit_cdp_event, serialize_remote_object, with_cdp_state, with_cdp_state_mut,
};
use crate::cdp::types::{CdpEventOut, RemoteObject};
use crate::dom::NodeId;
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, set_private, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::dom::arena_ops::{
    mark_layout_dirty, subtree_contains_tag, with_dom, with_dom_mut, with_dom_state_mut,
};
use crate::js_runtime::webidl::dom::iframe_realm;
use crate::js_runtime::webidl::dom::spa_loader;
use crate::js_runtime::webidl::dom::wrapper::{
    reset_for_reuse as reset_dom_cache, try_node_id, wrap_node,
};
use crate::js_runtime::webidl::events::{dispatch_event_on, mark_event_trusted, new_event};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::script_runner;
use crate::stylesheet_collector;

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
        let _ = with_dom_mut(scope, |dom| {
            let kids = dom.children(NodeId::DOCUMENT);
            for cid in kids {
                dom.detach(cid);
            }
        });
        reset_dom_cache(scope);
        mark_layout_dirty(scope);
        let yes = v8::Boolean::new(scope, true);
        set_private(scope, this, PRIV_DOC_OPENED, yes.into());
        if let Some(empty) = v8_str(scope, "") {
            set_private(scope, this, PRIV_DOC_WRITE_BUF, empty.into());
        }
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
        apply_opened_html_to_document(scope, &buf, false);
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

fn apply_opened_html_to_document(scope: &mut v8::PinScope, html: &str, run_scripts: bool) {
    let parsed_dom = crate::html_parser::parse_html(html);
    let scripts = if run_scripts {
        script_runner::find_scripts(&parsed_dom)
    } else {
        Vec::new()
    };
    let sheet_entries = stylesheet_collector::find_stylesheets(&parsed_dom);
    let stylesheets = stylesheet_collector::resolve_inline_only(&sheet_entries);

    let new_top_kids: Vec<u32> = with_dom_state_mut(scope, |ds| {
        let old_kids = ds.dom.children(NodeId::DOCUMENT);
        for cid in old_kids {
            ds.dom.detach(cid);
        }
        let mut added = Vec::new();
        for cid in parsed_dom.children(NodeId::DOCUMENT) {
            let merged = ds.dom.merge_subtree(&parsed_dom, cid);
            ds.dom.append_child(NodeId::DOCUMENT, merged);
            added.push(merged.to_raw());
        }
        ds.stylesheets = stylesheets;
        ds.update_cached_rules();
        ds.layout_engine.mark_dirty();
        added
    })
    .unwrap_or_default();

    reset_dom_cache(scope);
    for cid in new_top_kids {
        let has_iframe =
            with_dom(scope, |dom| subtree_contains_tag(dom, cid, "iframe")).unwrap_or(false);
        if has_iframe && let Some(obj) = wrap_node(scope, cid) {
            iframe_realm::register_appended_iframes(scope, obj);
        }
    }

    if !run_scripts {
        return;
    }
    for script in scripts {
        if script.is_nomodule || script.src.is_some() || script.code.is_empty() {
            continue;
        }
        let Some(src) = v8_str(scope, &script.code) else {
            continue;
        };
        v8::tc_scope!(let tc, scope);
        if let Some(compiled) = v8::Script::compile(tc, src, None) {
            let _ = compiled.run(tc);
        }
    }
    spa_loader::set_current_script(scope, v8::null(scope).into());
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
    let final_buf = get_private(scope, this, PRIV_DOC_WRITE_BUF)
        .filter(|v| v.is_string())
        .map(|v| v.to_rust_string_lossy(scope))
        .unwrap_or_default();
    delete_private(scope, this, PRIV_DOC_OPENED);
    delete_private(scope, this, PRIV_DOC_WRITE_BUF);

    if was_opened {
        if !final_buf.is_empty() {
            apply_opened_html_to_document(scope, &final_buf, true);
        }
        let global = scope.get_current_context().global(scope);
        crate::js_runtime::internal_state::set_document_ready_state(scope, "interactive");
        for (target, ev_type, bubbles) in [
            (this, "readystatechange", false),
            (this, "DOMContentLoaded", true),
            (global, "DOMContentLoaded", true),
        ] {
            if let Some(ev) = new_event(scope, ev_type, bubbles, false) {
                let _ = mark_event_trusted(scope, ev.into());
                let _ = dispatch_event_on(scope, target, ev);
            }
        }
        crate::js_runtime::internal_state::set_document_ready_state(scope, "complete");
        for (target, ev_type, bubbles) in
            [(this, "readystatechange", false), (global, "load", false)]
        {
            if let Some(ev) = new_event(scope, ev_type, bubbles, false) {
                let _ = mark_event_trusted(scope, ev.into());
                let _ = dispatch_event_on(scope, target, ev);
            }
        }
    }

    let global = scope.get_current_context().global(scope);
    let url = get_prop(scope, global, "location")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|loc| get_prop(scope, loc, "href"))
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_else(|| "about:blank".to_string());
    let title = get_prop(scope, this, "title")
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
