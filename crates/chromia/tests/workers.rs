//! Workers that are modules, and when workers end.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use chromia::stealth::presets::chrome_160_macos;
use chromia::{Page, WaitForOptions};
use serde_json::{Value, json};

/// Starts a worker that asks for `/alive` as long as it lives.
const START_WORKER: &str = "<script>
    const code = `setInterval(() => fetch('${location.origin}/alive'), 20)`;
    new Worker(URL.createObjectURL(new Blob([code])));
</script>";

/// How often a worker that `page` starts asks for `/alive` while the page is
/// open, and after that.
async fn times_alive(page: &'static str, is_loaded: bool) -> (usize, usize) {
    let asked = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&asked);
    let server = common::serve(move |path| {
        match path {
            "/alive" => _ = count.fetch_add(1, Ordering::Relaxed),
            "/worker" => return START_WORKER.into(),
            "/slow.js" => std::thread::sleep(Duration::from_secs(20)),
            _ => return page.into(),
        }
        String::new()
    });
    let load = Page::navigate(&server, chrome_160_macos(), 1);
    let loaded = tokio::time::timeout(Duration::from_secs(2), load).await;
    assert_eq!(loaded.is_ok(), is_loaded);
    drop(loaded);
    let while_open = asked.load(Ordering::Relaxed);

    // Requests that are on their way still come.
    tokio::time::sleep(Duration::from_millis(300)).await;
    asked.store(0, Ordering::Relaxed);
    tokio::time::sleep(Duration::from_millis(500)).await;
    (while_open, asked.load(Ordering::Relaxed))
}

#[tokio::test]
async fn workers_end_with_the_document_that_started_them() {
    let (while_open, after) = times_alive("<iframe src='/worker'></iframe>", true).await;
    assert!(while_open > 0, "the worker of the frame did not start");
    assert_eq!(after, 0, "a worker of a frame");
}

#[tokio::test]
async fn workers_end_when_a_page_is_given_up_while_it_loads() {
    let page = concat!(
        "<script>
            const code = `setInterval(() => fetch('${location.origin}/alive'), 20)`;
            new Worker(URL.createObjectURL(new Blob([code])));
            const late = document.createElement('script');
            late.src = '/slow.js';
            document.head.append(late);
        </script>",
        "<script>fetch('/slow.js')</script>",
    );
    let (while_open, after) = times_alive(page, false).await;
    assert!(while_open > 0, "the worker did not start");
    assert_eq!(after, 0);
}

/// Starts a worker for each file, sends it "1" and "2", and keeps its answers.
const ASK_MODULES: &str = "<!DOCTYPE html><script>
    const answers = {};
    const ask = (name, address, type = 'module') => {
        answers[name] = [];
        const worker = new Worker(address, { type });
        worker.onmessage = ({ data }) => answers[name].push(data.replaceAll(location.origin, ''));
        worker.postMessage('1');
        worker.postMessage('2');
    };
    for (const name of ['import', 'chain', 'address', 'timer', 'fetch', 'dynamic', 'message', 'never', 'missing'])
        ask(name, `/modules/${name}.mjs`);
    ask('classic', '/modules/classic.js', 'classic');
    const code = `
        import { one } from '${location.origin}/modules/one.mjs';
        onmessage = ({ data }) => postMessage('reply to ' + data);
        postMessage('got ' + one);
        import('./one.mjs').catch((error) => postMessage(String(error)));`;
    ask('blob', URL.createObjectURL(new Blob([code], { type: 'text/javascript' })));
</script>";

fn module(path: &str) -> String {
    let code = match path {
        "/modules/one.mjs" => return "export const one = 1;".into(),
        "/modules/deep/two.mjs" => {
            return "import { one } from '../one.mjs'; export const two = one + 1;".into();
        }
        "/modules/data.json" => return "{\"one\": 1}".into(),
        "/modules/nothing.mjs" => return "this is no script".into(),
        "/modules/import.mjs" => "import { one } from './one.mjs'; postMessage('got ' + one);",
        "/modules/chain.mjs" => "import { two } from './deep/two.mjs'; postMessage('got ' + two);",
        "/modules/address.mjs" => "postMessage(import.meta.url); postMessage(location.href);",
        "/modules/timer.mjs" => {
            "postMessage('before');
             await new Promise((resolve) => setTimeout(resolve, 300));
             postMessage('after');"
        }
        "/modules/fetch.mjs" => {
            "const { one } = await (await fetch('data.json')).json();
             postMessage('got ' + one);"
        }
        "/modules/dynamic.mjs" => {
            "const { one } = await import('./one.mjs');
             postMessage('got ' + one);"
        }
        "/modules/message.mjs" => {
            "const first = await new Promise((resolve) => {
                 onmessage = ({ data }) => resolve(data);
             });
             postMessage('got ' + first);"
        }
        "/modules/never.mjs" => "await new Promise(() => {}); postMessage('wrong');",
        "/modules/missing.mjs" => "import './nothing.mjs'; postMessage('wrong');",
        "/modules/classic.js" => {
            "import('./one.mjs').then(({ one }) => postMessage('got ' + one));"
        }
        _ => return ASK_MODULES.into(),
    };
    format!("onmessage = ({{ data }}) => postMessage('reply to ' + data);\n{code}")
}

/// The answers are those of Chrome 159. What needs the network comes in any
/// order with the replies.
#[tokio::test]
async fn modules_import_and_wait() {
    let server = common::serve(module);
    let page = Page::navigate(&server, chrome_160_macos(), 1).await;
    let mut page = page.unwrap();
    let all_are_there = "Object.entries(answers).every(([name, { length }]) =>
        length >= ({ address: 4, message: 1, missing: 0, never: 2, timer: 4, blob: 4 }[name] ?? 3))";
    let options = WaitForOptions {
        function: Some(all_are_there.into()),
        timeout_ms: Some(5_000),
        ..WaitForOptions::default()
    };
    // What is missing shows below.
    let _ = page.wait_for(&options).await;
    let answers = page
        .evaluate(
            "for (const name of ['fetch', 'dynamic', 'classic', 'blob']) answers[name].sort();
             JSON.stringify(answers)",
        )
        .unwrap();
    let answers: Value = serde_json::from_str(&answers).unwrap();
    assert_eq!(
        answers,
        json!({
            "import": ["got 1", "reply to 1", "reply to 2"],
            "chain": ["got 2", "reply to 1", "reply to 2"],
            "address": ["/modules/address.mjs", "/modules/address.mjs", "reply to 1", "reply to 2"],
            "timer": ["before", "reply to 1", "reply to 2", "after"],
            "fetch": ["got 1", "reply to 1", "reply to 2"],
            "dynamic": ["got 1", "reply to 1", "reply to 2"],
            "message": ["got 1"],
            "never": ["reply to 1", "reply to 2"],
            "missing": [],
            "classic": ["got 1", "reply to 1", "reply to 2"],
            "blob": [
                "TypeError: Failed to resolve module specifier './one.mjs'",
                "got 1",
                "reply to 1",
                "reply to 2",
            ],
        })
    );
}

/// What a worker posts while its page stands still must not fill the memory. So
/// it stands still too.
#[tokio::test]
async fn a_worker_waits_for_a_page_that_stands_still() {
    const MESSAGES: usize = 64;
    const CODE: &str = "for (let i = 0; i < 64; i++) {
        postMessage('x'.repeat(1 << 20));
        importScripts('/posted.js');
    }";
    let posted = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&posted);
    let server = common::serve(move |path| match path {
        "/worker.js" => CODE.into(),
        "/posted.js" => {
            count.fetch_add(1, Ordering::Relaxed);
            "// nothing".into()
        }
        _ => "<script>window.heard = 0;</script>".into(),
    });
    let page = Page::navigate(&server, chrome_160_macos(), 1).await;
    let mut page = page.unwrap();
    page.evaluate("new Worker('/worker.js').onmessage = () => { heard++; }")
        .unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let posted = posted.load(Ordering::Relaxed);
    assert!((8..40).contains(&posted), "{posted}");

    let wait = WaitForOptions {
        function: Some(format!("heard === {MESSAGES}")),
        timeout_ms: Some(20_000),
        ..Default::default()
    };
    assert!(page.wait_for(&wait).await.unwrap().matched);
}

/// What the script of a worker leaves to do comes before the first message.
/// What ends the scripts of a worker is no end for the searches of its page.
#[tokio::test]
async fn a_page_searches_on_while_its_worker_ends() {
    let server = common::serve(|path| match path {
        "/worker.js" => "postMessage(0); importScripts('/slow.js');".into(),
        "/slow.js" => {
            std::thread::sleep(Duration::from_secs(3));
            String::new()
        }
        _ => format!(
            "<ul>{}</ul><p class=last>last</p>",
            "<li><b data-n=1>x</b></li>".repeat(3_000)
        ),
    });
    let page = Page::navigate(&server, chrome_160_macos(), 1).await;
    let mut page = page.unwrap();
    let start = "new Promise((done) => {
        globalThis.worker = new Worker('/worker.js');
        worker.onmessage = () => { worker.terminate(); done(); };
    })";
    page.evaluate_with_options(start, true, Duration::from_secs(5))
        .await
        .unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let search = "document.querySelectorAll('li b[data-n]:not(.x)').length
        + ' ' + document.body.matches(':has(.last)')";
    assert_eq!(page.evaluate(search).unwrap(), "3000 true");
}

#[tokio::test]
async fn a_worker_is_ready_for_its_first_message() {
    let mut page = Page::from_html("", Some(chrome_160_macos())).await.unwrap();
    let script = "(async () => {
        const code = `
            let answer;
            (async () => { answer = await 'ready'; })();
            Promise.resolve().then(() => { onmessage = () => postMessage(answer); });
        `;
        const address = URL.createObjectURL(new Blob([code]));
        const answers = new Set();
        for (let i = 0; i < 20; i++) {
            const worker = new Worker(address);
            worker.postMessage(i);
            const message = await new Promise((done) => { worker.onmessage = done; });
            answers.add(message.isTrusted && message.data);
            worker.terminate();
        }
        return [...answers].join();
    })()";
    let answers = page.evaluate_with_options(script, true, Duration::from_secs(10));
    assert_eq!(answers.await.unwrap(), "ready");
}

/// What a closing worker has begun is done, and what it has planned is not.
#[tokio::test]
async fn a_worker_that_closes_finishes_its_microtasks() {
    let mut page = Page::from_html("", Some(chrome_160_macos())).await.unwrap();
    let script = "new Promise((done) => {
        const code = `
            Promise.resolve().then(() => postMessage('microtask'));
            setTimeout(() => postMessage('timer'));
            close();
            postMessage('script');
        `;
        const answers = [];
        const worker = new Worker(URL.createObjectURL(new Blob([code])));
        worker.onmessage = ({ data }) => answers.push(data);
        setTimeout(() => done(answers.join()), 500);
    })";
    let answers = page.evaluate_with_options(script, true, Duration::from_secs(5));
    assert_eq!(answers.await.unwrap(), "script,microtask");
}

/// Nothing of Deno is left, in a worker nor in the page.
#[tokio::test]
async fn queue_microtask_is_the_one_of_the_page() {
    let mut page = Page::from_html("", Some(chrome_160_macos())).await.unwrap();
    let script = "new Promise((done) => {
        const code = `
            const is_own = Object.hasOwn(self, 'queueMicrotask');
            try { queueMicrotask(); } catch (error) { postMessage(is_own + error.message); }
        `;
        const worker = new Worker(URL.createObjectURL(new Blob([code])));
        worker.onmessage = ({ data }) => {
            delete window.queueMicrotask;
            done(`${typeof queueMicrotask} ${data}`);
        };
    })";
    let answer = page.evaluate_with_options(script, true, Duration::from_secs(5));
    let answer = answer.await.unwrap();
    assert!(
        answer.starts_with("undefined falseFailed to execute"),
        "{answer}"
    );
}

/// A listener that takes too long is ended, the messages after that one come.
#[tokio::test]
async fn messages_go_on_after_a_listener_that_was_ended() {
    let mut page = Page::from_html("", Some(chrome_160_macos())).await.unwrap();
    let script = "
        window.heard = 0;
        const code = 'setInterval(() => postMessage(0), 10)';
        const worker = new Worker(URL.createObjectURL(new Blob([code])));
        worker.onmessage = () => {
            heard++;
            if (window.isSlow) for (;;);
        };
        window.isSlow = true;
        new Promise(() => {})";
    let limit = Duration::from_millis(500);
    assert!(
        page.evaluate_with_options(script, true, limit)
            .await
            .is_err()
    );
    assert_eq!(page.evaluate("isSlow = false; heard").unwrap(), "1");
    let wait = WaitForOptions {
        function: Some("heard > 20".into()),
        timeout_ms: Some(5000),
        ..Default::default()
    };
    assert!(page.wait_for(&wait).await.unwrap().matched);
}
