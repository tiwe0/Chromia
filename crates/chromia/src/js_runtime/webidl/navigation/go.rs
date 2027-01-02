//! Going to another address: inside the document, or away from it.

use deno_core::{JsRuntime, v8};
use url::{Position, Url};

use super::location::set_href;
use super::navigation_api::notify_entry_change;
use super::navigation_api_entry::snapshot_current_entry;
use super::{
    HistoryEntry, current_href, get_or_create_history_state, put_entry, state_of_current_entry,
};
use crate::js_runtime::extensions::nav_ext::NavSignal;
use crate::js_runtime::internal_state::{
    PendingNavigation, is_loaded, is_user_activation_active, set_pending_navigation,
};
use crate::js_runtime::webidl::builder::{get_private, v8_str};
use crate::js_runtime::webidl::events;
use crate::js_runtime::webidl::events_ui::{new_hash_change_event, new_pop_state_event};
use crate::js_runtime::webidl::timers::schedule_macrotask;
use crate::js_runtime::webidl::window_env::PRIV_WIN_PARENT;

/// Go to `url` as `location.assign()` does, or as `location.replace()` if `kind`
/// says so. The document stays if `url` leads to a part of it.
///
/// There is no way back to where the page was while it was still loading, unless
/// the user has done something.
pub(crate) fn go_to(scope: &mut v8::PinScope<'_, '_>, url: &Url, kind: &str) {
    let here = current_href(scope);
    let stays = url.fragment().is_some()
        && Url::parse(&here)
            .is_ok_and(|here| here[..Position::AfterQuery] == url[..Position::AfterQuery]);
    if stays {
        let is_loading = !is_in_frame(scope) && !is_loaded(scope);
        let is_replace = kind == "replace" || is_loading && !is_user_activation_active(scope);
        go_to_fragment(scope, &here, url, is_replace);
    } else {
        leave(scope, PendingNavigation::assign(url.as_str(), kind));
    }
}

/// Ask for another document. Until it is there, this one and its address stay. They
/// stay for good if no document comes from there.
pub(crate) fn leave(scope: &mut v8::PinScope<'_, '_>, navigation: PendingNavigation) {
    if is_in_frame(scope) {
        tracing::debug!(url = %navigation.url, "a frame cannot load another document yet");
        return;
    }
    if !leads_to_document(&navigation.url) {
        tracing::debug!(url = %navigation.url, "the page stays, as this leads to no document");
        return;
    }
    set_pending_navigation(scope, navigation);
    let op_state = JsRuntime::op_state_from(scope);
    if let Some(signal) = op_state.borrow().try_borrow::<NavSignal>() {
        signal.raise();
    }
}

/// Whether a document comes from `url`, unlike from `javascript:void(0)`, `mailto:…`
/// or the address of an application.
fn leads_to_document(url: &str) -> bool {
    match Url::parse(url) {
        Ok(url) => matches!(url.scheme(), "http" | "https" | "about" | "blob"),
        // It is a part of the address of the page.
        Err(_) => true,
    }
}

fn is_in_frame(scope: &mut v8::PinScope<'_, '_>) -> bool {
    let window = scope.get_current_context().global(scope);
    get_private(scope, window, PRIV_WIN_PARENT).is_some_and(|parent| parent.is_object())
}

fn go_to_fragment(scope: &mut v8::PinScope<'_, '_>, here: &str, url: &Url, is_replace: bool) {
    let Some(history) = get_or_create_history_state(scope) else {
        return;
    };
    let previous = snapshot_current_entry(scope);
    let is_replace = is_replace || here == url.as_str();
    set_href(scope, url);
    put_entry(
        scope,
        &history,
        HistoryEntry::new(url.to_string()),
        is_replace,
    );
    let kind = if is_replace { "replace" } else { "push" };
    notify_entry_change(scope, Some(kind), previous);
    tell(scope, here, url.as_str());
}

/// Go to the entry `index` of the history, if there is one.
pub(super) fn traverse(scope: &mut v8::PinScope<'_, '_>, index: usize) {
    let Some(history) = get_or_create_history_state(scope) else {
        return;
    };
    let previous = snapshot_current_entry(scope);
    let url = {
        let history = &mut *history.borrow_mut();
        let Some(entry) = history.entries.get(index) else {
            return;
        };
        history
            .heading_for
            .take_if(|heading_for| *heading_for == entry.nav_key);
        history.index = index;
        entry.url.clone()
    };
    let here = current_href(scope);
    if let Ok(url) = Url::parse(&url) {
        set_href(scope, &url);
    }
    notify_entry_change(scope, Some("traverse"), previous);
    tell(scope, &here, &url);
}

/// Go `delta` entries on in the history, or back, after the scripts that run now.
/// The entry is the one that is there now, whatever they still add. Two calls go
/// one after the other, unless the second leads back to where the page is.
pub(super) fn traverse_later(scope: &mut v8::PinScope<'_, '_>, delta: i32) {
    fn run(
        scope: &mut v8::PinScope<'_, '_>,
        args: v8::FunctionCallbackArguments<'_>,
        _rv: v8::ReturnValue,
    ) {
        let nav_key = args.data().to_rust_string_lossy(scope);
        let history = get_or_create_history_state(scope);
        let index = history.and_then(|history| history.borrow().index_of(&nav_key));
        if let Some(index) = index {
            traverse(scope, index);
        }
    }
    let Some(history) = get_or_create_history_state(scope) else {
        return;
    };
    let nav_key = {
        let history = &mut *history.borrow_mut();
        let heading_for = history.heading_for.as_deref();
        let from = heading_for.and_then(|nav_key| history.index_of(nav_key));
        let index = from
            .unwrap_or(history.index)
            .checked_add_signed(delta as isize)
            .filter(|&index| index != history.index);
        let Some(entry) = index.and_then(|index| history.entries.get(index)) else {
            return;
        };
        history.heading_for = Some(entry.nav_key.clone());
        entry.nav_key.clone()
    };
    let data = v8_str(scope, &nav_key).map(Into::into);
    if let Some(task) = data.and_then(|data| v8::Function::builder(run).data(data).build(scope)) {
        schedule_macrotask(scope, task);
    }
}

/// Tell the page that its address was `old` and is `new` now.
fn tell(scope: &mut v8::PinScope<'_, '_>, old: &str, new: &str) {
    fn run(
        scope: &mut v8::PinScope<'_, '_>,
        args: v8::FunctionCallbackArguments<'_>,
        _rv: v8::ReturnValue,
    ) {
        if let Ok(event) = v8::Local::<v8::Object>::try_from(args.data()) {
            fire(scope, event);
        }
    }

    let state = state_of_current_entry(scope);
    if let Some(event) = new_pop_state_event(scope, state) {
        fire(scope, event);
    }
    let (Ok(old_url), Ok(new_url)) = (Url::parse(old), Url::parse(new)) else {
        return;
    };
    let is_other_fragment = old_url[..Position::AfterQuery] == new_url[..Position::AfterQuery]
        && old_url.fragment() != new_url.fragment();
    if is_other_fragment
        && let Some(event) = new_hash_change_event(scope, old, new)
        && let Some(task) = v8::Function::builder(run).data(event.into()).build(scope)
    {
        schedule_macrotask(scope, task);
    }
}

fn fire(scope: &mut v8::PinScope<'_, '_>, event: v8::Local<'_, v8::Object>) {
    let window = scope.get_current_context().global(scope);
    events::fire(scope, window, event);
}
