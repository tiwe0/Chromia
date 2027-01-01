//! What a caller gets from `Page::navigate()`: the page that the address leads
//! to, as its scripts have left it.

mod common;

use chromia::Page;
use chromia::stealth::presets::chrome_160_macos;

async fn open(server: &str, path: &str) -> Page {
    let address = format!("{server}{path}");
    Page::navigate(&address, chrome_160_macos(), 3)
        .await
        .unwrap()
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
