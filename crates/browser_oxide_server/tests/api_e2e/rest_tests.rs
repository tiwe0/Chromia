//! Full REST API lifecycle & cross-restart persistence end-to-end tests.

use crate::fixtures::{http_json, spawn_mock_geoip_server, spawn_mock_target_server, TestServer};
use browser_oxide_server::SERVER_VERSION;
use http::{Method, StatusCode};
use serde_json::json;

#[tokio::test]
async fn test_rest_full_lifecycle_and_state_persistence() {
    let (geo_addr, geo_handle) = spawn_mock_geoip_server().await;
    let (target_addr, target_handle) = spawn_mock_target_server().await;
    let geo_url = format!("http://{geo_addr}/geo");

    let mut server = TestServer::start("rest_e2e", 4, None, vec![geo_url.clone()]).await;
    let base = server.base_http();

    // 1. Health check
    let (status, health) = http_json(Method::GET, &format!("{base}/health"), None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(health["status"], "ok");
    assert_eq!(health["version"], SERVER_VERSION);
    assert_eq!(health["active_instances"], 0);
    assert_eq!(health["max_instances"], 4);

    // 2. Deterministic Bayesian fingerprint preview
    let (status, fp1) = http_json(
        Method::POST,
        &format!("{base}/api/v1/fingerprints/generate"),
        None,
        Some(json!({
            "operating_systems": ["macos"],
            "browsers": ["chrome"],
            "seed": 2026
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fp1["seed"], 2026);
    assert_eq!(fp1["profile"]["os_name"], "macOS");

    let (status, fp2) = http_json(
        Method::POST,
        &format!("{base}/api/v1/fingerprints/generate"),
        None,
        Some(json!({
            "operating_systems": ["macos"],
            "browsers": ["chrome"],
            "seed": 2026
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fp1["profile"]["user_agent"], fp2["profile"]["user_agent"]);
    assert_eq!(fp1["profile"]["canvas_seed"], fp2["profile"]["canvas_seed"]);
    assert_eq!(fp1["profile"]["audio_seed"], fp2["profile"]["audio_seed"]);

    // 3. Create profile with Bayesian generator + proxy credentials (verify redaction!)
    let (status, created_profile) = http_json(
        Method::POST,
        &format!("{base}/api/v1/profiles"),
        None,
        Some(json!({
            "id": "e2e-prof-1",
            "name": "E2E Windows Chrome",
            "generate": {
                "operating_systems": ["windows"],
                "browsers": ["chrome"],
                "seed": 9001
            },
            "proxy": "socks5://alice:supersecret@127.0.0.1:19090",
            "auto_calibrate_geo": true,
            "tags": ["e2e", "windows"]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created_profile["id"], "e2e-prof-1");
    assert_eq!(created_profile["seed"], 9001);
    assert_eq!(created_profile["fingerprint"]["os_name"], "Windows");
    assert_eq!(created_profile["proxy"], "socks5://***@127.0.0.1:19090");
    assert!(!created_profile.to_string().contains("supersecret"));

    // 4. List & Get profiles
    let (status, listed) =
        http_json(Method::GET, &format!("{base}/api/v1/profiles"), None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["profiles"][0]["id"], "e2e-prof-1");

    let (status, fetched) = http_json(
        Method::GET,
        &format!("{base}/api/v1/profiles/e2e-prof-1"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched["proxy"], "socks5://***@127.0.0.1:19090");

    // Echoing the redacted `fingerprint` back into PUT while omitting `proxy` must NOT
    // clobber the stored unredacted proxy credentials with literal `"***"`.
    let (status, echoed_update) = http_json(
        Method::PUT,
        &format!("{base}/api/v1/profiles/e2e-prof-1"),
        None,
        Some(json!({ "fingerprint": fetched["fingerprint"] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(echoed_update["proxy"], "socks5://***@127.0.0.1:19090");
    let stored_after_echo = server
        .state
        .store
        .get("e2e-prof-1")
        .expect("load stored profile");
    assert_eq!(
        stored_after_echo.proxy.as_deref(),
        Some("socks5://alice:supersecret@127.0.0.1:19090")
    );
    assert_eq!(
        stored_after_echo.fingerprint.proxy.as_deref(),
        Some("socks5://alice:supersecret@127.0.0.1:19090")
    );

    // 5. Update profile: rename, update tags, and clear proxy so local mock navigation connects directly
    let (status, updated) = http_json(
        Method::PUT,
        &format!("{base}/api/v1/profiles/e2e-prof-1"),
        None,
        Some(json!({
            "name": "E2E Windows Chrome Updated",
            "proxy": null,
            "tags": ["e2e", "updated"],
            "notes": "calibrated via mock geo"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["name"], "E2E Windows Chrome Updated");
    assert!(updated["proxy"].is_null());
    assert_eq!(updated["notes"], "calibrated via mock geo");

    // 6. Launch instance bound to profile with GeoIP auto-calibration via ServerConfig default endpoint
    let (status, inst1) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({
            "profile_id": "e2e-prof-1",
            "auto_calibrate_geo": true
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create instance: {inst1}");
    let inst1_id = inst1["id"].as_str().expect("instance id").to_string();
    assert_eq!(inst1["profile_id"], "e2e-prof-1");
    assert_eq!(inst1["timezone"], "Asia/Tokyo");
    assert_eq!(inst1["language"], "ja-JP");
    assert_eq!(inst1["geo"]["country_code"], "JP");
    assert_eq!(inst1["geo"]["ip"], "203.0.113.77");

    // List & Get instance
    let (status, inst_list) =
        http_json(Method::GET, &format!("{base}/api/v1/instances"), None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(inst_list["total"], 1);
    assert_eq!(inst_list["instances"][0]["id"], inst1_id);

    let (status, inst_info) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/{inst1_id}"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(inst_info["timezone"], "Asia/Tokyo");

    // 7. Navigate to mock target `/app` (sets Set-Cookie, localStorage, IndexedDB)
    let (status, nav1) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst1_id}/navigate"),
        None,
        Some(json!({
            "url": format!("http://{target_addr}/app"),
            "max_iterations": 5
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "navigate: {nav1}");
    assert_eq!(nav1["title"], "E2E App");
    assert_eq!(nav1["is_challenge"], false);

    // Query DOM selectors
    let (status, q_heading) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst1_id}/query"),
        None,
        Some(json!({ "selector": "#heading" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(q_heading["text"], "BrowserOxide E2E");

    let (status, q_idb) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst1_id}/query"),
        None,
        Some(json!({ "selector": "#idb-status" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(q_idb["text"], "written");

    // Verify GeoIP calibration propagated to HTTP Accept-Language + JS Intl/navigator
    let (status, q_lang) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst1_id}/query"),
        None,
        Some(json!({ "selector": "#echo-lang" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        q_lang["text"]
            .as_str()
            .unwrap_or("")
            .to_ascii_lowercase()
            .starts_with("ja"),
        "expected Japanese Accept-Language, got {q_lang}"
    );

    // Evaluate JS: verify timezone/language and write client-side cookie + localStorage
    let (status, eval_tz) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst1_id}/evaluate"),
        None,
        Some(json!({
            "script": "document.cookie = 'client_flag=yes; path=/'; localStorage.setItem('note', 'persisted'); Intl.DateTimeFormat().resolvedOptions().timeZone + '|' + navigator.language"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "evaluate: {eval_tz}");
    assert_eq!(eval_tz["result"], "Asia/Tokyo|ja-JP");

    // 8. Export live state and save to ProfileStore
    let (status, live_state) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/{inst1_id}/state"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let cookies_arr = live_state["cookies"].as_array().expect("cookies array");
    assert!(
        cookies_arr
            .iter()
            .any(|c| c["name"] == "srv_sid" && c["value"] == "alpha99"),
        "expected srv_sid cookie in {live_state}"
    );
    assert!(
        cookies_arr
            .iter()
            .any(|c| c["name"] == "client_flag" && c["value"] == "yes"),
        "expected client_flag cookie in {live_state}"
    );
    assert!(!live_state["local_storage"].as_object().unwrap().is_empty());
    assert!(!live_state["indexed_db"].as_object().unwrap().is_empty());

    let (status, save_resp) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst1_id}/state/save"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(save_resp["saved"], true);
    assert_eq!(save_resp["profile_id"], "e2e-prof-1");

    // Verify duplicate launch for an already-active profile returns 409 profile_in_use
    let (status, dup_inst_err) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({ "profile_id": "e2e-prof-1" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(dup_inst_err["error"]["code"], "profile_in_use");

    // Verify profile cannot be deleted while bound instance is active
    let (status, conflict_err) = http_json(
        Method::DELETE,
        &format!("{base}/api/v1/profiles/e2e-prof-1"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(conflict_err["error"]["code"], "profile_in_use");

    // 9. Destroy instance 1 (persisting state)
    let (status, destroyed) = http_json(
        Method::DELETE,
        &format!("{base}/api/v1/instances/{inst1_id}?save_state=true"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(destroyed["destroyed"], true);
    assert_eq!(destroyed["state_saved"], true);

    // Verify persisted state on profile endpoint
    let (status, disk_state) = http_json(
        Method::GET,
        &format!("{base}/api/v1/profiles/e2e-prof-1/state"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!disk_state["cookies"].as_array().unwrap().is_empty());

    // 10. Relaunch fresh instance 2 from same profile (also testing explicit `geo_probe_url` override)
    //     and verify persisted cookies, localStorage, and IndexedDB
    let (status, inst2) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        None,
        Some(json!({
            "profile_id": "e2e-prof-1",
            "auto_calibrate_geo": true,
            "geo_probe_url": geo_url
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "relaunch instance: {inst2}");
    assert_eq!(inst2["timezone"], "Asia/Tokyo");
    let inst2_id = inst2["id"].as_str().expect("inst2 id").to_string();

    let (status, nav2) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst2_id}/navigate"),
        None,
        Some(json!({
            "url": format!("http://{target_addr}/verify"),
            "max_iterations": 5
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "navigate verify: {nav2}");
    assert_eq!(nav2["title"], "E2E Verify");

    // Server must have received persisted cookies in HTTP Cookie header
    let (status, echo_cookie) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst2_id}/query"),
        None,
        Some(json!({ "selector": "#echo-cookie" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let cookie_str = echo_cookie["text"].as_str().unwrap_or("");
    assert!(
        cookie_str.contains("srv_sid=alpha99") && cookie_str.contains("client_flag=yes"),
        "expected persisted cookies on HTTP request, got '{cookie_str}'"
    );

    // JS localStorage must match
    let (status, eval_ls) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst2_id}/evaluate"),
        None,
        Some(json!({
            "script": "localStorage.getItem('theme') + ':' + localStorage.getItem('note')"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(eval_ls["result"], "dark:persisted");

    // IndexedDB record from session 1 must be readable in session 2
    let (status, q_idb_read) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst2_id}/query"),
        None,
        Some(json!({ "selector": "#idb-read" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        q_idb_read["text"], "admin:42",
        "expected IndexedDB record persisted across relaunch"
    );

    // Test PUT /api/v1/profiles/{id}/state and POST /api/v1/instances/{id}/state/import
    let origin = format!("http://{target_addr}");
    let mut local_storage_map = serde_json::Map::new();
    local_storage_map.insert(origin, json!({ "imported_key": "imported_val" }));
    let import_payload = json!({
        "cookies": [
            {
                "name": "imported_cookie",
                "value": "ok123",
                "domain": "127.0.0.1",
                "path": "/",
                "secure": false,
                "http_only": false,
                "host_only": true
            }
        ],
        "local_storage": local_storage_map,
        "indexed_db": {}
    });
    let (status, import_resp) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst2_id}/state/import"),
        None,
        Some(import_payload.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(import_resp["imported"], true);

    let (status, eval_imported) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/{inst2_id}/evaluate"),
        None,
        Some(json!({ "script": "localStorage.getItem('imported_key')" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(eval_imported["result"], "imported_val");

    // Destroy instance 2
    let (status, _) = http_json(
        Method::DELETE,
        &format!("{base}/api/v1/instances/{inst2_id}?save_state=false"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Replace profile state via PUT
    let (status, put_state_resp) = http_json(
        Method::PUT,
        &format!("{base}/api/v1/profiles/e2e-prof-1/state"),
        None,
        Some(import_payload),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(put_state_resp["saved"], true);
    assert_eq!(put_state_resp["cookies"], 1);

    // 11. Delete profile and confirm 404 on subsequent GET
    let (status, del_prof) = http_json(
        Method::DELETE,
        &format!("{base}/api/v1/profiles/e2e-prof-1"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(del_prof["deleted"], true);

    let (status, missing_prof) = http_json(
        Method::GET,
        &format!("{base}/api/v1/profiles/e2e-prof-1"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(missing_prof["error"]["code"], "not_found");

    server.stop().await;
    geo_handle.abort();
    target_handle.abort();
}
