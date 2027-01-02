//! Modules that wait for something at their top level hold nothing up.

mod common;

use std::time::{Duration, Instant};

use chromia::stealth::presets::chrome_160_macos;
use chromia::{Page, WaitForOptions};

/// The page at `path` of a server with a page that has `markup`, and how long it
/// took to get there.
async fn open(markup: &'static str) -> (Page, Duration) {
    let server = common::serve(move |path| match path {
        "/waits.js" => "postMessage('waits');
            export const message = await new Promise((done) => { self.onmessage = done; });
            postMessage(message.data);"
            .into(),
        "/worker.js" => "import('/waits.js');".into(),
        "/data" => "data".into(),
        "/never" => {
            std::thread::sleep(Duration::from_secs(60));
            String::new()
        }
        _ => format!("<!doctype html><body>{markup}"),
    });
    let started = Instant::now();
    let page = Page::navigate(&server, chrome_160_macos(), 1).await;
    (page.unwrap(), started.elapsed())
}

async fn until(page: &mut Page, condition: &str) -> bool {
    let options = WaitForOptions {
        function: Some(condition.into()),
        timeout_ms: Some(5_000),
        ..Default::default()
    };
    page.wait_for(&options).await.unwrap().matched
}

/// This is what Chrome makes of the same page.
#[tokio::test]
async fn each_module_runs_as_far_as_it_comes_by_itself() {
    let (mut page, _) = open(
        "<script>
            window.log = [];
            document.addEventListener('DOMContentLoaded', () => log.push('parsed'));
            addEventListener('load', () => log.push('loaded'));
        </script>
        <script type=module>
            log.push('a');
            await new Promise((go) => setTimeout(go, 50));
            log.push('a goes on');
        </script>
        <script type=module>log.push('b'); await null; log.push('b goes on');</script>
        <script type=module>log.push('c'); throw new Error('of c');</script>
        <script type=module>
            log.push('d');
            await new Promise((go) => { window.go = go; });
            log.push('d goes on');
        </script>
        <script defer src=\"data:text/javascript,log.push('e')\"></script>",
    )
    .await;
    assert!(until(&mut page, "log.includes('a goes on')").await);
    assert_eq!(
        page.evaluate("log.join()").unwrap(),
        "a,b,b goes on,c,d,e,parsed,loaded,a goes on"
    );
    page.evaluate("go()").unwrap();
    assert!(until(&mut page, "log.at(-1) === 'd goes on'").await);
}

#[tokio::test]
async fn a_page_is_there_while_its_module_waits() {
    for markup in [
        "<script type=module>await new Promise(() => {});</script>",
        "<script>setTimeout(() => {}, 1)</script>
            <script type=module>await new Promise(() => {});</script>",
        "<script>clearTimeout(setTimeout(() => {}, 10))</script>
            <script type=module>await new Promise(() => {});</script>",
        "<script>setTimeout(() => {}, 60_000)</script>
            <script type=module>await new Promise(() => {});</script>",
        "<script>requestAnimationFrame(() => {})</script>
            <script type=module>await new Promise(() => {});</script>",
        "<script>fetch('/data')</script>
            <script type=module>await new Promise(() => {});</script>",
        "<script>setInterval(() => {}, 100)</script>
            <script type=module>await 0;</script><script type=module>await 1;</script>",
        "<script type=module>import('data:text/javascript,await new Promise(() => {})');</script>",
        "<script>new WebSocket(`ws://${location.host}/never`)</script>
            <script type=module>await customElements.whenDefined('x-y');</script>",
    ] {
        let (_, took) = open(markup).await;
        assert!(took < Duration::from_secs(4), "{took:?} for {markup}");
    }
}

/// A page that is used again waits for what its modules load, as a new one does,
/// and not for those of the page before.
#[tokio::test]
async fn in_a_page_that_is_used_again() {
    let server = common::serve(|path| {
        let code = match path {
            "/waits" => "await new Promise(() => {});",
            "/loads" => {
                "fetch('/slow').then(() => show('a'));
                await fetch('/slow');
                show('b');
                await import('/slow.js');
                show('c');
                setTimeout(() => show('d'), 600);"
            }
            _ => {
                std::thread::sleep(Duration::from_millis(600));
                return String::new();
            }
        };
        format!(
            "<!doctype html><body><script>
                window.shown = [];
                window.show = (text) => shown.push(text);
                setInterval(() => {{}}, 100);
            </script><script type=module>{code}</script>"
        )
    });
    let (waits, loads) = (format!("{server}/waits"), format!("{server}/loads"));
    let shown = "shown.sort().join()";
    let mut page = Page::navigate(&loads, chrome_160_macos(), 1).await.unwrap();
    assert_eq!(page.evaluate(shown).unwrap(), "a,b,c,d");

    let started = Instant::now();
    for _ in 0..2 {
        page.navigate_warm(&waits).await.unwrap();
    }
    assert!(started.elapsed() < Duration::from_secs(4));
    page.navigate_warm(&loads).await.unwrap();
    assert_eq!(page.evaluate(shown).unwrap(), "a,b,c,d");
}

/// It does not keep a page busy that waits for something else.
#[tokio::test]
async fn nobody_looks_after_a_module_that_waits() {
    let markup = "<script type=module>await new Promise(() => {});</script>";
    let (mut page, _) = open(markup).await;
    let options = WaitForOptions {
        function: Some("(globalThis.looks = (globalThis.looks || 0) + 1, false)".into()),
        timeout_ms: Some(1_000),
        ..Default::default()
    };
    assert!(page.wait_for(&options).await.is_err());
    let looks: u32 = page.evaluate("looks").unwrap().parse().unwrap();
    assert!(looks < 100, "{looks}");
}

#[tokio::test]
async fn a_worker_can_wait_for_a_message_in_a_module() {
    let markup = "<script>
        window.messages = [];
        window.worker = new Worker('/worker.js');
        worker.onmessage = (event) => messages.push(event.data);
    </script>";
    let (mut page, _) = open(markup).await;
    assert!(until(&mut page, "messages.length === 1").await);
    page.evaluate("worker.postMessage('go on')").unwrap();
    assert!(until(&mut page, "messages.join() === 'waits,go on'").await);
}
