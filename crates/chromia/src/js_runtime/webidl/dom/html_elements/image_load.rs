//! Native `HTMLImageElement` async `src` loader and `load` / `error` event
//! dispatch.
//!
//! Ensures broken images (unresolvable URLs, network/DNS errors, invalid `data:`
//! URIs, missing `blob:` URLs, answers that are no image) set `naturalWidth = 0`,
//! `naturalHeight = 0`, `complete = true`, and dispatch an asynchronous `error`
//! event (`img.onerror` + `addEventListener('error')`).

use super::image_size;
use crate::js_runtime::deliveries::deliver;
use crate::js_runtime::extensions::fetch_ext::{Answer, Request};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, set_private, v8_str,
};
use crate::js_runtime::webidl::dom::arena_ops::{get_attr, with_dom};
use crate::js_runtime::webidl::navigation::resolve_url;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::js_runtime::webidl::{events, timers};
use crate::net::ResourceType;
use deno_core::v8;

const ACCEPT: &str = "image/avif,image/webp,image/apng,image/*,*/*;q=0.8";

const PRIV_IMG_LOAD_GEN: &str = "__bo_img_load_gen__";
const PRIV_IMG_NAT_W: &str = "__bo_img_nat_w__";
const PRIV_IMG_NAT_H: &str = "__bo_img_nat_h__";
const PRIV_IMG_FAILED: &str = "__bo_img_failed__";
const PRIV_IMG_COMPLETE: &str = "__bo_img_complete__";

pub(super) fn natural_width_override(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
) -> Option<u32> {
    get_private(scope, el, PRIV_IMG_NAT_W)
        .filter(|v| v.is_number())
        .and_then(|v| v.uint32_value(scope))
}

pub(super) fn natural_height_override(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
) -> Option<u32> {
    get_private(scope, el, PRIV_IMG_NAT_H)
        .filter(|v| v.is_number())
        .and_then(|v| v.uint32_value(scope))
}

pub(super) fn is_failed(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) -> bool {
    get_private(scope, el, PRIV_IMG_FAILED)
        .filter(|v| v.is_boolean())
        .map(|v| v.boolean_value(scope))
        .unwrap_or(false)
}

pub(super) fn complete_override(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
) -> Option<bool> {
    get_private(scope, el, PRIV_IMG_COMPLETE)
        .filter(|v| v.is_boolean())
        .map(|v| v.boolean_value(scope))
}

fn next_img_gen(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) -> u32 {
    let prev = get_private(scope, el, PRIV_IMG_LOAD_GEN)
        .filter(|v| v.is_number())
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0);
    let next = prev.wrapping_add(1).max(1);
    let v = v8::Integer::new_from_unsigned(scope, next);
    set_private(scope, el, PRIV_IMG_LOAD_GEN, v.into());
    next
}

fn current_img_gen(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) -> u32 {
    get_private(scope, el, PRIV_IMG_LOAD_GEN)
        .filter(|v| v.is_number())
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0)
}

fn clear_img_state(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) {
    delete_private(scope, el, PRIV_IMG_NAT_W);
    delete_private(scope, el, PRIV_IMG_NAT_H);
    delete_private(scope, el, PRIV_IMG_FAILED);
    delete_private(scope, el, PRIV_IMG_COMPLETE);
}

fn dispatch_simple_event(scope: &mut v8::PinScope, el: v8::Local<v8::Object>, event_name: &str) {
    let ev_ctor = WebIdlStore::get_constructor(scope, InterfaceId::Event).or_else(|| {
        let global = scope.get_current_context().global(scope);
        get_prop(scope, global, "Event").and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    });
    let Some(ev_ctor) = ev_ctor else {
        return;
    };
    let Some(ev_type) = v8_str(scope, event_name) else {
        return;
    };
    let init = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "bubbles") {
        let f = v8::Boolean::new(scope, false);
        let _ = init.set(scope, k.into(), f.into());
    }
    if let Some(k) = v8_str(scope, "cancelable") {
        let f = v8::Boolean::new(scope, false);
        let _ = init.set(scope, k.into(), f.into());
    }
    v8::tc_scope!(let tc, scope);
    if let Some(ev) = ev_ctor.new_instance(tc, &[ev_type.into(), init.into()]) {
        let _ = events::dispatch_event_on(tc, el, ev);
    }
}

fn settle_image(scope: &mut v8::PinScope, el: v8::Local<v8::Object>, dims: Option<(u32, u32)>) {
    let (w, h, failed, ev_name) = match dims {
        Some((w, h)) if w > 0 && h > 0 => (w, h, false, "load"),
        _ => (0, 0, true, "error"),
    };
    let w_v = v8::Integer::new_from_unsigned(scope, w);
    let h_v = v8::Integer::new_from_unsigned(scope, h);
    let failed_v = v8::Boolean::new(scope, failed);
    let complete_v = v8::Boolean::new(scope, true);
    set_private(scope, el, PRIV_IMG_NAT_W, w_v.into());
    set_private(scope, el, PRIV_IMG_NAT_H, h_v.into());
    set_private(scope, el, PRIV_IMG_FAILED, failed_v.into());
    set_private(scope, el, PRIV_IMG_COMPLETE, complete_v.into());
    dispatch_simple_event(scope, el, ev_name);
}

/// The size of an image. Nothing tells a picture in SVG from other text but its
/// type.
fn size_of(answer: &Answer) -> Option<(u32, u32)> {
    image_size::of(&answer.body).or_else(|| {
        let is_kind = |(name, _): &&(String, String)| name == "content-type";
        let (_, kind) = answer.headers.iter().find(is_kind)?;
        let text = std::str::from_utf8(&answer.body).ok()?;
        kind.contains("svg").then(|| image_size::of_svg(text))?
    })
}

fn eval_image_load_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(cfg) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(el) = cfg
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(node_id) = cfg.get_index(scope, 1).and_then(|v| v.uint32_value(scope)) else {
        return;
    };
    let Some(expected_gen) = cfg.get_index(scope, 2).and_then(|v| v.uint32_value(scope)) else {
        return;
    };
    if current_img_gen(scope, el) != expected_gen {
        return;
    }

    let src = with_dom(scope, |dom| get_attr(dom, node_id, "src"))
        .flatten()
        .unwrap_or_default();
    if src.trim().is_empty() {
        clear_img_state(scope, el);
        return;
    }
    let Some(url) = resolve_url(scope, &src) else {
        settle_image(scope, el, None);
        return;
    };

    let mut request = Request::new(scope, ResourceType::Image, url.into());
    request.headers = vec![("accept".to_string(), ACCEPT.to_string())];
    let patience = request.patience();
    let answer = request.send();
    let image = v8::Global::new(scope, el);
    deliver(
        scope,
        patience,
        async move |page| page.give(answer.await).await,
        move |scope, answer| {
            let image = v8::Local::new(scope, &image);
            // It may want another one by now.
            if current_img_gen(scope, image) == expected_gen {
                let size = answer.ok().and_then(|answer| size_of(&answer));
                settle_image(scope, image, size);
            }
        },
    );
}

/// Schedule asynchronous load/error evaluation whenever an `HTMLImageElement`'s
/// `src` attribute changes via `img.src = ...` or `img.setAttribute('src', ...)`.
pub(super) fn notify_image_src_changed(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    node_id: u32,
) {
    if !WebIdlStore::is_instance(scope, el.into(), InterfaceId::HtmlImageElement) {
        return;
    }
    let raw_src = with_dom(scope, |dom| get_attr(dom, node_id, "src"))
        .flatten()
        .unwrap_or_default();
    if raw_src.trim().is_empty() {
        clear_img_state(scope, el);
        return;
    }

    let complete_v = v8::Boolean::new(scope, false);
    set_private(scope, el, PRIV_IMG_COMPLETE, complete_v.into());
    let gen_id = next_img_gen(scope, el);
    let id_v = v8::Integer::new_from_unsigned(scope, node_id);
    let gen_v = v8::Integer::new_from_unsigned(scope, gen_id);
    let payload = v8::Array::new_with_elements(scope, &[el.into(), id_v.into(), gen_v.into()]);
    if let Some(task) = v8::Function::builder(eval_image_load_cb)
        .length(0)
        .data(payload.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
        && !timers::schedule_macrotask(scope, task)
    {
        scope.enqueue_microtask(task);
    }
}
