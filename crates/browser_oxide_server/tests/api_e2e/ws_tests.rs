//! WebSocket control protocol end-to-end tests (`/ws` multiplexed and `/ws/instances/{id}`).

use crate::fixtures::{http_json, spawn_mock_target_server, TestServer};
use futures_util::{SinkExt, StreamExt};
use http::{Method, StatusCode};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message as WsMessage;

/// Helper to send a JSON RPC message and read JSON response on a WS stream.
async fn ws_call<S>(stream: &mut S, req: Value) -> Value
where
    S: SinkExt<WsMessage>
        + StreamExt<Item = Result<WsMessage, tokio_tungstenite::tungstenite::Error>>
        + Unpin,
    <S as futures_util::Sink<WsMessage>>::Error: std::fmt::Debug,
{
    stream
        .send(WsMessage::Text(req.to_string().into()))
        .await
        .expect("ws send");
    while let Some(frame) = stream.next().await {
        let msg = frame.expect("ws recv");
        if let WsMessage::Text(txt) = msg {
            return serde_json::from_str(&txt).expect("parse ws response JSON");
        }
    }
    panic!("websocket closed before response");
}

#[tokio::test]
async fn test_websocket_control_protocol() {
    let (target_addr, target_handle) = spawn_mock_target_server().await;
    let mut server = TestServer::start("ws_e2e", 4, None, Vec::new()).await;
    let ws_base = server.base_ws();

    // 1. Multiplexed `/ws` channel
    let (mut ws_mux, _) = tokio_tungstenite::connect_async(format!("{ws_base}/ws"))
        .await
        .expect("connect /ws");

    let pong = ws_call(&mut ws_mux, json!({ "id": "r1", "method": "ping" })).await;
    assert_eq!(pong["id"], "r1");
    assert_eq!(pong["ok"], true);
    assert_eq!(pong["result"]["pong"], true);

    // Create a persistent profile via REST so we can also test `state.save` over WebSocket
    let base = server.base_http();
    let (status, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/profiles"),
        None,
        Some(json!({
            "id": "ws-prof-1",
            "name": "WS Test Profile",
            "preset": "chrome_148_macos"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    // Create instance bound to profile via WS
    let created = ws_call(
        &mut ws_mux,
        json!({
            "id": "r2",
            "method": "instance.create",
            "params": { "profile_id": "ws-prof-1" }
        }),
    )
    .await;
    assert_eq!(created["ok"], true, "instance.create: {created}");
    let inst_id = created["result"]["id"]
        .as_str()
        .expect("ws instance id")
        .to_string();

    // List & Info
    let listed = ws_call(
        &mut ws_mux,
        json!({ "id": "r3", "method": "instance.list" }),
    )
    .await;
    assert_eq!(listed["ok"], true);
    assert_eq!(listed["result"]["total"], 1);

    let info = ws_call(
        &mut ws_mux,
        json!({ "id": "r4", "method": "instance.info", "params": { "instance_id": inst_id } }),
    )
    .await;
    assert_eq!(info["ok"], true);
    assert_eq!(info["result"]["id"], inst_id);

    // Navigate via WS
    let nav = ws_call(
        &mut ws_mux,
        json!({
            "id": "r5",
            "method": "page.navigate",
            "params": {
                "instance_id": inst_id,
                "url": format!("http://{target_addr}/app"),
                "max_iterations": 5
            }
        }),
    )
    .await;
    assert_eq!(nav["ok"], true, "page.navigate: {nav}");
    assert_eq!(nav["result"]["title"], "E2E App");

    // Evaluate & Query via WS
    let eval = ws_call(
        &mut ws_mux,
        json!({
            "id": "r6",
            "method": "page.evaluate",
            "params": {
                "instance_id": inst_id,
                "script": "localStorage.setItem('ws_key', 'ws_val'); document.title"
            }
        }),
    )
    .await;
    assert_eq!(eval["ok"], true);
    assert_eq!(eval["result"]["result"], "E2E App");

    let query = ws_call(
        &mut ws_mux,
        json!({
            "id": "r7",
            "method": "page.query",
            "params": { "instance_id": inst_id, "selector": "#heading" }
        }),
    )
    .await;
    assert_eq!(query["ok"], true);
    assert_eq!(query["result"]["text"], "BrowserOxide E2E");

    // Export state via WS
    let exported = ws_call(
        &mut ws_mux,
        json!({ "id": "r8", "method": "state.export", "params": { "instance_id": inst_id } }),
    )
    .await;
    assert_eq!(exported["ok"], true);
    let ls_json = exported["result"]["local_storage"].to_string();
    assert!(
        ls_json.contains("ws_key") && ls_json.contains("ws_val"),
        "expected ws_key in exported localStorage: {ls_json}"
    );

    // Import state via WS
    let ws_origin = format!("http://{target_addr}");
    let mut ws_ls_map = serde_json::Map::new();
    ws_ls_map.insert(ws_origin, json!({ "ws_imported": "yes" }));
    let imported = ws_call(
        &mut ws_mux,
        json!({
            "id": "r8b",
            "method": "state.import",
            "params": {
                "instance_id": inst_id,
                "state": {
                    "cookies": [],
                    "local_storage": ws_ls_map,
                    "indexed_db": {}
                }
            }
        }),
    )
    .await;
    assert_eq!(imported["ok"], true, "state.import: {imported}");
    assert_eq!(imported["result"]["imported"], true);

    // Save state to bound profile via WS
    let saved = ws_call(
        &mut ws_mux,
        json!({ "id": "r8c", "method": "state.save", "params": { "instance_id": inst_id } }),
    )
    .await;
    assert_eq!(saved["ok"], true, "state.save: {saved}");
    assert_eq!(saved["result"]["saved"], true);
    assert_eq!(saved["result"]["profile_id"], "ws-prof-1");

    // Malformed JSON and unknown method keep connection alive with structured error
    ws_mux
        .send(WsMessage::Text("{not valid json".into()))
        .await
        .expect("send malformed");
    let bad_json_resp: Value = match ws_mux.next().await.unwrap().unwrap() {
        WsMessage::Text(t) => serde_json::from_str(&t).unwrap(),
        other => panic!("unexpected frame: {other:?}"),
    };
    assert_eq!(bad_json_resp["ok"], false);
    assert_eq!(bad_json_resp["error"]["code"], "invalid_json");

    let unknown = ws_call(&mut ws_mux, json!({ "id": "r9", "method": "nope.method" })).await;
    assert_eq!(unknown["id"], "r9");
    assert_eq!(unknown["ok"], false);
    assert_eq!(unknown["error"]["code"], "unknown_method");

    // 2. Instance-scoped `/ws/instances/{id}` channel
    let (mut ws_scoped, _) =
        tokio_tungstenite::connect_async(format!("{ws_base}/ws/instances/{inst_id}"))
            .await
            .expect("connect /ws/instances/{id}");

    // Omit `instance_id` in params — defaults to path `{id}`
    let scoped_eval = ws_call(
        &mut ws_scoped,
        json!({
            "id": "s1",
            "method": "page.evaluate",
            "params": { "script": "localStorage.getItem('ws_imported')" }
        }),
    )
    .await;
    assert_eq!(scoped_eval["ok"], true);
    assert_eq!(scoped_eval["result"]["result"], "yes");

    // Mismatched `instance_id` on scoped socket is rejected
    let mismatch = ws_call(
        &mut ws_scoped,
        json!({
            "id": "s2",
            "method": "instance.info",
            "params": { "instance_id": "other-instance" }
        }),
    )
    .await;
    assert_eq!(mismatch["ok"], false);
    assert_eq!(mismatch["error"]["code"], "instance_id_mismatch");

    // Destroy via scoped WS without passing `instance_id`
    let destroyed = ws_call(
        &mut ws_scoped,
        json!({ "id": "s3", "method": "instance.destroy", "params": {} }),
    )
    .await;
    assert_eq!(destroyed["ok"], true);
    assert_eq!(destroyed["result"]["destroyed"], true);
    assert_eq!(destroyed["result"]["instance_id"], inst_id);

    // Unknown instance on `/ws/instances/{id}` is rejected with HTTP 404 before upgrade
    let err = tokio_tungstenite::connect_async(format!("{ws_base}/ws/instances/missing-id"))
        .await
        .expect_err("expected 404 on unknown instance WS");
    match err {
        tokio_tungstenite::tungstenite::Error::Http(resp) => {
            assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        }
        other => panic!("expected HTTP 404 error, got {other:?}"),
    }

    let _ = ws_scoped.close(None).await;
    let _ = ws_mux.close(None).await;
    server.stop().await;
    target_handle.abort();
}
