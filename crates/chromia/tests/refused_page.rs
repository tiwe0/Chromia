//! A plain "403 Forbidden" page looks like the challenge of a bot protection.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use chromia::Page;
use chromia::net::HttpClient;
use chromia::stealth::presets::chrome_160_macos;

/// Serves a 403 page with `script`. Returns its address and the number of
/// requests so far.
fn refuse(script: &'static str) -> (String, Arc<AtomicUsize>) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", server.local_addr().unwrap());
    let requests = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&requests);
    std::thread::spawn(move || {
        for stream in server.incoming() {
            let mut stream = stream.unwrap();
            let _ = stream.read(&mut [0; 4096]);
            count.fetch_add(1, Ordering::Relaxed);
            let body = format!(
                "<title>403 Forbidden</title><h1>Forbidden</h1><p>You have been blocked</p>
                <script>{script}</script>"
            );
            let head = "HTTP/1.1 403 Forbidden\r\nContent-Type: text/html\r\nConnection: close";
            let _ = write!(
                stream,
                "{head}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (url, requests)
}

#[tokio::test]
async fn a_refusal_is_returned_at_once() {
    let (url, requests) = refuse("");
    let started = Instant::now();
    let mut page = Page::navigate(&url, chrome_160_macos(), 3).await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(page.title(), "403 Forbidden");
    assert_eq!(requests.load(Ordering::Relaxed), 1);
}

/// Some protections let a visitor in who comes back with their new cookie, so
/// it is worth one more try. A page that counts visits changes it every time.
#[tokio::test]
async fn a_new_cookie_is_tried_once() {
    let (url, requests) = refuse("document.cookie = 'visit=' + Math.random()");
    let profile = chrome_160_macos();
    let client = HttpClient::new(&profile).unwrap();
    let limit = Some(Duration::from_secs(20));
    let page = Page::navigate_with_client_state_and_budget(&url, profile, client, None, 5, limit);
    let mut page = page.await.unwrap();
    assert_eq!(page.title(), "403 Forbidden");
    // The second try is made by the page and then by the engine.
    assert_eq!(requests.load(Ordering::Relaxed), 3);
}
