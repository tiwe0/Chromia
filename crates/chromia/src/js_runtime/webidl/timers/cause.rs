//! What leads to what: a page asks for something, hears of it in another task, or
//! looks for it from time to time.

use std::cell::Cell;
use std::time::{Duration, Instant};

use deno_core::{JsRuntime, v8};

use super::TimerRegistry;
use super::tasks::Chain;
use crate::js_runtime::busy::Busy;
use crate::js_runtime::webidl::store::WebIdlStore;

/// What a page has asked for, such as the answer to a request. It goes on with the
/// chain of timers that has led there, as if it had come at once.
pub(crate) struct Cause {
    /// How old the chain was when the page asked.
    age: Duration,
    /// When it began, as seen from the first answer.
    began: Cell<Option<Instant>>,
    pub(crate) looks: Looks,
}

impl Cause {
    /// The task that runs now.
    pub(crate) fn of(scope: &v8::PinScope) -> Self {
        let chain = running_chain(scope);
        Self {
            age: chain.map_or(Duration::ZERO, |chain| chain.began.elapsed()),
            began: Cell::new(None),
            looks: Looks::of(scope),
        }
    }

    /// Do `work`, to which this has led.
    pub(crate) fn go_on(&self, scope: &mut v8::PinScope, work: impl FnOnce(&mut v8::PinScope)) {
        let began = self
            .began
            .get()
            .unwrap_or_else(|| Instant::now() - self.age);
        self.began.set(Some(began));
        let set_chain = |scope: &mut v8::PinScope, chain| {
            if let Some(registry) = TimerRegistry::of(scope) {
                registry.borrow_mut().chain = chain;
            }
        };
        let looks = self.looks;
        set_chain(
            scope,
            Some(Chain {
                looks,
                ..Chain::new(began)
            }),
        );
        work(scope);
        set_chain(scope, None);
    }
}

/// How many more times in a row the event loop goes on for scripts that look from
/// time to time whether something has come.
///
/// A page may look for a library, add another one then, and look for that as well. But
/// one that asks a server whenever it looks does not keep itself from being loaded.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Looks(u8);

impl Looks {
    pub(super) const ALL: Self = Self(2);
    /// Nobody has waited for the task.
    pub(super) const NONE: Self = Self(0);

    /// Those for what the task that runs now asks for.
    pub(crate) fn of(scope: &v8::PinScope) -> Self {
        running_chain(scope).map_or(Self::ALL, |chain| chain.looks)
    }

    /// Something has come that the page has waited for. Scripts that look for it get
    /// the chance to see it: the event loop goes on for what is due soon, also if it
    /// would not count any more, see [`super::is_busy`].
    pub(crate) fn wait_for_next(self, scope: &mut v8::PinScope) {
        const SOON: Duration = Duration::from_millis(250);
        let Some(left) = self.0.checked_sub(1) else {
            return;
        };
        let Some(registry) = WebIdlStore::try_clone_module_rc::<TimerRegistry>(scope) else {
            return;
        };
        let state = JsRuntime::op_state_from(scope);
        let mut state = state.borrow_mut();
        let clock = &mut registry.borrow_mut().clock;
        let busy = || Busy::new(&mut state);
        clock.wait_for_those_until(Instant::now() + SOON, Self(left), busy);
    }
}

fn running_chain(scope: &v8::PinScope) -> Option<Chain> {
    let registry = WebIdlStore::try_clone_module_rc::<TimerRegistry>(scope)?;
    registry.borrow().chain
}
