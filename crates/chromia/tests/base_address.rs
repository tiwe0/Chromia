//! A page whose `<base>` says where its files are, as routers on the client
//! need it: `/shop/shoes/42` has the same scripts as `/`.

mod common;

use chromia::Page;
use chromia::stealth::presets::chrome_160_macos;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PAGE: &str = r#"<!DOCTYPE html>
<base href="/app/">
<script type="importmap">{"imports": {"library": "./library.js"}}</script>
<link rel="stylesheet" href="style.css">
<script>window.seen = [];</script>
<script src="classic.js"></script>
<script>import('./imported.js').then((module) => seen.push(module.name));</script>
<script type="module" src="module.js"></script>
<script type="module">
  import { name } from './part.js';
  import { library } from 'library';
  seen.push(`inline with ${name} and ${library}`);
</script>
<body>
<p>Hello</p>
<iframe src="frame.html"></iframe>
<script>
  const script = document.createElement('script');
  script.src = 'added.js';
  document.body.append(script);
  fetch('data').then((answer) => answer.text()).then((text) => seen.push(text));
</script>"#;

fn file(path: &str) -> String {
    match path {
        "/app/style.css" => "p { color: rgb(1, 2, 3) }".into(),
        "/app/classic.js" => "seen.push('classic')".into(),
        "/app/imported.js" => "export const name = 'imported'".into(),
        "/app/module.js" => {
            "import { name } from './part.js'; seen.push(`module with ${name}`)".into()
        }
        "/app/part.js" => "export const name = 'part'".into(),
        "/app/library.js" => "export const library = 'library'".into(),
        "/app/added.js" => "seen.push('added')".into(),
        "/app/data" => "data".into(),
        "/app/frame.html" => r#"<base href="inner/"><script src="frame.js"></script>"#.into(),
        "/app/inner/frame.js" => "document.title = 'frame'".into(),
        path if path.starts_with("/shop/") => PAGE.into(),
        path => format!("unexpected {path}"),
    }
}

#[tokio::test]
async fn files_of_a_page_are_relative_to_its_base() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&asked);
    let server = common::serve(move |path| {
        log.lock().unwrap().push(path.to_string());
        file(path)
    });
    let address = format!("{server}/shop/shoes/42?size=7");
    let mut page = Page::navigate(&address, chrome_160_macos(), 1)
        .await
        .expect("the page loads");
    let seen = page
        .evaluate_with_options(
            "JSON.stringify([...seen].sort())",
            false,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
    assert_eq!(
        seen,
        r#"["added","classic","data","imported","inline with part and library","module with part"]"#
    );
    let color = page.evaluate("getComputedStyle(document.querySelector('p')).color");
    assert_eq!(color.unwrap(), "rgb(1, 2, 3)");

    let asked = asked.lock().unwrap();
    let wrong: Vec<_> = asked
        .iter()
        .filter(|path| file(path).starts_with("unexpected"))
        .collect();
    assert!(wrong.is_empty(), "{wrong:?}");
    assert!(
        asked.iter().any(|path| path == "/app/inner/frame.js"),
        "{asked:?}"
    );
}
