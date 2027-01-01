//! A page whose scripts use up their memory must not take the others with it.
//!
//! V8 would end the process, so each test runs in one of its own, with a limit
//! that is soon reached.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::time::Duration;

use chromia::Page;
use chromia::cdp::{CdpEventOut, CdpTabCmd, EvaluateParams};
use chromia::host::manager::TabHandle;
use chromia::host::{CreateInstanceRequest, CreateTabRequest, HostError, InstanceManager};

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
        (function tick() { for (let i = 0; i < 1e5; i++) a.push({i}); setTimeout(tick) })()";
    let result = page.evaluate_async(timers, SECONDS).await;
    let error = result.unwrap_err().to_string();
    assert!(error.contains("used up"), "{error}");

    // Only the worker ends.
    let mut page = Page::from_html("", None).await.unwrap();
    let worker = "const source = 'postMessage(1); const a = []; for (;;) a.push({})';
        const worker = new Worker(URL.createObjectURL(new Blob([source])));
        worker.onmessage = () => setTimeout(() => window.done = true, 1500)";
    page.evaluate_async(worker, SECONDS).await.unwrap();
    assert_eq!(page.evaluate("window.done").unwrap(), "true");
}

/// Serve a page that uses up its memory and one that does not. Returns the
/// addresses of both.
fn serve() -> (String, String) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = |path: &str| format!("http://{}/{path}", server.local_addr().unwrap());
    let both = (url("good"), url("bad"));
    std::thread::spawn(move || {
        for stream in server.incoming() {
            let mut stream = stream.unwrap();
            let mut request = [0; 4096];
            let len = stream.read(&mut request).unwrap();
            let body = if request[..len].starts_with(b"GET /bad") {
                "<p>bad<script>const a = []; for (;;) a.push({})</script>"
            } else {
                "<title>good</title><p>good"
            };
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close";
            let _ = write!(
                stream,
                "{head}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
        }
    });
    both
}

#[test]
fn a_host_closes_such_a_page() {
    in_a_small_process("host_with_two_tabs");
}

#[tokio::test]
#[ignore = "helper process of a_host_closes_such_a_page"]
async fn host_with_two_tabs() {
    let (good, bad) = serve();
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
    let (good, _) = serve();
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
