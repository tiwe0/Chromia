//! V8 keeps one read-only heap for all isolates of a process. The first
//! isolate brings it along from its snapshot, and it stays as long as any
//! isolate lives. All of them therefore have to come from the same snapshot,
//! or an object in one refers to nothing, or to something else, in the heap
//! that another one brought.

use std::sync::mpsc;
use std::thread;

use chromia::dom::Dom;
use chromia::js_runtime::BrowserJsRuntime;
use chromia::js_runtime::runtime::create_worker_runtime;

fn on_large_stack<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> thread::JoinHandle<T> {
    thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(f)
        .unwrap()
}

fn open_and_close_a_page() {
    let page = on_large_stack(|| {
        BrowserJsRuntime::new(Dom::new())
            .execute_script("[1, 2].map((n) => n * 2).join()", None)
            .unwrap()
    });
    assert_eq!(page.join().unwrap(), "2,4");
}

/// The page that started the worker is gone, and the next page opens while the
/// worker is still running. This used to abort the process.
#[test]
fn a_page_opens_while_only_a_worker_is_alive() {
    open_and_close_a_page();

    let (started, worker_started) = mpsc::channel();
    let (finish, worker_may_finish) = mpsc::channel::<()>();
    let worker = on_large_stack(move || {
        let mut worker = create_worker_runtime(None, true);
        started.send(()).unwrap();
        worker_may_finish.recv().unwrap();
        worker
            .execute_script("<anonymous>", "if (typeof self !== 'object') throw 1")
            .unwrap();
    });
    worker_started.recv().unwrap();

    open_and_close_a_page();

    finish.send(()).unwrap();
    worker.join().unwrap();
}
