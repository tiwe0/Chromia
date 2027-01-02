//! How far the document in the page is, the one that came with it or one that
//! `document.close()` has completed, and what it still waits for.
//!
//! It waits for each script and each style sheet, but for none of them longer than
//! [`PATIENCE`], and not for ever if they bring each other, see [`load_by`]. So an
//! application that begins in `load` does begin if a part of its page never comes.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use deno_core::v8;

use super::{SpaLoaderState, modules, ordered_queue};
use crate::js_runtime::extensions::fetch_ext::LONG_POLL_EXEMPT_AGE;
use crate::js_runtime::webidl::dom::arena_ops::with_dom;
use crate::js_runtime::webidl::dom::document::lifecycle::{self, Progress};
use crate::js_runtime::webidl::dom::node_mutations;
use crate::js_runtime::webidl::store::WebIdlStore;
use crate::js_runtime::webidl::timers::{self, Alarm, Looks};
use crate::v8_deadline;

/// How long a document waits for one script or style sheet.
const PATIENCE: Duration = LONG_POLL_EXEMPT_AGE;

/// How long it waits for all of them, unless [`load_by`] says something else.
const PATIENCE_IN_ALL: Duration = Duration::from_secs(30);

/// Who hears how far a document is.
type Tell = fn(&mut v8::PinScope, Progress);

/// A document that is not loaded yet.
struct Loading {
    tell: Tell,
    is_parsed: bool,
    /// Whether a client has written it. Otherwise it came with the page.
    is_written: bool,
}

/// What a document waits for.
struct Missing {
    since: Instant,
    looks: Looks,
}

/// How far the document in the page is.
#[derive(Default)]
pub(super) struct Loader {
    /// `None` before its scripts have run, and after everybody has heard that it
    /// is loaded.
    loading: Option<Loading>,
    missing: BTreeMap<u64, Missing>,
    last: u64,
    /// When it counts as loaded at the latest.
    latest: Option<Instant>,
    /// When it looks for what has been missing for too long.
    alarm: Option<(Instant, Alarm)>,
}

impl Loader {
    /// Whether everything is there that the document waits for, but nobody has heard
    /// of it yet.
    fn is_complete(&self) -> bool {
        let loading = self.loading.as_ref();
        loading.is_some_and(|loading| loading.is_parsed) && self.missing.is_empty()
    }

    /// When the document does not wait any longer for the first thing that is
    /// missing.
    fn next_alarm(&self) -> Option<Instant> {
        let (_, first) = self.missing.first_key_value()?;
        let patience = first.since + PATIENCE;
        Some(self.latest.map_or(patience, |latest| latest.min(patience)))
    }

    /// Do not wait any more for what has been missing for too long at `now`.
    fn give_up(&mut self, now: Instant) {
        if self.latest.is_some_and(|latest| latest <= now) {
            self.missing.clear();
        } else {
            self.missing
                .retain(|_, missing| missing.since + PATIENCE > now);
        }
    }
}

/// Something that a document waits for.
#[derive(Clone, Copy)]
pub(super) struct Wait(u64);

/// Look at the progress of the document, or change it.
fn with_loader<T>(scope: &mut v8::PinScope, look: impl FnOnce(&mut Loader) -> T) -> Option<T> {
    let state = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default)?;
    Some(look(&mut state.borrow_mut().loader))
}

/// The document of the page is complete: start what is in it, and `tell` how far
/// it is. This does not wait for anything. Without modules and without scripts
/// from elsewhere the document is loaded when it returns.
pub(crate) fn start(scope: &mut v8::PinScope, tell: Tell) {
    begin(scope, tell, true);
    if let Some(document) = modules::document_of(scope) {
        with_dom(scope, |dom| document.has_new_content(dom));
    }
    node_mutations::start_page(scope);
    ordered_queue::after_scripts(scope, has_parsed);
}

/// The scripts in the document that came with the page have run. It is loaded as
/// soon as those are there that they have added.
pub(crate) fn scripts_have_run(scope: &mut v8::PinScope) {
    begin(scope, lifecycle::tell, false);
    ordered_queue::after_scripts(scope, has_parsed);
}

fn begin(scope: &mut v8::PinScope, tell: Tell, is_written: bool) {
    with_loader(scope, |loader| {
        loader.loading = Some(Loading {
            tell,
            is_parsed: false,
            is_written,
        });
        let latest = Instant::now() + PATIENCE_IN_ALL;
        loader.latest.get_or_insert(latest);
    });
}

/// The document in the page counts as loaded at `latest`, whatever is missing then.
pub(crate) fn load_by(scope: &mut v8::PinScope, latest: Instant) {
    with_loader(scope, |loader| loader.latest = Some(latest));
    set_alarm(scope);
}

/// Another document comes: what the one in the page still waits for does not
/// matter any more.
pub(crate) fn forget(scope: &mut v8::PinScope) {
    if let Some(state) = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope) {
        let mut state = state.borrow_mut();
        state.document += 1;
        state.loader.missing.clear();
        state.loader.loading = None;
        state.loader.latest = None;
    }
    set_alarm(scope);
    ordered_queue::forget_document(scope);
}

/// Whether the page shows a document whose scripts have not all run.
pub(crate) fn is_parsing(scope: &v8::PinScope) -> bool {
    let state = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope);
    state.is_some_and(|state| {
        let state = state.borrow();
        let loading = state.loader.loading.as_ref();
        loading.is_some_and(|loading| !loading.is_parsed)
    })
}

/// Whether the page shows a document that is not loaded yet.
pub(crate) fn is_loading(scope: &v8::PinScope) -> bool {
    WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope)
        .is_some_and(|state| state.borrow().loader.loading.is_some())
}

/// For how many scripts and style sheets the page waits.
pub(crate) fn missing(scope: &v8::PinScope) -> usize {
    WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope)
        .map_or(0, |state| state.borrow().loader.missing.len())
}

/// The document waits for one thing more, until [`has_come`] or for as long as its
/// patience lasts.
pub(super) fn wait(scope: &mut v8::PinScope) -> Wait {
    let missing = Missing {
        since: Instant::now(),
        looks: Looks::of(scope),
    };
    let number = with_loader(scope, |loader| {
        loader.last += 1;
        loader.missing.insert(loader.last, missing);
        loader.last
    });
    set_alarm(scope);
    Wait(number.unwrap_or_default())
}

/// What a document has waited for is there, or will not come.
pub(super) fn has_come(scope: &mut v8::PinScope, wait: Wait) {
    let found = with_loader(scope, |loader| {
        let found = loader.missing.remove(&wait.0)?;
        Some((found.looks, loader.is_complete()))
    });
    let Some((looks, is_complete)) = found.flatten() else {
        return;
    };
    set_alarm(scope);
    looks.wait_for_next(scope);
    if is_complete {
        look_later(scope);
    }
}

/// See to it that the document looks again when it must not wait any longer. An
/// alarm that rings too early does no harm, so there is a new one only if it would
/// ring too late.
fn set_alarm(scope: &mut v8::PinScope) {
    let alarm = with_loader(scope, |loader| {
        let next = loader.next_alarm();
        let is_right = match (&loader.alarm, next) {
            (Some((time, _)), Some(next)) => *time <= next,
            (alarm, next) => alarm.is_none() && next.is_none(),
        };
        (!is_right).then(|| (loader.alarm.take(), next))
    });
    let Some((old, next)) = alarm.flatten() else {
        return;
    };
    if let Some((_, old)) = old {
        timers::cancel(scope, old);
    }
    if let Some(time) = next
        && let Some(alarm) = timers::act_at(scope, time, take_stock)
    {
        with_loader(scope, |loader| loader.alarm = Some((time, alarm)));
    }
}

/// The alarm rings: what has been missing for too long does not count any more.
fn take_stock(scope: &mut v8::PinScope) {
    with_loader(scope, |loader| {
        loader.alarm = None;
        loader.give_up(Instant::now());
    });
    set_alarm(scope);
    look(scope);
}

/// Look again when everything has happened that is due now. Whoever has just heard
/// of a script may put the next one into the page, also in a promise or a timer.
fn look_later(scope: &mut v8::PinScope) {
    timers::act_at(scope, Instant::now(), look);
}

/// Tell that the document is loaded, if everything is there.
fn look(scope: &mut v8::PinScope) {
    if with_loader(scope, |loader| loader.is_complete()) != Some(true) {
        return;
    }
    if v8_deadline::must_stop() {
        // The watchdog ends everybody who would hear of it now.
        look_later(scope);
    } else {
        wait_no_longer(scope);
    }
}

/// The document counts as loaded, and nobody waits any more for what is still
/// missing. Returns `false` if it did so before, or if its scripts have not all run.
pub(crate) fn wait_no_longer(scope: &mut v8::PinScope) -> bool {
    let loading = with_loader(scope, |loader| {
        let loading = loader.loading.take_if(|loading| loading.is_parsed)?;
        loader.latest = None;
        loader.missing.clear();
        Some(loading)
    });
    let Some(Loading { tell, .. }) = loading.flatten() else {
        return false;
    };
    set_alarm(scope);
    tell(scope, Progress::Loaded);
    true
}

fn has_parsed(scope: &mut v8::PinScope) {
    let loading = with_loader(scope, |loader| {
        let loading = loader.loading.as_mut()?;
        loading.is_parsed = true;
        Some((loading.tell, loading.is_written))
    });
    let Some((tell, is_written)) = loading.flatten() else {
        return;
    };
    tell(scope, Progress::Parsed);
    // What a listener adds after its first `await` counts as well. In a document
    // that a client has written, a script still runs, and Chrome does not wait
    // for that either.
    if !is_written && !v8_deadline::must_stop() {
        scope.perform_microtask_checkpoint();
    }
    look(scope);
}
