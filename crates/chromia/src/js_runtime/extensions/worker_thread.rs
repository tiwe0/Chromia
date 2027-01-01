//! The thread of a worker. It runs the script of the worker, then whatever its
//! messages, timers and requests bring, and sleeps in between.

use std::future::poll_fn;
use std::sync::{Arc, OnceLock};
use std::task::Poll;
use std::time::Duration;

use deno_core::error::CoreError;
use deno_core::{JsRuntime, PollEventLoopOptions, v8};
use tokio::sync::mpsc::UnboundedReceiver;

use super::worker_ext::{drain_owned_workers, is_closing};
use crate::js_runtime::heap::Heap;
use crate::js_runtime::runtime::create_worker_runtime;
use crate::js_runtime::{script_cache, webidl};
use crate::net::HttpClient;
use crate::stealth::StealthProfile;
use crate::v8_deadline::V8DeadlineWatcher;

/// How long a worker has nothing to do until its garbage is collected.
const PATIENCE: Duration = Duration::from_secs(2);

/// Ends the scripts of a worker from another thread.
#[derive(Default)]
pub(super) struct Scripts {
    isolate: OnceLock<v8::IsolateHandle>,
    ended: OnceLock<V8DeadlineWatcher>,
}

impl Scripts {
    /// Ends the script that runs now and those after it. The channel for the
    /// messages to the worker must be closed before, for a worker that has no
    /// isolate yet looks at it.
    pub(super) fn end(&self) {
        if let Some(isolate) = self.isolate.get() {
            self.ended
                .get_or_init(|| V8DeadlineWatcher::new(isolate.clone(), Duration::ZERO));
        }
    }
}

/// What a worker is made of.
pub(super) struct NewWorker {
    pub(super) id: u32,
    pub(super) name: String,
    pub(super) script: String,
    pub(super) is_module: bool,
    pub(super) is_shared: bool,
    pub(super) is_secure_context: bool,
    pub(super) profile: Option<StealthProfile>,
    /// The client of the page, whose cookies and identity the worker shares.
    pub(super) client: Option<HttpClient>,
    /// Closed when the worker shall end.
    pub(super) messages: UnboundedReceiver<String>,
    pub(super) scripts: Arc<Scripts>,
}

impl NewWorker {
    pub(super) fn run(self) {
        // Connections belong to the Tokio runtime of a thread.
        let client = (self.client.as_ref())
            .and_then(|client| client.clone_with_fresh_pool().ok())
            .or_else(|| HttpClient::new(self.profile.as_ref()?).ok());
        if let Some(client) = client {
            super::fetch_ext::set_fetch_client(client);
        }

        match crate::event_loop::runtime_of_thread() {
            Ok(runtime) => {
                tokio::task::LocalSet::new().block_on(&runtime, self.live());
            }
            Err(error) => {
                tracing::error!(worker_id = self.id, %error, "worker tokio build error");
            }
        }
    }

    async fn live(mut self) {
        let mut runtime = create_worker_runtime(self.profile.take(), self.is_secure_context);
        let heap = Heap::of(&mut runtime);
        let mut worker = Worker {
            id: self.id,
            has_failed: false,
            heap,
            runtime,
        };
        let isolate = worker.runtime.v8_isolate().thread_safe_handle();
        let _ = self.scripts.isolate.set(isolate);

        worker.with_scope(|scope| {
            webidl::workers::install_worker_realm(scope, &self.name, self.is_shared);
        });
        if !self.messages.is_closed() {
            let script = std::mem::take(&mut self.script);
            if self.is_module {
                worker.run_module(script).await;
            } else {
                worker.run_script(&script);
            }
        }
        if self.is_shared {
            worker.with_scope(webidl::workers::dispatch_shared_worker_connect);
        }
        worker.serve(&mut self.messages).await;

        drain_owned_workers(&mut worker.runtime.op_state().borrow_mut());
    }
}

struct Worker {
    id: u32,
    /// Whether an error has been logged already.
    has_failed: bool,
    heap: Heap,
    runtime: JsRuntime,
}

impl Drop for Worker {
    fn drop(&mut self) {
        webidl::dispose_isolate_weak_slots(self.runtime.v8_isolate());
    }
}

impl Worker {
    fn with_scope<T>(&mut self, run: impl FnOnce(&mut v8::PinScope) -> T) -> T {
        let context = self.runtime.main_context();
        v8::scope_with_context!(scope, self.runtime.v8_isolate(), context);
        run(scope)
    }

    fn run_script(&mut self, script: &str) {
        let error = self.with_scope(|scope| {
            v8::tc_scope!(let scope, scope);
            let compiled = script_cache::compile(scope, script, None);
            if compiled.and_then(|script| script.run(scope)).is_some() {
                return None;
            }
            let error = scope.exception().unwrap_or_else(|| v8::null(scope).into());
            Some(error.to_rust_string_lossy(scope))
        });
        if let Some(error) = error {
            self.note_error(&error);
        }
    }

    async fn run_module(&mut self, script: String) {
        let address = format!("worker-oxide://{}/main.mjs", self.id);
        let address = deno_core::ModuleSpecifier::parse(&address).expect("a valid address");
        let module = self.runtime.load_main_es_module_from_code(&address, script);
        let result = match module.await {
            Ok(module) => self.runtime.mod_evaluate(module).await,
            Err(error) => Err(error),
        };
        // The worker goes on, as its module may already listen to messages.
        if let Err(error) = result {
            self.note_error(&error.to_string());
        }
    }

    /// Run what comes, until the worker is closed from inside or outside, or
    /// has used up its memory.
    async fn serve(&mut self, messages: &mut UnboundedReceiver<String>) {
        let mut is_clean = false;
        while !messages.is_closed() && !is_closing() {
            if let Some(reason) = self.heap.error() {
                tracing::warn!(worker_id = self.id, %reason, "worker ended");
                return;
            }
            tokio::select! {
                message = messages.recv() => {
                    let Some(message) = message else { return };
                    self.receive(&message);
                    is_clean = false;
                }
                error = self.run_until_error() => {
                    if let Some(error) = error {
                        self.note_error(&error.to_string());
                    }
                }
                () = tokio::time::sleep(PATIENCE), if !is_clean => {
                    self.heap.clean_up(self.runtime.v8_isolate());
                    is_clean = true;
                }
            }
        }
    }

    fn receive(&mut self, message: &str) {
        self.with_scope(|scope| {
            webidl::workers::receive(scope, message);
            scope.perform_microtask_checkpoint();
        });
    }

    /// Run timers and everything else but messages until a script fails, or
    /// until the worker closes itself: then the result is `None`.
    async fn run_until_error(&mut self) -> Option<CoreError> {
        poll_fn(|cx| {
            let options = PollEventLoopOptions::default();
            match self.runtime.poll_event_loop(cx, options) {
                Poll::Ready(Err(error)) => return Poll::Ready(Some(error)),
                Poll::Ready(Ok(())) => self.with_scope(script_cache::keep_new_code),
                Poll::Pending => {}
            }
            if is_closing() {
                return Poll::Ready(None);
            }
            // What is left, such as an interval, wakes this task.
            Poll::Pending
        })
        .await
    }

    fn note_error(&mut self, error: &str) {
        if std::mem::replace(&mut self.has_failed, true) {
            tracing::debug!(worker_id = self.id, %error, "Uncaught error in a worker");
        } else {
            tracing::warn!(worker_id = self.id, %error, "Uncaught error in a worker");
        }
    }
}
