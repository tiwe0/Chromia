//! Offline end-to-end tests for native `evaluate_json`, batch structured
//! `extract`, stateless `Locator`, ABA-proof `ElementHandle`, and multi-tab
//! `tab_id` routing across BOTH REST (`/api/v1/instances/{id}/...` &
//! `/api/v1/instances/{id}/tabs/{tab_id}/...`) and WebSocket JSON-RPC (`/ws` &
//! `/ws/instances/{id}`).

mod fixture;

use fixture::{TestServer, http_json, spawn_fixture_server, ws_call};
use http::{Method, StatusCode};
use serde_json::json;

#[tokio::test]
async fn test_rest_and_ws_locator_extract_eval_json_and_tabs_e2e() {
    let (fixture_addr, fixture_handle) = spawn_fixture_server().await;
    let mut server = TestServer::start("full").await;
    let base = server.base_http();
    let ws_base = server.base_ws();

    // Launch instance & navigate tab-1 to `/main`.
    let (st, inst) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        Some(json!({ "preset": "chrome_160_macos" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create instance: {inst}");
    let inst_id = inst["id"].as_str().expect("instance id").to_string();

    let (st, tabs_before) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/{inst_id}/tabs"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tab1_id = tabs_before["active_tab_id"]
        .as_str()
        .expect("tab1 id")
        .to_string();

    let main_url = format!("http://{fixture_addr}/main");
    let tab2_url = format!("http://{fixture_addr}/tab2");
    let (st, nav) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/navigate"),
        Some(json!({ "url": main_url, "max_iterations": 5 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "navigate main: {nav}");
    assert_eq!(nav["title"], "Locator Extract Main");

    // 1. REST `evaluate_json` bypasses tampered `window.JSON.stringify`
    //    (both `expression` & `script` aliases + iframe + await_promise).
    let (st, ej) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/evaluate_json"),
        Some(
            json!({ "expression": "({ ok: true, count: document.querySelectorAll('.card').length })" }),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "evaluate_json expression: {ej}");
    assert_eq!(ej["result"], json!({ "ok": true, "count": 3 }));

    let (st, ej_async) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/evaluate_json"),
        Some(json!({
            "script": "Promise.resolve([10, 20, 30])",
            "await_promise": true,
            "timeout_ms": 5000
        })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "evaluate_json await_promise: {ej_async}"
    );
    assert_eq!(ej_async["result"], json!([10, 20, 30]));

    let (st, ej_frame) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/evaluate_json"),
        Some(json!({
            "script": "({ badge: document.getElementById('frame-badge').textContent })",
            "frame": { "name": "child" }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "evaluate_json frame: {ej_frame}");
    assert_eq!(ej_frame["result"]["badge"], "Inside Child Iframe");

    let (st, ej_bad_timeout) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/evaluate_json"),
        Some(json!({ "script": "1", "timeout_ms": 0 })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(ej_bad_timeout["error"]["code"], "invalid_timeout_ms");

    // 2. REST `extract`: multi-card nested list + pagination + iframe extraction + invalid spec 400.
    let (st, ext) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/extract"),
        Some(json!({
            "base_selector": "article.card",
            "offset": 0,
            "limit": 2,
            "fields": {
                "sku": { "kind": "attr", "attribute": "data-sku" },
                "title": { "selector": "h2.title", "kind": "text" },
                "price": { "selector": ".price", "kind": "text" },
                "tags": {
                    "selector": "ul.tags li",
                    "kind": "list",
                    "fields": { "label": { "kind": "text" } }
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "extract cards: {ext}");
    assert_eq!(ext["matched_count"], 3);
    assert_eq!(ext["returned_count"], 2);
    assert_eq!(ext["truncated"], true);
    assert_eq!(ext["items"][0]["sku"], "SKU-1");
    assert_eq!(ext["items"][0]["title"], "Alpha Widget");
    assert_eq!(ext["items"][0]["tags"][0]["label"], "fast");
    assert_eq!(ext["items"][0]["tags"][1]["label"], "rust");
    assert_eq!(ext["items"][1]["sku"], "SKU-2");

    let (st, ext_frame) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/extract"),
        Some(json!({
            "frame": { "selector": "#child-frame" },
            "fields": {
                "text": { "selector": "#frame-badge", "kind": "text" },
                "code": { "selector": "#frame-badge", "kind": "attr", "attribute": "data-code" }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "extract iframe: {ext_frame}");
    assert_eq!(ext_frame["items"]["text"], "Inside Child Iframe");
    assert_eq!(ext_frame["items"]["code"], "F42");

    let (st, ext_invalid) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/extract"),
        Some(json!({ "fields": {} })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(ext_invalid["error"]["code"], "invalid_config");

    // 3. REST `locator/*`: count, inspect, 409 strict_mode_violation,
    //    scroll_into_view, hover, click, type, press, select_option, wait_for.
    let (st, cnt) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/locator/count"),
        Some(json!({ "selector": "article.card" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cnt["count"], 3);

    let (st, strict_err) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/locator/inspect"),
        Some(json!({ "selector": "article.card", "strict": true })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::CONFLICT,
        "strict mode violation: {strict_err}"
    );
    assert_eq!(strict_err["error"]["code"], "strict_mode_violation");

    let (st, insp) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/locator/inspect"),
        Some(json!({
            "steps": [
                { "selector": "article.card", "has_text": "Beta Gadget" },
                { "selector": ".price" }
            ],
            "strict": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "locator inspect: {insp}");
    assert_eq!(insp["tag_name"], "SPAN");
    assert_eq!(insp["text"], "$25");

    let (st, scroll_res) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/locator/scroll_into_view"),
        Some(json!({ "selector": "#far-btn" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "locator scroll_into_view: {scroll_res}");
    assert_eq!(scroll_res["scrolled"], true);

    let (st, hov) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/locator/hover"),
        Some(json!({ "query": { "selector": "#action-btn" }, "humanize": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "locator hover: {hov}");
    assert_eq!(hov["hovered"], true);

    let (st, clk) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/locator/click"),
        Some(json!({ "query": { "selector": "#action-btn" }, "humanize": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "locator click: {clk}");
    assert_eq!(clk["clicked"], true);

    let (st, typed) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/locator/type"),
        Some(json!({
            "query": { "selector": "#search-input" },
            "text": "chromia",
            "clear": true,
            "humanize": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "locator type: {typed}");
    assert_eq!(typed["typed_chars"], 7);
    assert_eq!(typed["value_length"], 7);

    let (st, typed_insp) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/locator/inspect"),
        Some(json!({ "selector": "#search-input" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "locator inspect input: {typed_insp}");
    assert_eq!(typed_insp["value"], "chromia");

    let (st, pressed) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/locator/press"),
        Some(json!({
            "query": { "selector": "#search-input" },
            "key": "Enter",
            "humanize": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "locator press: {pressed}");
    assert_eq!(pressed["key"], "Enter");

    // Singular `value` convenience field on `/locator/select_option`
    let (st, sel) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/locator/select_option"),
        Some(json!({
            "query": { "selector": "#region-select" },
            "value": "jp",
            "humanize": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "locator select_option: {sel}");
    assert_eq!(sel["selected_values"], json!(["jp"]));

    let (st, waited) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/locator/wait_for"),
        Some(json!({
            "query": { "selector": "#status-badge", "has_text": "clicked-1" },
            "state": "visible",
            "timeout_ms": 3000
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "locator wait_for: {waited}");
    assert_eq!(waited["matched"], true);

    // 4. REST `handle/*`: resolve -> valid -> inspect -> scroll_into_view ->
    //    hover -> click -> navigate -> stale 409.
    let (st, handle) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/locator/handle"),
        Some(json!({ "selector": "#action-btn", "strict": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "locator handle: {handle}");

    let (st, valid_before) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/handle/valid"),
        Some(handle.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(valid_before["valid"], true);

    let (st, h_insp) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/handle/inspect"),
        Some(handle.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "handle inspect: {h_insp}");
    assert_eq!(h_insp["attributes"]["data-role"], "primary");

    let (st, h_scroll) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/handle/scroll_into_view"),
        Some(handle.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "handle scroll_into_view: {h_scroll}");

    let (st, h_hov) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/handle/hover"),
        Some(json!({ "handle": handle.clone(), "humanize": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "handle hover: {h_hov}");
    assert_eq!(h_hov["hovered"], true);

    let (st, h_clk) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/handle/click"),
        Some(json!({ "handle": handle.clone(), "humanize": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "handle click: {h_clk}");
    assert_eq!(h_clk["clicked"], true);

    // Reload `/main` -> handle becomes stale (`valid: false`, inspect/click return `409 stale_element`).
    let (st, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/navigate"),
        Some(json!({ "url": main_url, "max_iterations": 5 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, valid_after) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/handle/valid"),
        Some(handle.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(valid_after["valid"], false);

    let (st, stale_insp) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/handle/inspect"),
        Some(handle.clone()),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::CONFLICT,
        "stale handle inspect: {stale_insp}"
    );
    assert_eq!(stale_insp["error"]["code"], "stale_element");

    let (st, stale_clk) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/handle/click"),
        Some(json!({ "handle": handle.clone(), "humanize": false })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "stale handle click: {stale_clk}");
    assert_eq!(stale_clk["error"]["code"], "stale_element");

    // 5. Multi-tab `tab_id` routing over REST: open tab-2 on `/tab2` (becomes active)
    //    and verify tab-1 vs tab-2 endpoints stay cleanly isolated.
    let (st, tab2) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs"),
        Some(json!({ "url": tab2_url, "activate": true })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "create tab2: {tab2}");
    let tab2_id = tab2["tab_id"].as_str().expect("tab2 id").to_string();

    let (st, t1_eval) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/{tab1_id}/evaluate_json"),
        Some(json!({ "expression": "document.title" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(t1_eval["result"], "Locator Extract Main");

    let (st, t2_ext) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/{tab2_id}/extract"),
        Some(json!({
            "base_selector": ".row",
            "fields": {
                "name": { "selector": ".name", "kind": "text" },
                "score": { "selector": ".score", "kind": "text" }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "tab2 extract: {t2_ext}");
    assert_eq!(t2_ext["items"][0]["name"], "Delta");
    assert_eq!(t2_ext["items"][0]["score"], "99");

    let (st, t1_cnt) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/{tab1_id}/locator/count"),
        Some(json!({ "selector": "article.card" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(t1_cnt["count"], 3);

    let (st, t2_handle) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/{tab2_id}/locator/handle"),
        Some(json!({ "selector": "#tab2-btn" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, t2_clk) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/{tab2_id}/handle/click"),
        Some(json!({ "handle": t2_handle, "humanize": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "tab2 handle click: {t2_clk}");
    assert_eq!(t2_clk["clicked"], true);

    // 6. WebSocket JSON-RPC: exercise all 17 methods over `/ws/instances/{id}` + `tab_id` routing.
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("{ws_base}/ws/instances/{inst_id}"))
        .await
        .expect("connect scoped ws");

    let r = ws_call(
        &mut ws,
        json!({
            "id": "w1",
            "method": "evaluate_json",
            "params": { "tab_id": tab1_id, "expression": "({ tab: document.title })" }
        }),
    )
    .await;
    assert_eq!(r["ok"], true, "ws evaluate_json: {r}");
    assert_eq!(r["result"]["result"]["tab"], "Locator Extract Main");

    let r = ws_call(
        &mut ws,
        json!({
            "id": "w2",
            "method": "extract",
            "params": {
                "tab_id": tab1_id,
                "base_selector": "article.card",
                "fields": { "title": { "selector": "h2", "kind": "text" } }
            }
        }),
    )
    .await;
    assert_eq!(r["ok"], true, "ws extract: {r}");
    assert_eq!(r["result"]["returned_count"], 3);

    let r = ws_call(
        &mut ws,
        json!({
            "id": "w3",
            "method": "locator_count",
            "params": { "tab_id": tab1_id, "query": { "selector": "article.card" } }
        }),
    )
    .await;
    assert_eq!(r["ok"], true);
    assert_eq!(r["result"]["count"], 3);

    let r = ws_call(
        &mut ws,
        json!({
            "id": "w4",
            "method": "locator_inspect",
            "params": { "tab_id": tab1_id, "selector": "article.card", "strict": true }
        }),
    )
    .await;
    assert_eq!(r["ok"], false);
    assert_eq!(r["error"]["code"], "strict_mode_violation");

    let r = ws_call(
        &mut ws,
        json!({
            "id": "w5",
            "method": "locator_scroll_into_view",
            "params": { "tab_id": tab1_id, "query": { "selector": "#far-btn" } }
        }),
    )
    .await;
    assert_eq!(r["ok"], true, "ws locator_scroll_into_view: {r}");

    let r = ws_call(
        &mut ws,
        json!({
            "id": "w6",
            "method": "locator_hover",
            "params": { "tab_id": tab1_id, "query": { "selector": "#action-btn" }, "humanize": false }
        }),
    )
    .await;
    assert_eq!(r["ok"], true, "ws locator_hover: {r}");

    let r = ws_call(
        &mut ws,
        json!({
            "id": "w7",
            "method": "locator_click",
            "params": { "tab_id": tab1_id, "query": { "selector": "#action-btn" }, "humanize": false }
        }),
    )
    .await;
    assert_eq!(r["ok"], true, "ws locator_click: {r}");

    let r = ws_call(
        &mut ws,
        json!({
            "id": "w8",
            "method": "locator_type",
            "params": { "tab_id": tab1_id, "query": { "selector": "#search-input" }, "text": "ws-text", "clear": true, "humanize": false }
        }),
    )
    .await;
    assert_eq!(r["ok"], true, "ws locator_type: {r}");
    assert_eq!(r["result"]["typed_chars"], 7);
    assert_eq!(r["result"]["value_length"], 7);

    let r = ws_call(
        &mut ws,
        json!({
            "id": "w9",
            "method": "locator_press",
            "params": { "tab_id": tab1_id, "query": { "selector": "#search-input" }, "key": "Tab", "humanize": false }
        }),
    )
    .await;
    assert_eq!(r["ok"], true, "ws locator_press: {r}");

    let r = ws_call(
        &mut ws,
        json!({
            "id": "w10",
            "method": "locator_select_option",
            "params": { "tab_id": tab1_id, "query": { "selector": "#region-select" }, "label": "Germany" }
        }),
    )
    .await;
    assert_eq!(r["ok"], true, "ws locator_select_option: {r}");
    assert_eq!(r["result"]["selected_values"], json!(["de"]));

    let r = ws_call(
        &mut ws,
        json!({
            "id": "w11",
            "method": "locator_wait_for",
            "params": { "tab_id": tab1_id, "query": { "selector": "#action-btn" }, "state": "attached", "timeout_ms": 2000 }
        }),
    )
    .await;
    assert_eq!(r["ok"], true, "ws locator_wait_for: {r}");

    let ws_handle_resp = ws_call(
        &mut ws,
        json!({
            "id": "w12",
            "method": "locator_resolve_handle",
            "params": { "tab_id": tab1_id, "query": { "selector": "#action-btn" } }
        }),
    )
    .await;
    assert_eq!(
        ws_handle_resp["ok"], true,
        "ws resolve_handle: {ws_handle_resp}"
    );
    let ws_handle = ws_handle_resp["result"].clone();

    let r = ws_call(
        &mut ws,
        json!({
            "id": "w13",
            "method": "handle_is_valid",
            "params": { "tab_id": tab1_id, "handle": ws_handle.clone() }
        }),
    )
    .await;
    assert_eq!(r["ok"], true);
    assert_eq!(r["result"]["valid"], true);

    let r = ws_call(
        &mut ws,
        json!({
            "id": "w14",
            "method": "handle_inspect",
            "params": { "tab_id": tab1_id, "handle": ws_handle.clone() }
        }),
    )
    .await;
    assert_eq!(r["ok"], true, "ws handle_inspect: {r}");
    assert_eq!(r["result"]["tag_name"], "BUTTON");

    let r = ws_call(
        &mut ws,
        json!({
            "id": "w15",
            "method": "handle_scroll_into_view",
            "params": { "tab_id": tab1_id, "handle": ws_handle.clone() }
        }),
    )
    .await;
    assert_eq!(r["ok"], true, "ws handle_scroll_into_view: {r}");

    let r = ws_call(
        &mut ws,
        json!({
            "id": "w16",
            "method": "handle_hover",
            "params": { "tab_id": tab1_id, "handle": ws_handle.clone(), "humanize": false }
        }),
    )
    .await;
    assert_eq!(r["ok"], true, "ws handle_hover: {r}");

    let r = ws_call(
        &mut ws,
        json!({
            "id": "w17",
            "method": "handle_click",
            "params": { "tab_id": tab1_id, "handle": ws_handle.clone(), "humanize": false }
        }),
    )
    .await;
    assert_eq!(r["ok"], true, "ws handle_click: {r}");

    // Stale handle over WS returns `stale_element` after navigating tab-1.
    let (st, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst_id}/tabs/{tab1_id}/navigate"),
        Some(json!({ "url": main_url, "max_iterations": 5 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let r = ws_call(
        &mut ws,
        json!({
            "id": "w18",
            "method": "handle_inspect",
            "params": { "tab_id": tab1_id, "handle": ws_handle }
        }),
    )
    .await;
    assert_eq!(r["ok"], false);
    assert_eq!(r["error"]["code"], "stale_element");

    let _ = ws.close(None).await;
    server.stop().await;
    fixture_handle.abort();
}
