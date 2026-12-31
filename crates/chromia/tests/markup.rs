//! Attributes with a namespace, XML documents and serialization, compared with
//! the answers of Chrome 159 to the same script.

use chromia::Page;
use serde_json::Value;

/// `[*|href]` is not known to the selector parser. Attributes keep no prefix
/// that differs from the one their namespace has in HTML, and names of SVG
/// attributes are found in any case.
const KNOWN_DIFFERENCES: [&str; 3] = ["custom", "selectors", "viewBox"];

#[tokio::test]
async fn markup_matches_chrome() {
    let mut page = Page::from_html("<!DOCTYPE html><body></body>", None)
        .await
        .expect("page");
    let answers = page
        .evaluate(include_str!("data/markup.js"))
        .expect("the script runs");
    let answers: Value = serde_json::from_str(&answers).expect("JSON");
    let chrome: Value =
        serde_json::from_str(include_str!("data/markup_chrome.json")).expect("JSON");

    let chrome = chrome.as_object().expect("an object");
    assert!(chrome.len() > 30, "only {} cases", chrome.len());
    let wrong: Vec<String> = chrome
        .iter()
        .filter(|(name, expected)| {
            let known = KNOWN_DIFFERENCES.contains(&name.as_str());
            known == (answers[name.as_str()] == **expected)
        })
        .map(|(name, expected)| {
            format!(
                "{name}\n  Chrome:  {expected}\n  Chromia: {}",
                answers[name]
            )
        })
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
