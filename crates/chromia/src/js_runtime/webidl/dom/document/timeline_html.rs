//! Native V8 `AnimationTimeline`, `DocumentTimeline` (`document.timeline`), and
//! `Document.parseHTMLUnsafe(html)` (WHATWG HTML §13.3 / Web Animations).

use super::super::arena_ops::with_dom_mut;
use super::iframe_doc::{alloc_detached_document_node, new_detached_document};
use super::require_doc_id;
use crate::html_parser::{Allowed, parse_html_into};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_private, set_private, throw_type_error, to_rust_string, try_get_prop,
    v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_DOC_TIMELINE: &str = "__chromia_doc_timeline__";
const PRIV_TL_START_MS: &str = "__chromia_tl_start_ms__";
const PRIV_TL_ORIGIN_TIME: &str = "__chromia_tl_origin_time__";

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn doc_timeline_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'DocumentTimeline': Please use the 'new' operator, this DOM object constructor cannot be called as a function.",
        );
        return;
    }
    let mut origin_time = 0.0_f64;
    if args.length() >= 1 && !args.get(0).is_undefined() && !args.get(0).is_null() {
        let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
            throw_type_error(
                scope,
                "Failed to construct 'DocumentTimeline': The provided value is not of type 'DocumentTimelineOptions'.",
            );
            return;
        };
        let Ok(ot_v) = try_get_prop(scope, opts, "originTime") else {
            return;
        };
        if !ot_v.is_undefined() {
            let Some(n) = ot_v.number_value(scope) else {
                return;
            };
            if !n.is_finite() {
                throw_type_error(
                    scope,
                    "Failed to construct 'DocumentTimeline': The provided double value is non-finite.",
                );
                return;
            }
            origin_time = n;
        }
    }
    let start = v8::Number::new(scope, now_ms());
    let origin = v8::Number::new(scope, origin_time);
    set_private(scope, args.this(), PRIV_TL_START_MS, start.into());
    set_private(scope, args.this(), PRIV_TL_ORIGIN_TIME, origin.into());
}

fn tl_get_current_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let start = get_private(scope, args.this(), PRIV_TL_START_MS)
        .and_then(|v| v.number_value(scope))
        .unwrap_or_else(now_ms);
    let origin = get_private(scope, args.this(), PRIV_TL_ORIGIN_TIME)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(0.0);
    let elapsed = (now_ms() - start) - origin;
    // Match Chrome's 0.1ms coarsened timeline precision.
    let coarsened = (elapsed * 10.0).floor() / 10.0;
    rv.set_double(coarsened);
}

/// Install static `Document.parseHTMLUnsafe(html)` on the `Document` constructor.
fn install_doc_statics_in_context(scope: &mut v8::PinScope) {
    if let Some(doc_ctor) = WebIdlStore::get_constructor(scope, InterfaceId::Document)
        && let (Some(key), Some(func)) = (
            v8_str(scope, "parseHTMLUnsafe"),
            v8::Function::builder(doc_parse_html_unsafe)
                .length(1)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(scope),
        )
    {
        func.set_name(key);
        let _ = doc_ctor.define_own_property(
            scope,
            key.into(),
            func.into(),
            v8::PropertyAttribute::NONE,
        );
    }
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::AnimationTimeline)
        .getter("currentTime", tl_get_current_time)
        .finish();
    InterfaceBuilder::new(scope, InterfaceId::DocumentTimeline, doc_timeline_ctor, 0)
        .inherit(InterfaceId::AnimationTimeline)
        .finish();
    install_doc_statics_in_context(scope);
    WebIdlStore::register_context_hook(scope, install_doc_statics_in_context);
}

/// `Document.prototype.timeline` getter (`[SameObject]` `DocumentTimeline`).
pub(super) fn doc_get_timeline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_doc_id(scope, this).is_none() {
        return;
    }
    if let Some(existing) = get_private(scope, this, PRIV_DOC_TIMELINE)
        && existing.is_object()
    {
        rv.set(existing);
        return;
    }
    let Some(ctor) = WebIdlStore::get_constructor(scope, InterfaceId::DocumentTimeline) else {
        return;
    };
    v8::tc_scope!(let tc, scope);
    if let Some(tl) = ctor.new_instance(tc, &[]) {
        set_private(tc, this, PRIV_DOC_TIMELINE, tl.into());
        rv.set(tl.into());
    }
}

/// Static `Document.parseHTMLUnsafe(html)` (WHATWG HTML §13.3).
fn doc_parse_html_unsafe<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'parseHTMLUnsafe' on 'Document': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(html) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let allowed = Allowed {
        shadow_roots: true,
        ..Allowed::default()
    };
    let document = with_dom_mut(scope, |dom| {
        let id = alloc_detached_document_node(dom);
        parse_html_into(dom, id, &html, allowed);
        id.to_raw()
    });
    if let Some(document) = document.and_then(|id| new_detached_document(scope, id)) {
        rv.set(document.into());
    }
}
