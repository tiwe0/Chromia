//! Pages whose tasks follow each other without a pause, such as the slices of
//! React's scheduler: answers, timers and limits come in all the same.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chromia::Page;
use chromia::host::{
    CreateInstanceRequest, CreateTabRequest, InstanceManager, NavigateOptions, TabHandle,
};
use chromia::stealth::presets::chrome_160_macos;

/// Starts tasks that work for so many milliseconds, one after the other, as long as
/// `goes_on()` says so.
fn slices(ms: u32) -> String {
    format!(
        "let slices = 0;
        const {{ port1, port2 }} = new MessageChannel();
        port1.onmessage = () => {{
            for (const end = performance.now() + {ms}; performance.now() < end;);
            slices++;
            if (goes_on()) port2.postMessage(0);
        }};
        port2.postMessage(0);"
    )
}

/// A tab with a thread of its own, as in a server.
async fn tab(hosts: &InstanceManager) -> Arc<TabHandle> {
    let request = CreateInstanceRequest::default();
    let info = hosts.create_instance(request).await.unwrap();
    let host = hosts.get_instance(&info.instance_id).await.unwrap();
    let tab = host.create_tab(CreateTabRequest::default()).await.unwrap();
    host.get_tab(&tab.tab_id).unwrap()
}

/// How many tasks of so many milliseconds run until the page has got an answer.
async fn slices_before_an_answer(ms: u32) -> u32 {
    let server = common::serve(move |path| match path {
        "/answer" => "the answer".into(),
        _ => format!(
            "<p></p><script>
                const text = document.querySelector('p');
                fetch('/answer').then((answer) => answer.text())
                    .then((answer) => {{ text.textContent = answer; }});
                const goes_on = () => !text.textContent && slices < 200;
                {}
            </script>",
            slices(ms)
        ),
    });
    let hosts = InstanceManager::new(1);
    let tab = tab(&hosts).await;
    let options = NavigateOptions::default();
    tab.navigate_with_options(&server, options).await.unwrap();
    let text = tab.evaluate("text.textContent").await.unwrap();
    assert_eq!(text, "the answer");
    tab.evaluate("slices").await.unwrap().parse().unwrap()
}

#[tokio::test]
async fn an_answer_comes_in_between_short_tasks() {
    let slices = slices_before_an_answer(5).await;
    assert!(slices < 30, "{slices} tasks before the answer");
}

/// Each of them is a turn of its own, or takes longer than a turn should.
#[tokio::test]
async fn an_answer_comes_in_between_long_tasks() {
    for ms in [50, 150] {
        let slices = slices_before_an_answer(ms).await;
        assert!(slices < 10, "{slices} tasks of {ms} ms before the answer");
    }
}

/// Chrome sends it at once.
#[tokio::test]
async fn a_request_leaves_between_the_scripts_of_a_page() {
    let has_left = AtomicBool::new(false);
    let server = common::serve(move |path| match path {
        "/request" => {
            has_left.store(true, Ordering::SeqCst);
            String::new()
        }
        "/has-left" => has_left.load(Ordering::SeqCst).to_string(),
        _ => {
            let wait = "<script>
                for (const end = performance.now() + 5; performance.now() < end;);
            </script>";
            let scripts = wait.repeat(10);
            format!(
                "<script>
                    fetch('/request');
                    const {{ port1, port2 }} = new MessageChannel();
                    port1.onmessage = () => document.title || port2.postMessage(0);
                    port2.postMessage(0);
                </script>
                {scripts}
                <script>
                    const request = new XMLHttpRequest();
                    request.open('GET', '/has-left', false);
                    request.send();
                    document.title = request.response;
                </script>"
            )
        }
    });
    let hosts = InstanceManager::new(1);
    let tab = tab(&hosts).await;
    let options = NavigateOptions::default();
    tab.navigate_with_options(&server, options).await.unwrap();
    assert_eq!(tab.evaluate("document.title").await.unwrap(), "true");
}

#[tokio::test]
async fn a_navigation_ends_beside_endless_tasks() {
    let server = common::serve(|_| {
        let slices = slices(5);
        format!("<p>content</p><script>const goes_on = () => true; {slices}</script>")
    });
    let hosts = InstanceManager::new(1);
    let tab = tab(&hosts).await;
    let options = NavigateOptions {
        timeout: Some(Duration::from_secs(3)),
        ..Default::default()
    };
    let started = Instant::now();
    tab.navigate_with_options(&server, options).await.unwrap();
    let took = started.elapsed();
    assert!(took < Duration::from_secs(4), "{took:?}");
    let text = tab.evaluate("document.querySelector('p').textContent");
    assert_eq!(text.await.unwrap(), "content");
}

/// Those that have to wait for the end of a break come before those that are new.
#[tokio::test]
async fn tasks_stay_in_order_over_breaks() {
    let html = "<script>
        const work = (ms) => { for (const end = performance.now() + ms; performance.now() < end;); };
        const all = new Promise((done) => {
            const numbers = [];
            const { port1, port2 } = new MessageChannel();
            port1.onmessage = (event) => {
                work(1);
                numbers.push(event.data);
                if (event.data < 100) port2.postMessage(event.data + 100);
                if (numbers.length === 200) done(numbers.join());
            };
            for (let number = 0; number < 100; number++) port2.postMessage(number);
        });
    </script>";
    let page = Page::from_html(html, Some(chrome_160_macos())).await;
    let mut page = page.unwrap();
    let numbers = page.evaluate_with_options("all", true, Duration::from_secs(10));
    let expected: Vec<_> = (0..200).map(|number| number.to_string()).collect();
    assert_eq!(numbers.await.unwrap(), expected.join(","));
}
