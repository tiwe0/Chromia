//! A page whose scripts use up their memory must not take the others with it.
//!
//! V8 would end the process, so each test runs in one of its own, with a limit
//! that is soon reached.

mod common;

use std::process::Command;
use std::time::Duration;

use chromia::Page;
use chromia::cdp::{CdpEventOut, CdpTabCmd, EvaluateParams};
use chromia::host::manager::TabHandle;
use chromia::host::{CreateInstanceRequest, CreateTabRequest, HostError, InstanceManager};
use chromia::stealth::presets::chrome_160_macos;

use common::serve;

const SECONDS: Duration = Duration::from_secs(20);

/// Scripts that need more and more memory, or a lot at once.
const ENDLESS: &[&str] = &[
    "const a = []; for (;;) a.push('x'.repeat(1000) + a.length)",
    "let o = {}; for (;;) o = {o}",
    "const a = []; for (;;) a.push(new Array(1e6).fill(1.5))",
    "const m = new Map(); for (let i = 0; ; i++) m.set(i, {})",
    "const o = {}; for (let i = 0; ; i++) o['k' + i] = i",
    "new Array(1e8).fill(0)",
    "Array.from({length: 1e8}, (_, i) => ({i}))",
    "'x,'.repeat(1e8).split(',')",
    "document.title = {toString() { const a = []; for (;;) a.push({}) }}",
];

fn in_a_small_process(helper: &str) {
    let status = Command::new(std::env::current_exe().expect("test binary"))
        .args(["--exact", helper, "--ignored", "--nocapture"])
        .env("CHROMIA_HEAP_MAX_MB", "64")
        .status()
        .expect("run helper process");
    assert!(status.success(), "{status}");
}

#[test]
fn a_page_is_stopped_alone() {
    in_a_small_process("one_page_after_the_other");
}

#[tokio::test]
#[ignore = "helper process of a_page_is_stopped_alone"]
async fn one_page_after_the_other() {
    let mut other = Page::from_html("<p>other</p>", None).await.unwrap();
    for script in ENDLESS {
        let mut page = Page::from_html("<p>text</p>", None).await.unwrap();
        assert!(page.memory_error().is_none());
        let error = page.evaluate(script).unwrap_err().to_string();
        assert!(error.contains("used up their 64 MB"), "{script}: {error}");
        assert!(page.memory_error().is_some(), "{script}");

        // The document is still there, and no script runs any more.
        assert_eq!(page.text_content().trim(), "text", "{script}");
        assert!(page.evaluate("1").is_err(), "{script}");
        let json = page.evaluate_json_with_options("1", false, None).await;
        assert!(json.is_err(), "{script}");
    }
    assert_eq!(other.evaluate("1 + 1").unwrap(), "2");
}

#[test]
fn work_in_the_background_is_stopped_too() {
    in_a_small_process("pages_with_background_work");
}

#[tokio::test]
#[ignore = "helper process of work_in_the_background_is_stopped_too"]
async fn pages_with_background_work() {
    let endless =
        "(async () => { const a = []; for (;;) { await 0; a.push(new Array(1000).fill(1.5)) } })()";
    let mut page = Page::from_html("", None).await.unwrap();
    let result = page.evaluate_with_options(endless, true, SECONDS).await;
    let error = result.unwrap_err().to_string();
    assert!(error.contains("used up"), "{error}");

    let mut page = Page::from_html("", None).await.unwrap();
    let result = page
        .evaluate_json_with_options(endless, true, Some(SECONDS))
        .await;
    assert!(result.unwrap_err().contains("used up"));

    let mut page = Page::from_html("", None).await.unwrap();
    let timers = "const a = [];
        (function tick() { a.push(new Array(1e6).fill(1.5)); setTimeout(tick) })()";
    let result = page.evaluate_async(timers, SECONDS).await;
    let error = result.unwrap_err().to_string();
    assert!(error.contains("used up"), "{error}");

    // Only the worker ends.
    let mut page = Page::from_html("", None).await.unwrap();
    let worker = "new Promise((done) => {
        const source = 'postMessage(1); const a = []; for (;;) a.push({})';
        const worker = new Worker(URL.createObjectURL(new Blob([source])));
        worker.onmessage = () => setTimeout(() => done('goes on'), 1500);
    })";
    let result = page.evaluate_with_options(worker, true, SECONDS).await;
    assert_eq!(result.unwrap(), "goes on");
}

#[test]
fn other_pages_of_the_thread_go_on() {
    in_a_small_process("page_beside_those_that_were_stopped");
}

/// Another page and a frame have used up their memory, but not the page itself.
#[tokio::test]
#[ignore = "helper process of other_pages_of_the_thread_go_on"]
async fn page_beside_those_that_were_stopped() {
    let mut other = Page::from_html("", None).await.unwrap();
    assert!(other.evaluate(ENDLESS[0]).is_err());

    let server = serve(|_| {
        let bad = "const a = []; for (;;) a.push({})";
        let text = "<p>text</p>".repeat(1000);
        format!("<iframe srcdoc='<script>{bad}</script>'></iframe>{text}")
    });
    let page = Page::navigate(&server, chrome_160_macos(), 1).await;
    let mut page = page.unwrap();
    assert_eq!(page.evaluate("document.readyState").unwrap(), "complete");
    let count = page.evaluate("document.querySelectorAll('iframe ~ p').length");
    assert_eq!(count.unwrap(), "1000");

    let script = "new Promise((done) => {
        const script = document.createElement('script');
        script.src = URL.createObjectURL(new Blob(['window.hasRun = true']));
        script.onload = () => done(window.hasRun);
        document.head.append(script);
    })";
    let result = page.evaluate_with_options(script, true, SECONDS).await;
    assert_eq!(result.unwrap(), "true");
}

/// The addresses of a page and of one that uses up its memory.
fn good_and_bad() -> (String, String) {
    let server = serve(|path| {
        let page = match path {
            "/bad" => "<p>bad<script>const a = []; for (;;) a.push({})</script>",
            _ => "<title>good</title><p>good",
        };
        page.to_owned()
    });
    (format!("{server}/good"), format!("{server}/bad"))
}

#[test]
fn a_host_closes_such_a_page() {
    in_a_small_process("host_with_two_tabs");
}

#[tokio::test]
#[ignore = "helper process of a_host_closes_such_a_page"]
async fn host_with_two_tabs() {
    let (good, bad) = good_and_bad();
    let hosts = InstanceManager::new(1);
    let info = hosts
        .create_instance(CreateInstanceRequest::default())
        .await
        .unwrap();
    let host = hosts.get_instance(&info.instance_id).await.unwrap();
    let other = host.create_tab(CreateTabRequest::default()).await.unwrap();
    host.tab_navigate(&other.tab_id, &good, 1).await.unwrap();
    let tab = host.create_tab(CreateTabRequest::default()).await.unwrap();
    let tab = host.get_tab(&tab.tab_id).unwrap();

    let used_up = |result: Result<String, HostError>| match result {
        Err(HostError::Engine(error)) => assert!(error.contains("used up"), "{error}"),
        result => panic!("{result:?}"),
    };
    for _ in 0..3 {
        let page = host.tab_navigate(tab.id(), &bad, 1).await;
        used_up(page.map(|page| page.html));
        assert!(matches!(tab.content().await, Err(HostError::NoPage)));
        host.tab_navigate(tab.id(), &good, 1).await.unwrap();
        used_up(tab.evaluate(ENDLESS[0]).await);
        assert!(matches!(tab.evaluate("1").await, Err(HostError::NoPage)));
    }
    let title = host.tab_evaluate(&other.tab_id, "document.title").await;
    assert_eq!(title.unwrap(), "good");
}

#[test]
fn clients_of_the_debugging_protocol_hear_of_it() {
    in_a_small_process("crashes_under_a_client");
}

/// The answer of a client's `expression`, awaited, as an error.
async fn error_of(tab: &TabHandle, expression: &str) -> String {
    let params = EvaluateParams {
        expression: expression.into(),
        await_promise: true,
        ..Default::default()
    };
    let answer = tab.cdp_call(CdpTabCmd::RuntimeEvaluate(params)).await;
    answer.map_or_else(|error| error.to_string(), |answer| format!("{answer:?}"))
}

#[tokio::test]
#[ignore = "helper process of clients_of_the_debugging_protocol_hear_of_it"]
async fn crashes_under_a_client() {
    let (good, _) = good_and_bad();
    let hosts = InstanceManager::new(1);
    let request = CreateInstanceRequest::default();
    let info = hosts.create_instance(request).await.unwrap();
    let host = hosts.get_instance(&info.instance_id).await.unwrap();
    let tab = host.create_tab(CreateTabRequest::default()).await.unwrap();
    let tab = host.get_tab(&tab.tab_id).unwrap();
    let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
    tab.set_cdp_event_sink(Some(sender)).unwrap();

    let at_once = ENDLESS[0].to_owned();
    let later = format!("new Promise(() => setTimeout(() => {{ {at_once} }}, 50))");
    for endless in [at_once, later] {
        host.tab_navigate(tab.id(), &good, 1).await.unwrap();
        let (waiting, error) = tokio::join!(
            error_of(&tab, "new Promise(() => {})"),
            error_of(&tab, &endless)
        );
        assert!(waiting.contains("Target crashed"), "{waiting}");
        assert!(error.contains("used up their 64 MB"), "{error}");
        let next = error_of(&tab, "document.title").await;
        assert!(next.contains("Target crashed"), "{next}");

        let events = std::iter::from_fn(|| events.try_recv().ok());
        let crashes = events.filter(|event| matches!(event, CdpEventOut::TargetCrashed));
        assert_eq!(crashes.count(), 1);
    }
    host.tab_navigate(tab.id(), &good, 1).await.unwrap();
    let title = error_of(&tab, "document.title").await;
    assert!(title.contains("good"), "{title}");
}
