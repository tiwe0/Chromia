use browser_oxide::stealth::presets::chrome_148_ru;
use browser_oxide::Page;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Spin up a hermetic local HTTP/1.1 server that responds to every request with
/// `body` as `text/html`. Returns `http://127.0.0.1:<port>/`.
async fn spawn_local_html_server(body: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        while let Ok((mut stream, _)) = listener.accept().await {
            let resp = response.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let mut head = Vec::with_capacity(512);
                while let Ok(n) = stream.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    head.extend_from_slice(&buf[..n]);
                    if head.windows(4).any(|w| w == b"\r\n\r\n") || head.len() >= 16_384 {
                        break;
                    }
                }
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    format!("http://{addr}/")
}

#[tokio::test]
async fn test_local_storage_persistence_across_navigation() {
    let profile = chrome_148_ru();
    let url = spawn_local_html_server(
        "<!DOCTYPE html><html><head><title>Reloaded</title></head><body><p>ok</p></body></html>",
    )
    .await;

    // Iteration 0: Set a value in localStorage and trigger a reload
    let html_0 = r#"
        <html>
        <body>
            <script>
                localStorage.setItem('gate_passed', 'true');
                localStorage.persistent_token = 'xyz-123';
                console.log('Storage set, reloading...');
                location.reload();
            </script>
        </body>
        </html>
    "#;

    // Navigate with 2 iterations so iteration 1 fetches the reloaded HTML from
    // our local server and restores localStorage.
    let mut page = Page::navigate_with_html(html_0, &url, profile, 2)
        .await
        .unwrap();

    assert_eq!(page.evaluate("document.title").unwrap(), "Reloaded");

    let result = page
        .evaluate("localStorage.getItem('gate_passed') + ':' + localStorage.persistent_token")
        .unwrap();
    assert_eq!(result, "true:xyz-123");
}

#[tokio::test]
async fn test_session_storage_persistence_across_navigation() {
    let profile = chrome_148_ru();
    let url = spawn_local_html_server(
        "<!DOCTYPE html><html><head><title>Reloaded</title></head><body><p>ok</p></body></html>",
    )
    .await;

    let html_0 = r#"
        <html>
        <body>
            <script>
                sessionStorage.setItem('session_id', 'sess-999');
                location.reload();
            </script>
        </body>
        </html>
    "#;

    let mut page = Page::navigate_with_html(html_0, &url, profile, 2)
        .await
        .unwrap();

    assert_eq!(page.evaluate("document.title").unwrap(), "Reloaded");

    let result = page
        .evaluate("sessionStorage.getItem('session_id')")
        .unwrap();
    assert_eq!(result, "sess-999");
}

#[tokio::test]
async fn test_prepend_first_child_no_cycle_and_lang_reflection() {
    // Regression test for the DOM insert_before self-cycle hang (triggered when
    // a script reads `p.lang` and calls `B.prepend(p)` where `p === B.firstChild`,
    // followed by a DOM tree traversal like `document.getElementsByTagName('meta')`).
    let html = r#"<!DOCTYPE html>
<html lang="en">
<head>
    <meta charset="utf-8">
    <meta name="viewport" content="width=device-width, initial-scale=1">
</head>
<body><p id="first" lang="en">Hello</p><div id="second">World</div></body>
</html>"#;

    let mut page = Page::from_html(html, None).await.unwrap();

    let result = page
        .evaluate(
            r#"(() => {
                const B = document.body;
                const p = B.firstChild;
                const initialLang = p.lang;
                const initialDivLang = document.getElementById('second').lang;

                // Reflect setter -> HTML attribute and attribute -> getter.
                p.lang = 'ru';
                const attrAfterSet = p.getAttribute('lang');
                p.setAttribute('lang', 'fr');
                const propAfterSetAttr = p.lang;
                p.removeAttribute('lang');
                const propAfterRemove = p.lang;

                // Prepending B.firstChild onto B invokes insertBefore(p, p),
                // which previously created a sibling self-cycle and hung DOM walks.
                B.prepend(B.firstChild);
                const second = document.getElementById('second');
                B.insertBefore(second, second);

                const metas = document.getElementsByTagName('meta');
                const desc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'lang');
                const nativeMasked = !!(desc && desc.get && Function.prototype.toString.call(desc.get).includes('[native code]'));

                return JSON.stringify({
                    initialLang,
                    initialDivLang,
                    attrAfterSet,
                    propAfterSetAttr,
                    propAfterRemove,
                    htmlLang: document.documentElement.lang,
                    metaCount: metas.length,
                    childCount: B.children.length,
                    firstId: B.firstElementChild ? B.firstElementChild.id : null,
                    lastId: B.lastElementChild ? B.lastElementChild.id : null,
                    hasOwnOnHTMLElementProto: Object.prototype.hasOwnProperty.call(HTMLElement.prototype, 'lang'),
                    nativeMasked,
                });
            })()"#,
        )
        .unwrap();

    assert_eq!(
        result,
        r#"{"initialLang":"en","initialDivLang":"","attrAfterSet":"ru","propAfterSetAttr":"fr","propAfterRemove":"","htmlLang":"en","metaCount":2,"childCount":2,"firstId":"first","lastId":"second","hasOwnOnHTMLElementProto":true,"nativeMasked":true}"#
    );
}
