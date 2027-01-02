//! Scripts that the scripts of a page put into it.

mod common;

use std::collections::BTreeMap;
use std::time::Duration;

use chromia::Page;
use chromia::stealth::presets::chrome_160_macos;
use serde::Deserialize;
use serde_json::{Value, json};

async fn open(address: &str) -> Page {
    let page = Page::navigate(address, chrome_160_macos(), 1).await;
    page.expect("the page loads")
}

/// What `script` or its promise gives.
async fn ask(page: &mut Page, script: &str) -> Value {
    let limit = Duration::from_secs(10);
    let answer = page.evaluate_json_with_options(script, true, Some(limit));
    answer.await.expect("the script runs")
}

/// What Chrome 159 does with the modules below under a `Content-Security-Policy`.
#[derive(Deserialize)]
struct Case {
    policy: String,
    /// The modules that have run.
    ran: String,
    /// How many the page heard of that have not.
    refused: usize,
}

/// Inline modules that a script adds run under the same policies as in Chrome.
#[tokio::test]
async fn policies_count_for_inline_modules() {
    const PAGE: &str = "<!doctype html><script src=/adds.js nonce=abc></script>";
    const ADDS: &str = r#"
        window.ran = []; window.told = [];
        document.addEventListener('securitypolicyviolation', (event) => {
            const { blockedURI, effectiveDirective, violatedDirective, disposition } = event;
            told.push([blockedURI, effectiveDirective, violatedDirective, disposition].join(' '));
        });
        const add = (textContent, nonce = '') => {
            const script = document.createElement('script');
            document.head.append(Object.assign(script, { type: 'module', textContent, nonce }));
        };
        add("ran.push('plain')");
        add("ran.push('nonce')", 'abc');
        add("ran.push('wrong')", 'abcd');
        add("ran.push('empty')");
        add("ran.push('hashed')");"#;
    let cases: BTreeMap<String, Case> =
        serde_json::from_str(include_str!("chrome/inline_policies.json")).expect("JSON");
    let policies: BTreeMap<_, _> = cases
        .iter()
        .map(|(name, case)| (format!("/{name}"), case.policy.clone()))
        .collect();
    let address = common::serve_raw(move |path| match policies.get(path) {
        None => common::raw("200 OK\r\nContent-Type: text/javascript", ADDS),
        Some(policy) => {
            let head =
                format!("200 OK\r\nContent-Type: text/html\r\nContent-Security-Policy: {policy}");
            common::raw(&head, PAGE)
        }
    });
    let mut wrong = Vec::new();
    for (
        name,
        Case {
            policy,
            ran,
            refused,
        },
    ) in cases
    {
        let mut page = open(&format!("{address}/{name}")).await;
        let answer = ask(&mut page, "[ran.join(' '), ...told]").await;
        let told = "inline script-src-elem script-src-elem enforce".to_string();
        let expected = json!([vec![ran], vec![told; refused]].concat());
        if answer != expected {
            wrong.push(format!(
                "{policy}\n  Chrome  {expected}\n  Chromia {answer}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
