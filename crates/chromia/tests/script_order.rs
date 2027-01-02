//! Scripts, modules and style sheets count in the same order as in Chrome 159.
//!
//! `chrome/script_order.json` has the files of a site and documents whose scripts
//! write into `log`. `written` is what was in it in Chrome after a client of the
//! debugging protocol had written the documents into a page, as
//! `page.setContent()` of Playwright does, and `loaded` after it had gone to a
//! page with the first of them.

mod common;

use std::collections::BTreeMap;
use std::time::Duration;

use chromia::Page;
use chromia::cdp::{CdpEventOut, CdpTabCmd, CdpTabResponse, EvaluateParams};
use chromia::stealth::presets::chrome_160_macos;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

#[derive(Deserialize)]
struct Site {
    files: BTreeMap<String, File>,
    cases: BTreeMap<String, Case>,
}

#[derive(Deserialize)]
struct File {
    /// How long the server takes, in milliseconds.
    #[serde(default)]
    after: u64,
    body: String,
}

/// What Chrome does with a `<link>` of a document that a client has written.
#[derive(Deserialize)]
struct Link {
    /// What is in `log` right after `document.close()`.
    at_once: String,
    /// What is in it when everything is loaded.
    later: String,
    /// Whether the text has the color of the sheet then.
    counts: bool,
}

#[derive(Deserialize)]
struct Case {
    documents: Vec<String>,
    /// Whether the client does not wait until a document is loaded before it
    /// writes the next one.
    #[serde(default)]
    at_once: bool,
    written: String,
    loaded: Option<String>,
}

fn site() -> Site {
    serde_json::from_str(include_str!("chrome/script_order.json")).expect("JSON")
}

/// Serve the files of the site, each document at `/case/NAME`, and an empty page.
/// Files take `slowness` times as long as they say.
fn serve(slowness: u64) -> String {
    let Site { files, cases } = site();
    common::serve_raw(move |path| {
        if let Some(File { after, body }) = files.get(path) {
            std::thread::sleep(Duration::from_millis(after * slowness));
            let kind = match path.ends_with(".css") {
                true => "text/css",
                false => "text/javascript",
            };
            return common::raw(&format!("200 OK\r\nContent-Type: {kind}"), body);
        }
        let case = path.strip_prefix("/case/").and_then(|name| cases.get(name));
        let document = case.map_or("", |case| &case.documents[0]);
        if document.is_empty() && path != "/" {
            return common::raw("404 Not Found", "");
        }
        let page = format!("<!doctype html><script>window.log = []</script>{document}");
        common::raw("200 OK\r\nContent-Type: text/html", &page)
    })
}

/// What is wrong, as `play` tells with the address of the first server. On a busy
/// computer files may come in another order than they should. So it must also be
/// wrong with the second one, where more time lies between them.
async fn wrong_twice(
    servers: &[String; 2],
    play: impl AsyncFn(&str) -> Option<String>,
) -> Option<String> {
    play(&servers[0]).await?;
    play(&servers[1]).await
}

/// What the promise `expression` gives a client.
async fn ask(page: &mut Page, expression: String) -> Value {
    let command = CdpTabCmd::RuntimeEvaluate(EvaluateParams {
        expression,
        await_promise: true,
        return_by_value: true,
        ..Default::default()
    });
    match page.execute_cdp_cmd(command).await {
        Ok(CdpTabResponse::Evaluate(answer)) => answer.result.value.unwrap_or_default(),
        other => panic!("{other:?}"),
    }
}

/// What is in `log` a moment after the document is loaded and `expected` is there,
/// or after `patience` milliseconds.
async fn log_of(page: &mut Page, expected: &str, patience: u32) -> Value {
    let expected = json!(expected);
    let wait = format!(
        "new Promise((done) => {{
            const end = Date.now() + {patience};
            const text = () => log.join(', ');
            const look = () => {{
                const is_there = document.readyState === 'complete' && text() === {expected};
                if (is_there) setTimeout(() => done(text()), 20);
                else if (Date.now() > end) done(text() + ' (' + document.readyState + ')');
                else setTimeout(look, 5);
            }};
            look();
        }})"
    );
    ask(page, wait).await
}

/// What is wrong with `page` if `log` should be as `expected` there. A case that
/// is `known` to differ from Chrome is wrong when it does not any more.
async fn check(page: &mut Page, name: &str, expected: &str, known: bool) -> Option<String> {
    let patience = if known { 500 } else { 5_000 };
    let answer = log_of(page, expected, patience).await;
    match (answer == expected, known) {
        (true, true) => Some(format!("{name}\n  is right now")),
        (false, false) => Some(format!("{name}\n  Chrome  {expected}\n  Chromia {answer}")),
        _ => None,
    }
}

/// An empty page with a client of the debugging protocol. Without one
/// `document.open()` does not begin a new document yet.
async fn open_with_client(address: &str) -> (Page, UnboundedReceiver<CdpEventOut>) {
    let page = Page::navigate(address, chrome_160_macos(), 1).await;
    let mut page = page.expect("the page loads");
    page.init_cdp_default_context(1);
    let (client, events) = unbounded_channel();
    page.set_cdp_event_sink(Some(client));
    (page, events)
}

/// The sheets of `chrome/sheet_links.json`, by the attributes of their links: which
/// are loaded, which count, and for which the scripts behind them wait.
#[tokio::test]
async fn links_to_sheets() {
    let links: BTreeMap<String, Link> =
        serde_json::from_str(include_str!("chrome/sheet_links.json")).expect("JSON");
    let servers = [1, 4].map(serve);
    let mut wrong = Vec::new();
    for (link, chrome) in links {
        let document = json!(format!(
            "<script>
                document.addEventListener('DOMContentLoaded', () => log.push('parsed'));
                document.addEventListener('load', () => log.push('sheet'), true);
                addEventListener('load', () => log.push('loaded'));
            </script>
            <link {link} href=/s2.css><script>log.push('inline')</script><p>x</p>"
        ));
        let write = format!(
            "document.open(); document.write({document}); document.close(); log.join(', ')"
        );
        let expected = json!([chrome.at_once, chrome.later, chrome.counts]);
        let play = async |address: &str| {
            let (mut page, _events) = open_with_client(address).await;
            let at_once = ask(&mut page, write.clone()).await;
            let later = log_of(&mut page, &chrome.later, 5_000).await;
            let counts = "getComputedStyle(document.querySelector('p')).color === 'rgb(4, 5, 6)'";
            let counts = ask(&mut page, counts.into()).await;
            let answer = json!([at_once, later, counts]);
            (answer != expected)
                .then(|| format!("{link}\n  Chrome  {expected}\n  Chromia {answer}"))
        };
        wrong.extend(wrong_twice(&servers, play).await);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[tokio::test]
async fn in_documents_that_a_client_writes() {
    // Of what the parser of the page has read already, nothing gets into the body
    // when a script in the head writes the first element that belongs there.
    const DIFFERENT: [&str; 2] = ["inline_writers_in_the_head", "writers_in_the_head"];
    let servers = [1, 4].map(serve);
    let mut wrong = Vec::new();
    for (name, case) in site().cases {
        let play = async |address: &str| {
            let (mut page, _events) = open_with_client(address).await;
            for document in &case.documents {
                let document = json!(document);
                let write = format!(
                    "document.open(); document.write({document}); document.close();
                     {} || document.readyState === 'complete' ||
                         new Promise((done) => addEventListener('load', done))
                             .then(() => new Promise((done) => setTimeout(done)))",
                    case.at_once
                );
                ask(&mut page, write).await;
            }
            let is_known = DIFFERENT.contains(&name.as_str());
            check(&mut page, &name, &case.written, is_known).await
        };
        wrong.extend(wrong_twice(&servers, play).await);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[tokio::test]
async fn in_pages() {
    const DIFFERENT: [&str; 11] = [
        // Deferred scripts, modules and `async` scripts run before the inline
        // scripts behind them.
        "async_and_defer",
        "async_behind_script",
        "async_module",
        "async_modules",
        "module_events",
        "modules_that_cannot_run",
        "order_of_modules",
        "sheet_before_deferred",
        // Without a client `document.open()` does not begin a new document yet.
        "opened_by_async",
        // As in documents that are written.
        "inline_writers_in_the_head",
        "writers_in_the_head",
    ];
    let servers = [1, 4].map(serve);
    let mut wrong = Vec::new();
    for (name, case) in site().cases {
        let Some(expected) = case.loaded else {
            continue;
        };
        let play = async |address: &str| {
            let page = format!("{address}/case/{name}");
            let page = Page::navigate(&page, chrome_160_macos(), 1).await;
            let mut page = page.expect("the page loads");
            page.init_cdp_default_context(1);
            let is_known = DIFFERENT.contains(&name.as_str());
            check(&mut page, &name, &expected, is_known).await
        };
        wrong.extend(wrong_twice(&servers, play).await);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
