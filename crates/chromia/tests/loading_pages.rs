//! What a caller gets from `Page::navigate()`: the page that the address leads
//! to, as its scripts have left it.

mod common;

use chromia::Page;
use chromia::stealth::presets::chrome_160_macos;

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
async fn a_page_that_its_scripts_have_emptied_shows_what_was_sent() {
    let server = common::serve(|_| {
        format!(
            "<!DOCTYPE html><body><main>{}</main><script>
                globalThis.runs = (globalThis.runs ?? 0) + 1;
                document.querySelector('main').remove();
            </script>",
            "the content ".repeat(200)
        )
    });
    let mut page = open(&server, "/").await;
    let now = "document.querySelector('main').textContent.slice(0, 11) + runs";
    assert_eq!(page.evaluate(now).unwrap(), "the content1");
}

/// However complete the page looks that sends us elsewhere.
#[tokio::test]
async fn a_page_that_leads_elsewhere_is_not_the_answer() {
    let server = common::serve(|path| {
        let script = match path {
            "/at-once" => "location.href = '/end'",
            "/soon" => "setTimeout(() => location.replace('/end'), 50)",
            "/app" => {
                "document.querySelector('#root').innerHTML = '<p>leaving</p>';
                 setTimeout(() => location.assign('/end'), 50)"
            }
            _ => return "<title>the end</title>".into(),
        };
        let content = "<p>some content</p>".repeat(4000);
        format!("<!DOCTYPE html><div id=root>{content}</div><script>{script}</script>")
    });
    for path in ["/at-once", "/soon", "/app"] {
        let mut page = open(&server, path).await;
        assert_eq!(
            page.evaluate("document.title").unwrap(),
            "the end",
            "{path}"
        );
    }
}

/// Nobody can go back to where the page was before it was there.
#[tokio::test]
async fn fragments_of_a_loading_page_replace_each_other() {
    let server = common::serve(|_| {
        "<!DOCTYPE html><script>
            const start = history.length;
            const seen = [];
            const at = () => seen.push(location.search + location.hash + (history.length - start));
            location.hash = 'a'; at();
            history.pushState(null, '', '?b'); at();
            addEventListener('DOMContentLoaded', () => { location.hash = 'c'; at(); });
            addEventListener('load', () => {
                location.hash = 'd'; at();
                setTimeout(() => {
                    location.hash = 'e'; at();
                    location.assign('#f'); at();
                    location.replace('#g'); at();
                }, 0);
            });
        </script>"
            .into()
    });
    let mut page = open(&server, "/").await;
    assert_eq!(
        page.evaluate("seen.join(' ')").unwrap(),
        "#a0 ?b1 ?b#c1 ?b#d1 ?b#e2 ?b#f3 ?b#g3"
    );
}
