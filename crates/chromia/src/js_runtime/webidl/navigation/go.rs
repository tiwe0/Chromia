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
use crate::js_runtime::internal_state::{PendingNavigation, set_pending_navigation};
use crate::js_runtime::webidl::builder::get_private;
use crate::js_runtime::webidl::events::{dispatch_event_on, mark_event_trusted};
use crate::js_runtime::webidl::events_ui::{new_hash_change_event, new_pop_state_event};
use crate::js_runtime::webidl::timers::schedule_macrotask;
use crate::js_runtime::webidl::window_env::PRIV_WIN_PARENT;

/// Go to `url` as `location.assign()` does, or as `location.replace()` if `kind`
/// says so. The document stays if `url` leads to a part of it.
pub(crate) fn go_to(scope: &mut v8::PinScope<'_, '_>, url: &Url, kind: &str) {
    let here = current_href(scope);
    let stays = url.fragment().is_some()
        && Url::parse(&here)
            .is_ok_and(|here| here[..Position::AfterQuery] == url[..Position::AfterQuery]);
    if stays {
        go_to_fragment(scope, &here, url, kind == "replace");
    } else {
        leave(scope, PendingNavigation::assign(url.as_str(), kind));
    }
}

/// Ask for another document. Until it is there, this one and its address stay.
pub(crate) fn leave(scope: &mut v8::PinScope<'_, '_>, navigation: PendingNavigation) {
    let window = scope.get_current_context().global(scope);
    if get_private(scope, window, PRIV_WIN_PARENT).is_some_and(|parent| parent.is_object()) {
        tracing::debug!(url = %navigation.url, "a frame cannot load another document yet");
        return;
    }
    set_pending_navigation(scope, navigation);
    let op_state = JsRuntime::op_state_from(scope);
    if let Some(signal) = op_state.borrow().try_borrow::<NavSignal>() {
        signal.raise();
    }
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

/// Go `delta` entries on in the history, or back. Those after the last and
/// before the first are not there.
pub(super) fn traverse(scope: &mut v8::PinScope<'_, '_>, delta: i64) {
    let Some(history) = get_or_create_history_state(scope) else {
        return;
    };
    let previous = snapshot_current_entry(scope);
    let url = {
        let mut history = history.borrow_mut();
        let index = usize::try_from(history.index as i64 + delta).ok();
        let Some((index, url)) =
            index.and_then(|index| Some((index, history.entries.get(index)?.url.clone())))
        else {
            return;
        };
        history.index = index;
        url
    };
    let here = current_href(scope);
    if let Ok(url) = Url::parse(&url) {
        set_href(scope, &url);
    }
    notify_entry_change(scope, Some("traverse"), previous);
    tell(scope, &here, &url);
}

/// Like [`traverse`], but after the scripts that run now.
pub(super) fn traverse_later(scope: &mut v8::PinScope<'_, '_>, delta: i32) {
    fn run(
        scope: &mut v8::PinScope<'_, '_>,
        args: v8::FunctionCallbackArguments<'_>,
        _rv: v8::ReturnValue,
    ) {
        let delta = args.data().integer_value(scope).unwrap_or(0);
        traverse(scope, delta);
    }
    let data = v8::Integer::new(scope, delta).into();
    let task = v8::Function::builder(run).data(data).build(scope);
    if !task.is_some_and(|task| schedule_macrotask(scope, task)) {
        traverse(scope, i64::from(delta));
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
    if is_other_fragment && let Some(event) = new_hash_change_event(scope, old, new) {
        let task = v8::Function::builder(run).data(event.into()).build(scope);
        if !task.is_some_and(|task| schedule_macrotask(scope, task)) {
            fire(scope, event);
        }
    }
}

fn fire(scope: &mut v8::PinScope<'_, '_>, event: v8::Local<'_, v8::Object>) {
    mark_event_trusted(scope, event.into());
    let window = scope.get_current_context().global(scope);
    dispatch_event_on(scope, window, event);
}
