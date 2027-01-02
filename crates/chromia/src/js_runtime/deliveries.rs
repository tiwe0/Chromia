//! What reaches the scripts from outside: the messages of their workers and
//! connections, the answers to their requests, and the scripts and style sheets that
//! they load. Each one is a task of its own, like the callback of a timer. So one
//! whose listener is ended, because it takes too long, does not hold up those after
//! it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::pending;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Waker};
use std::time::Duration;

use deno_core::{JsRuntime, OpState, V8TaskSpawner, unsync, v8};
use tokio::runtime::Handle;
use tokio::sync::{Notify, Semaphore, watch};

use super::busy::Busy;
use super::internal_state::keep_long_timers_refed;
use super::webidl::dom::wrapper::document_of_window;
use super::webidl::timers::Cause;

/// How long a page that loads waits for what a worker or connection has to say,
/// from its start on.
pub(crate) const PATIENCE: Duration = Duration::from_millis(250);

/// How many messages of one sender may wait for the scripts. The others stay
/// where they are.
const MAX_WAITING: usize = 32;

/// The windows that get messages, by the number of their document. What sends
/// them ends when its window is no longer in here.
#[derive(Default)]
struct Windows(HashMap<u32, watch::Sender<()>>);

/// What the page does with each message.
type Receive<T> = Rc<dyn Fn(&mut v8::PinScope, T)>;

/// Where the messages of one worker or connection go.
pub(crate) struct Recipient<T> {
    tasks: V8TaskSpawner,
    waiting: Rc<Waiting>,
    cause: Rc<Cause>,
    /// Fails once the window is gone.
    window: watch::Receiver<()>,
    context: Rc<v8::Global<v8::Context>>,
    receive: Receive<T>,
    room: Arc<Semaphore>,
}

impl<T: 'static> Recipient<T> {
    /// Hand over `message`, as soon as not too many are waiting.
    pub(crate) async fn give(&self, message: T) {
        let place = Arc::clone(&self.room).acquire_owned().await;
        let (window, context, receive, cause) = (
            self.window.clone(),
            Rc::clone(&self.context),
            Rc::clone(&self.receive),
            Rc::clone(&self.cause),
        );
        let is_awaited = self.waiting.goes_on();
        self.tasks.spawn(move |scope| {
            let _place = place;
            if window.has_changed().is_err() {
                return;
            }
            cause.go_on(scope, |scope| {
                {
                    let context = v8::Local::new(scope, &*context);
                    let scope = &mut v8::ContextScope::new(scope, context);
                    v8::tc_scope!(let scope, scope);
                    receive(scope, message);
                }
                scope.perform_microtask_checkpoint();
            });
            if is_awaited {
                cause.looks.wait_for_next(scope);
            }
        });
    }
}

/// Something that is on its way to the page. It goes on when this is dropped.
pub(crate) struct Delivery(Rc<Notify>);

impl Delivery {
    /// The page does not want it any more. What it has got already it still hears
    /// of.
    pub(crate) fn end(&self) {
        self.0.notify_one();
    }
}

/// Keeps the event loop from being idle.
struct Waiting {
    busy: RefCell<Option<Busy>>,
    tasks: V8TaskSpawner,
}

impl Waiting {
    fn goes_on(&self) -> bool {
        self.busy.borrow().is_some()
    }

    fn end(&self) {
        if self.busy.take().is_some() {
            // The event loop looks again only if something happens.
            self.tasks.spawn(|_| ());
        }
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.end();
    }
}

/// Give the window of `scope` what `send` brings, until that returns or the window
/// is gone. Then `send` is dropped. `receive` runs for each message, in a task of
/// its own. A page that loads waits for this, but only for as long as its
/// `patience`. If something comes until then, its timers get the chance to see it,
/// see [`Looks`](super::webidl::timers::Looks).
pub(crate) fn deliver<T: 'static>(
    scope: &mut v8::PinScope,
    patience: Duration,
    send: impl AsyncFnOnce(Recipient<T>) + 'static,
    receive: impl Fn(&mut v8::PinScope, T) + 'static,
) -> Delivery {
    let (delivery, start) = prepare(scope, patience, send, receive);
    let tasks = tasks_of(scope);
    match Handle::try_current() {
        // What is sent first goes out while the script still runs.
        Ok(_) => start(tasks),
        // There is a Tokio runtime at the latest when the event loop runs. Until
        // then this lies in the queue of the tasks, which it must not keep alive.
        Err(_) => tasks.spawn(move |scope| start(tasks_of(scope))),
    }
    delivery
}

/// The same, but `send` begins after the scripts that run now, and after the imports
/// that they have begun.
pub(crate) fn deliver_later<T: 'static>(
    scope: &mut v8::PinScope,
    patience: Duration,
    send: impl AsyncFnOnce(Recipient<T>) + 'static,
    receive: impl Fn(&mut v8::PinScope, T) + 'static,
) -> Delivery {
    let (delivery, start) = prepare(scope, patience, send, receive);
    tasks_of(scope).spawn(move |scope| start(tasks_of(scope)));
    delivery
}

/// The delivery for [`deliver`], and what starts it.
fn prepare<T: 'static, S, R>(
    scope: &mut v8::PinScope,
    patience: Duration,
    send: S,
    receive: R,
) -> (Delivery, impl FnOnce(V8TaskSpawner) + use<T, S, R>)
where
    S: AsyncFnOnce(Recipient<T>) + 'static,
    R: Fn(&mut v8::PinScope, T) + 'static,
{
    let document = document_of_window(scope);
    let is_patient = keep_long_timers_refed(scope);
    let context = scope.get_current_context();
    let context = Rc::new(v8::Global::new(scope, context));
    let receive = Rc::new(receive);
    let cause = Rc::new(Cause::of(scope));
    let end = Rc::new(Notify::new());
    let ended = Rc::clone(&end);

    let (busy, mut window) = {
        let state = JsRuntime::op_state_from(scope);
        let mut state = state.borrow_mut();
        let busy = RefCell::new(Some(Busy::new(&mut state)));
        if !state.has::<Windows>() {
            state.put(Windows::default());
        }
        let windows = &mut state.borrow_mut::<Windows>().0;
        let window = windows.entry(document);
        let window = window.or_insert_with(|| watch::channel(()).0);
        (busy, window.subscribe())
    };

    let start = move |tasks: V8TaskSpawner| {
        let waiting = Rc::new(Waiting {
            busy,
            tasks: tasks.clone(),
        });
        let recipient = Recipient {
            tasks,
            waiting: Rc::clone(&waiting),
            cause,
            window: window.clone(),
            context,
            receive,
            room: Arc::new(Semaphore::new(MAX_WAITING)),
        };
        let mut work = Box::pin(async move {
            let lose_patience = async {
                if !is_patient {
                    tokio::time::sleep(patience).await;
                    waiting.end();
                }
                pending().await
            };
            tokio::select! {
                biased;
                _ = window.changed() => {}
                () = ended.notified() => {}
                () = lose_patience => {}
                () = send(recipient) => {}
            }
        });
        let nobody = &mut Context::from_waker(Waker::noop());
        if work.as_mut().poll(nobody).is_pending() {
            unsync::spawn(work);
        }
    };
    (Delivery(end), start)
}

/// The queue of what runs after the scripts that run now.
pub(crate) fn tasks_of(scope: &v8::PinScope) -> V8TaskSpawner {
    let state = JsRuntime::op_state_from(scope);
    let state = state.borrow();
    state.borrow::<V8TaskSpawner>().clone()
}

/// How many workers, connections and resources may still send something.
pub(crate) fn under_way(state: &OpState) -> usize {
    let windows = state.try_borrow::<Windows>();
    windows.map_or(0, |windows| {
        windows.0.values().map(watch::Sender::receiver_count).sum()
    })
}

/// End everything that sends to the window of `scope`.
pub(crate) fn end_those_of(scope: &mut v8::PinScope) {
    let document = document_of_window(scope);
    let state = JsRuntime::op_state_from(scope);
    if let Some(windows) = state.borrow_mut().try_borrow_mut::<Windows>() {
        windows.0.remove(&document);
    }
}

/// End everything that sends to a page that is over, for a runtime that goes on
/// with another one.
pub(crate) fn end_all(state: &mut OpState) {
    state.try_take::<Windows>();
}
