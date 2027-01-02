//! What a client hears of a document that it writes into a page with
//! `document.open()`, `write()` and `close()`, as `page.setContent()` of
//! Playwright does.

use crate::helpers::{CdpClient, CdpTestServer, spawn_fixture_server};
use serde_json::{Value, json};

/// The events of the domain `Page` that the client has got, with the name of the
/// step for those of the life cycle, and the loaders that these name.
fn steps(client: &mut CdpClient) -> (Vec<String>, Vec<Value>) {
    let mut loaders = Vec::new();
    let mut steps = Vec::new();
    for event in client.take_events() {
        let Some(name) = event["method"].as_str() else {
            continue;
        };
        if name == "Page.lifecycleEvent" {
            loaders.push(event["params"]["loaderId"].clone());
            steps.push(event["params"]["name"].as_str().unwrap().to_owned());
        } else if name == "Page.documentOpened" {
            loaders.push(event["params"]["frame"]["loaderId"].clone());
            steps.push(name.to_owned());
        } else if name.starts_with("Page.") {
            steps.push(name.to_owned());
        }
    }
    loaders.dedup();
    (steps, loaders)
}

/// As in Chrome 159: the document has the loader of the one before, the client
/// hears of it in steps, and does not wait for an `async` script to hear that it
/// is parsed.
#[tokio::test]
async fn a_client_hears_how_far_a_written_document_is() {
    let (site, _server) = spawn_fixture_server().await;
    let mut server = CdpTestServer::start("written", 4, None).await;
    let address = format!("{}/devtools/browser", server.base_ws());
    let mut client = CdpClient::connect(&address, None).await;
    let target = json!({ "url": format!("{site}/") });
    let target = client.call("Target.createTarget", target, None).await;
    let attach = json!({ "targetId": target["targetId"], "flatten": true });
    let session = client.call("Target.attachToTarget", attach, None).await;
    let session = session["sessionId"].as_str().unwrap().to_owned();
    let session = Some(session.as_str());
    client.call("Page.enable", json!({}), session).await;
    let on = json!({ "enabled": true });
    client
        .call("Page.setLifecycleEventsEnabled", on, session)
        .await;
    let (_, before) = steps(&mut client);

    let write = "document.open();
        document.write('<title>new</title><script async src=/x.js></scr' + 'ipt>');
        document.close();
        document.title";
    let write = json!({ "expression": write, "returnByValue": true });
    let answer = client.call("Runtime.evaluate", write, session).await;
    assert_eq!(answer["result"]["value"], "new");
    let is_loaded = |event: &Value| event["params"]["name"] == "load";
    client.wait_for_event(is_loaded).await;
    let (steps, loaders) = steps(&mut client);
    assert_eq!(
        steps,
        [
            "Page.documentOpened",
            "init",
            "Page.domContentEventFired",
            "DOMContentLoaded",
            "Page.loadEventFired",
        ]
    );
    assert_eq!(loaders, before);
    server.stop().await;
}
