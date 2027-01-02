//! Loads scripts and style sheets that scripts put into the page, or that stand in
//! a document that `document.close()` has completed: side by side through the
//! client of the page, and past a `window.fetch` of its own. Also the events that
//! tell of them, and the errors of scripts.

use std::pin::Pin;
use std::time::Duration;

use deno_core::{JsRuntime, v8};
use tokio::time::timeout;

use super::super::arena_ops::{get_attr, is_in_active_document, with_dom};
use super::super::document::iframe_doc::add_dynamic_stylesheet;
use super::super::wrapper::try_node_id;
use super::ordered_queue::{self, Line, Order, Place, Step};
use super::{SpaLoaderState, Writes, current_generation, is_current_generation, tasks_of};
use crate::dom::Dom;
use crate::js_runtime::deliveries::{Recipient, deliver};
use crate::js_runtime::extensions::fetch_ext::{
    self, LONG_POLL_EXEMPT_AGE, Resource, ResourceKind, tab_id_from_op_state,
};
use crate::js_runtime::webidl::builder::{get_prop, to_rust_string, v8_str};
use crate::js_runtime::webidl::cssom::media_query::{MediaEnv, eval_media_query_with_env};
use crate::js_runtime::webidl::events;
use crate::js_runtime::webidl::navigation::{current_href, resolve_url};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

pub(super) fn record_script_error(
    scope: &mut v8::PinScope,
    err_val: v8::Local<v8::Value>,
    source: &str,
) {
    let base_msg = v8::Local::<v8::Object>::try_from(err_val)
        .ok()
        .and_then(|o| get_prop(scope, o, "message"))
        .filter(|v| !v.is_undefined())
        .and_then(|v| to_rust_string(scope, v))
        .or_else(|| to_rust_string(scope, err_val))
        .unwrap_or_else(|| "Script error".to_string());
    let stack = v8::Local::<v8::Object>::try_from(err_val)
        .ok()
        .and_then(|o| get_prop(scope, o, "stack"))
        .filter(|v| !v.is_undefined())
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();
    let stack_part = if stack.is_empty() {
        String::new()
    } else {
        let truncated: String = stack.chars().take(800).collect();
        format!("\n{truncated}")
    };
    let src_label = if source.is_empty() { "inline" } else { source };
    let formatted = format!("{base_msg} @{src_label}:0{stack_part}");
    crate::js_runtime::internal_state::push_script_error(scope, formatted);
}

pub(super) fn fire_script_event(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    ev_type: &str,
) {
    let Some(ev) = events::new_event(scope, ev_type, false, false) else {
        return;
    };
    v8::tc_scope!(let tc, scope);
    let _ = events::dispatch_event_on(tc, target, ev);
}

fn deferred_script_event_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let generation = arr.get_index(scope, 2);
    let generation = generation.and_then(|number| number.number_value(scope));
    if !generation.is_some_and(|generation| is_current_generation(scope, generation)) {
        return;
    }
    let Some(target) = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let ev_type = arr
        .get_index(scope, 1)
        .map(|v| v.to_rust_string_lossy(scope))
        .unwrap_or_default();
    if !ev_type.is_empty() {
        fire_script_event(scope, target, &ev_type);
    }
}

/// Defer a `<script>` / `<link>` `load` or `error` event onto a ref'd macrotask
/// (falling back to a microtask in bare isolates without timers) so events
/// never fire synchronously inside `appendChild` (prevents React Error #327).
pub(super) fn schedule_script_event(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    ev_type: &str,
) {
    let Some(ev_v) = v8_str(scope, ev_type) else {
        return;
    };
    let gen_v: v8::Local<v8::Value> =
        v8::Number::new(scope, current_generation(scope) as f64).into();
    let data = v8::Array::new_with_elements(scope, &[target.into(), ev_v.into(), gen_v]);
    let Some(cb) = v8::Function::builder(deferred_script_event_cb)
        .length(0)
        .data(data.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if !crate::js_runtime::webidl::timers::schedule_macrotask(scope, cb) {
        scope.enqueue_microtask(cb);
    }
}

fn set_str_prop(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, key: &str, val: &str) {
    if let (Some(k), Some(v)) = (v8_str(scope, key), v8_str(scope, val)) {
        let _ = obj.set(scope, k.into(), v.into());
    }
}

/// Drain the thread-local CSP violations that the checks have recorded and
/// dispatch native `SecurityPolicyViolationEvent` on `document` and `window`.
pub(super) fn tell_of_violations(scope: &mut v8::PinScope) {
    let violations = fetch_ext::drain_csp_violations();
    if violations.is_empty() {
        return;
    }
    let global = scope.get_current_context().global(scope);
    let doc_obj =
        get_prop(scope, global, "document").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    let doc_uri = current_href(scope);
    let spv_ctor = WebIdlStore::get_constructor(scope, InterfaceId::SecurityPolicyViolationEvent);
    let Some(ev_type) = v8_str(scope, "securitypolicyviolation") else {
        return;
    };
    for v in violations {
        let Some(ctor) = spv_ctor else {
            continue;
        };
        let init = v8::Object::new(scope);
        if let Some(k) = v8_str(scope, "bubbles") {
            let b = v8::Boolean::new(scope, true);
            let _ = init.set(scope, k.into(), b.into());
        }
        if let Some(k) = v8_str(scope, "cancelable") {
            let b = v8::Boolean::new(scope, false);
            let _ = init.set(scope, k.into(), b.into());
        }
        set_str_prop(scope, init, "documentURI", &doc_uri);
        set_str_prop(scope, init, "blockedURI", &v.blocked_uri);
        set_str_prop(scope, init, "violatedDirective", &v.violated_directive);
        set_str_prop(scope, init, "effectiveDirective", &v.effective_directive);
        set_str_prop(scope, init, "disposition", &v.disposition);

        let ev_opt = {
            v8::tc_scope!(let tc, scope);
            ctor.new_instance(tc, &[ev_type.into(), init.into()])
        };
        if let Some(ev) = ev_opt {
            if let Some(doc) = doc_obj {
                v8::tc_scope!(let tc, scope);
                let _ = events::dispatch_event_on(tc, doc, ev);
            }
            v8::tc_scope!(let tc, scope);
            let _ = events::dispatch_event_on(tc, global, ev);
        }
    }
}

/// Load the classic script `address` of `element` and run it when its turn has
/// come.
pub(super) fn load_classic_script(
    scope: &mut v8::PinScope,
    element: v8::Local<v8::Object>,
    address: String,
    order: Order,
    writes: Writes,
    nonce: String,
) {
    let step = Step::External(writes);
    let place = ordered_queue::enqueue(scope, order, step, Some(element), &address);
    if let Some(place) = place {
        load_resource(scope, place, address, ResourceKind::Script, nonce);
    }
}

/// A `<link>` that names a style sheet.
struct SheetLink {
    address: String,
    nonce: String,
    /// It counts only once a reader has picked it, and nobody does that here.
    is_alternate: bool,
    media: String,
}

impl SheetLink {
    /// What the element `id` says. `None` if it is not in the page, or if a browser
    /// does not load a sheet for it.
    fn of(dom: &Dom, id: u32) -> Option<Self> {
        let is_there = is_in_active_document(dom, id);
        Self::with(|name| get_attr(dom, id, name)).filter(|_| is_there)
    }

    /// What an element with these attributes says.
    fn with(attribute: impl Fn(&str) -> Option<String>) -> Option<Self> {
        let text = |name| attribute(name).unwrap_or_default();
        let rel = text("rel");
        let has = |word: &str| {
            let mut words = rel.split_ascii_whitespace();
            words.any(|own| own.eq_ignore_ascii_case(word))
        };
        let address = text("href").trim().to_string();
        let is_loaded = has("stylesheet")
            && !address.is_empty()
            && is_css(&text("type"))
            && attribute("disabled").is_none();
        is_loaded.then(|| Self {
            address,
            nonce: text("nonce"),
            is_alternate: has("alternate"),
            media: text("media"),
        })
    }

    /// Whether the sheet counts for the page.
    fn is_used(&self, scope: &mut v8::PinScope) -> bool {
        let environment = MediaEnv::from_scope(scope);
        let is_for_all = self.media.trim().is_empty();
        !self.is_alternate && (is_for_all || eval_media_query_with_env(&environment, &self.media))
    }
}

/// Whether `kind`, the `type` of a `<link>`, is that of style sheets.
fn is_css(kind: &str) -> bool {
    let name = kind.split(';').next().unwrap_or_default().trim();
    name.is_empty() || name.eq_ignore_ascii_case("text/css")
}

/// Whether the `<link>` `id` names a style sheet now, but did not when its attribute
/// `changed` was `old`.
pub(super) fn has_become_sheet(dom: &Dom, id: u32, changed: &str, old: Option<&str>) -> bool {
    let before = |name: &str| match name == changed {
        true => old.map(String::from),
        false => get_attr(dom, id, name),
    };
    SheetLink::of(dom, id).is_some() && SheetLink::with(before).is_none()
}

/// Load what the `<link>` `id` names if that is a style sheet. In a `line` the
/// scripts behind it wait for it.
pub(super) fn load_stylesheet(
    scope: &mut v8::PinScope,
    element: v8::Local<v8::Object>,
    id: u32,
    line: Option<Line>,
) {
    let Some(state) = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default) else {
        return;
    };
    let Some(link) = with_dom(scope, |dom| SheetLink::of(dom, id)).flatten() else {
        return;
    };
    if !state.borrow_mut().loaded_stylesheet_links.insert(id) {
        return;
    }
    let Some(address) = resolve_url(scope, &link.address).map(String::from) else {
        schedule_script_event(scope, element, "error");
        return;
    };
    let order = Order {
        // Nobody waits for a sheet that is not used.
        line: line.filter(|_| link.is_used(scope)),
        is_async: false,
    };
    let place = ordered_queue::enqueue(scope, order, Step::Sheet, Some(element), &address);
    if let Some(place) = place {
        load_resource(scope, place, address, ResourceKind::Style, link.nonce);
    }
}

/// Use the style sheet `css` that has come for the `<link>` `element`.
pub(super) fn use_stylesheet(scope: &mut v8::PinScope, element: v8::Local<v8::Object>, css: &str) {
    let link = try_node_id(scope, element.into())
        .and_then(|id| with_dom(scope, |dom| SheetLink::of(dom, id))?);
    if link.is_some_and(|link| link.is_used(scope)) {
        add_dynamic_stylesheet(scope, css);
    }
}

/// The text of a script or style sheet. An `Err` if it does not come.
type Outcome = Result<String, ()>;

/// A script or style sheet that is being loaded.
type Loading = Pin<Box<dyn Future<Output = Outcome>>>;

/// Load what stands at `place` and tell its line.
fn load_resource(
    scope: &mut v8::PinScope,
    place: Place,
    url: String,
    kind: ResourceKind,
    nonce: String,
) {
    let referer = current_href(scope);
    let op_state = JsRuntime::op_state_from(scope);
    let tab_id = tab_id_from_op_state(&op_state.borrow());
    let resource = Resource {
        kind,
        url,
        referer,
        nonce,
        tab_id,
    };
    if let Some(outcome) = resource.at_hand() {
        tasks_of(scope).spawn(move |scope| has_come(scope, place, outcome));
        return;
    }
    // The page waits for a while, and hears of it when that was not long enough.
    // What is still loaded then comes when it comes.
    let ask = async move |page: Recipient<Result<Outcome, Loading>>| {
        let mut answer: Loading = Box::pin(resource.load());
        let outcome = timeout(LONG_POLL_EXEMPT_AGE, &mut answer).await;
        page.give(outcome.map_err(|_| answer)).await;
    };
    deliver(
        scope,
        Duration::MAX,
        ask,
        move |scope, outcome| match outcome {
            Ok(outcome) => has_come(scope, place, outcome),
            Err(answer) => {
                ordered_queue::takes_long(scope, place);
                let ask = async move |page: Recipient<Outcome>| page.give(answer.await).await;
                deliver(scope, Duration::ZERO, ask, move |scope, outcome| {
                    has_come(scope, place, outcome);
                });
            }
        },
    );
}

fn has_come(scope: &mut v8::PinScope, place: Place, outcome: Outcome) {
    tell_of_violations(scope);
    ordered_queue::run_later(scope, place, outcome);
}
