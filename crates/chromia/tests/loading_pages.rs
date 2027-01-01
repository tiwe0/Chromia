//! What a caller gets from `Page::navigate()`: the page that the address leads
//! to, as its scripts have left it.

mod common;

use chromia::net::HttpClient;
use chromia::stealth::presets::chrome_160_macos;
use chromia::{Page, SpaWaitOptions};
use std::time::Duration;

/// More of it than any page needs, as some sites put into the page itself.
fn style() -> String {
    format!("<style>{}</style>", ".a { color: red }\n".repeat(4000))
}

async fn open(server: &str, path: &str) -> Page {
    let address = format!("{server}{path}");
    Page::navigate(&address, chrome_160_macos(), 3)
        .await
        .unwrap()
}

/// The page to which `address` leads once it is as `wait` says.
async fn open_and_wait(address: &str, wait: &SpaWaitOptions) -> Page {
    let profile = chrome_160_macos();
    let client = HttpClient::new(&profile).unwrap();
    let limit = Some(Duration::from_secs(10));
    Page::navigate_with_client_state_budget_and_wait(
        address,
        profile,
        client,
        None,
        3,
        limit,
        Some(wait),
    )
    .await
    .unwrap()
}

/// The scripts of a page run once, however much of it is no content.
#[tokio::test]
async fn short_content_in_long_markup_stays_as_it_is() {
    let server = common::serve(|path| match path {
        "/app.js" => "document.querySelector('main').textContent = 'the app'".into(),
        _ => format!(
            "<!DOCTYPE html>{}<body><main>the server</main><script>
                globalThis.runs = (globalThis.runs ?? 0) + 1;
            </script><script src=/app.js></script>",
            style()
        ),
    });
    let mut page = open(&server, "/").await;
    let now = "document.querySelector('main').textContent + runs";
    assert_eq!(page.evaluate(now).unwrap(), "the app1");
}

/// As when a framework fails to take over the page that the server has made.
#[tokio::test]
async fn a_page_whose_scripts_have_failed_shows_what_was_sent() {
    let server = common::serve(|_| {
        format!(
            "<!DOCTYPE html><body><main>{}</main><script>
                globalThis.runs = (globalThis.runs ?? 0) + 1;
                document.querySelector('main').remove();
                throw new Error('no application');
            </script>",
            "the content ".repeat(200)
        )
    });
    let mut page = open(&server, "/").await;
    let now = "document.querySelector('main').textContent.slice(0, 11) + runs";
    assert_eq!(page.evaluate(now).unwrap(), "the content1");
}

/// What an application shows in place of the text of the server.
#[tokio::test]
async fn an_application_that_renders_anew_is_the_page() {
    let server = common::serve(|path| match path {
        "/data" => "[1, 2, 3]".into(),
        _ => format!(
            "<!DOCTYPE html><body><div id=root>{}</div><script>
                const root = document.querySelector('#root');
                root.innerHTML = '<svg></svg>';
                console.error(new Error('of no importance'));
                setTimeout(async () => {{
                    const items = await (await fetch('/data')).json();
                    setTimeout(() => {{
                        root.innerHTML = items.map((item) => `<li><a>${{item}}</a>`).join('');
                    }}, 300);
                }}, 100);
            </script>",
            "the content ".repeat(200)
        ),
    });
    let wait = SpaWaitOptions {
        wait_for_selector: Some("li:nth-child(3)".into()),
        ..Default::default()
    };
    for waits in [false, true] {
        let mut page = if waits {
            open_and_wait(&format!("{server}/"), &wait).await
        } else {
            open(&server, "/").await
        };
        let now = page.evaluate("root.isConnected + root.textContent");
        assert_eq!(now.unwrap(), "true123", "waits: {waits}");
    }
}
