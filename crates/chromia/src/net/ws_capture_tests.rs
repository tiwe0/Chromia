use super::*;
use crate::net::capture::NetworkRulesConfig;
use crate::net::policy::NetworkPolicy;
use std::sync::Arc;

#[test]
fn ws_ring_evicts_fifo_truncates_utf8_and_filters_queries() {
    let interceptor = NetworkInterceptor::from_config(NetworkRulesConfig {
        capture_rules: vec![],
        ws_capture_rules: vec![WsCaptureRule {
            id: "feed".into(),
            url_pattern: UrlPattern::Substring("/ws/feed".into()),
            direction: WsDirectionFilter::Both,
            payload_pattern: None,
            max_payload_bytes: 8,
            include_binary: false,
        }],
        policy: NetworkPolicy::default(),
    })
    .unwrap();

    // Binary frame must be ignored when include_binary = false.
    assert_eq!(
        interceptor.record_ws_frame(WsFrameInput {
            tab_id: "tab-1",
            ws_id: 7,
            url: "ws://127.0.0.1/ws/feed",
            direction: WsDirection::Inbound,
            opcode: WsOpcode::Binary,
            payload: &[0x00, 0xFF],
        }),
        None
    );

    for i in 0..(MAX_WS_CAPTURE_ENTRIES + 12) {
        let msg = format!("msg-{i:04}-payload");
        let dir = if i % 2 == 0 {
            WsDirection::Outbound
        } else {
            WsDirection::Inbound
        };
        let seq = interceptor.record_ws_frame(WsFrameInput {
            tab_id: "tab-1",
            ws_id: if i % 3 == 0 { 1 } else { 2 },
            url: "ws://127.0.0.1/ws/feed",
            direction: dir,
            opcode: WsOpcode::Text,
            payload: msg.as_bytes(),
        });
        assert_eq!(seq, Some((i + 1) as u64));
    }

    let all = interceptor.query_ws_frames(&WsCaptureQuery::default());
    assert_eq!(all.len(), MAX_WS_CAPTURE_ENTRIES);
    assert_eq!(all[0].seq, 13);
    assert!(all[0].payload_truncated);
    assert_eq!(all[0].payload.len(), 8);
    assert!(!all[0].is_binary);

    let inbound_ws1 = interceptor.query_ws_frames(&WsCaptureQuery {
        ws_id: Some(1),
        direction: Some(WsDirectionFilter::Inbound),
        limit: Some(5),
        ..Default::default()
    });
    assert_eq!(inbound_ws1.len(), 5);
    assert!(
        inbound_ws1
            .iter()
            .all(|f| f.ws_id == 1 && f.direction == WsDirection::Inbound)
    );

    let drained = interceptor.query_ws_frames(&WsCaptureQuery {
        since_seq: Some(all.last().unwrap().seq - 3),
        drain: true,
        ..Default::default()
    });
    assert_eq!(drained.len(), 3);
    assert_eq!(
        interceptor
            .query_ws_frames(&WsCaptureQuery::default())
            .len(),
        MAX_WS_CAPTURE_ENTRIES - 3
    );
}

#[test]
fn ws_utf8_truncation_preserves_multibyte_boundary_and_binary_base64() {
    let interceptor = NetworkInterceptor::from_config(NetworkRulesConfig {
        capture_rules: vec![],
        ws_capture_rules: vec![WsCaptureRule {
            id: "bin-and-utf8".into(),
            url_pattern: UrlPattern::Substring("/ws".into()),
            direction: WsDirectionFilter::Both,
            payload_pattern: None,
            max_payload_bytes: 5,
            include_binary: true,
        }],
        policy: NetworkPolicy::default(),
    })
    .unwrap();

    // "a€b" = 5 bytes, "a€€" = 7 bytes; truncating to 5 bytes backs up to
    // 4 bytes ("a€"), staying valid UTF-8.
    interceptor.record_ws_frame(WsFrameInput {
        tab_id: "tab-1",
        ws_id: 1,
        url: "ws://127.0.0.1/ws",
        direction: WsDirection::Inbound,
        opcode: WsOpcode::Text,
        payload: "a€€".as_bytes(),
    });
    interceptor.record_ws_frame(WsFrameInput {
        tab_id: "tab-1",
        ws_id: 1,
        url: "ws://127.0.0.1/ws",
        direction: WsDirection::Outbound,
        opcode: WsOpcode::Binary,
        payload: &[0x00, 0xFF, 0x10, 0xAB],
    });

    let frames = interceptor.query_ws_frames(&WsCaptureQuery::default());
    assert_eq!(frames.len(), 2);
    assert!(!frames[0].is_binary);
    assert!(frames[0].payload_truncated);
    assert_eq!(frames[0].payload_text.as_deref(), Some("a€"));
    assert!(frames[1].is_binary);
    assert!(!frames[1].payload_truncated);
    assert!(frames[1].payload_text.is_none());
    assert_eq!(frames[1].payload_base64.as_deref(), Some("AP8Qqw=="));
}

#[test]
fn ws_rule_validation_rejects_oversized_and_invalid_rules() {
    let too_many: Vec<WsCaptureRule> = (0..=MAX_WS_CAPTURE_RULES)
        .map(|i| WsCaptureRule {
            id: format!("r-{i}"),
            url_pattern: UrlPattern::Substring("/ws".into()),
            direction: WsDirectionFilter::Both,
            payload_pattern: None,
            max_payload_bytes: 1024,
            include_binary: false,
        })
        .collect();
    assert!(
        NetworkInterceptor::from_config(NetworkRulesConfig {
            ws_capture_rules: too_many,
            ..Default::default()
        })
        .is_err()
    );

    let too_big = WsCaptureRule {
        id: "huge".into(),
        url_pattern: UrlPattern::Substring("/ws".into()),
        direction: WsDirectionFilter::Both,
        payload_pattern: None,
        max_payload_bytes: HARD_MAX_WS_CAPTURE_PAYLOAD_BYTES + 1,
        include_binary: false,
    };
    assert!(
        NetworkInterceptor::from_config(NetworkRulesConfig {
            ws_capture_rules: vec![too_big],
            ..Default::default()
        })
        .is_err()
    );

    let empty_id = WsCaptureRule {
        id: "   ".into(),
        url_pattern: UrlPattern::Substring("/ws".into()),
        direction: WsDirectionFilter::Both,
        payload_pattern: None,
        max_payload_bytes: 1024,
        include_binary: false,
    };
    assert!(
        NetworkInterceptor::from_config(NetworkRulesConfig {
            ws_capture_rules: vec![empty_id],
            ..Default::default()
        })
        .is_err()
    );

    let dup_a = WsCaptureRule {
        id: "feed".into(),
        url_pattern: UrlPattern::Substring("/ws/a".into()),
        direction: WsDirectionFilter::Both,
        payload_pattern: None,
        max_payload_bytes: 1024,
        include_binary: false,
    };
    let dup_b = WsCaptureRule {
        id: " feed ".into(),
        url_pattern: UrlPattern::Substring("/ws/b".into()),
        direction: WsDirectionFilter::Both,
        payload_pattern: None,
        max_payload_bytes: 1024,
        include_binary: false,
    };
    assert!(
        NetworkInterceptor::from_config(NetworkRulesConfig {
            ws_capture_rules: vec![dup_a, dup_b],
            ..Default::default()
        })
        .is_err()
    );
}

#[tokio::test]
async fn ws_query_and_wait_normalize_untrimmed_or_blank_ids() {
    let interceptor = Arc::new(
        NetworkInterceptor::from_config(NetworkRulesConfig {
            ws_capture_rules: vec![WsCaptureRule {
                id: " feed ".into(),
                url_pattern: UrlPattern::Substring("/ws/feed".into()),
                direction: WsDirectionFilter::Both,
                payload_pattern: None,
                max_payload_bytes: 1024,
                include_binary: false,
            }],
            ..Default::default()
        })
        .unwrap(),
    );

    interceptor.record_ws_frame(WsFrameInput {
        tab_id: "tab-1",
        ws_id: 9,
        url: "ws://127.0.0.1/ws/feed",
        direction: WsDirection::Inbound,
        opcode: WsOpcode::Text,
        payload: b"hello",
    });

    // Trimmed rule_id and whitespace-only tab_id must normalize cleanly.
    let matched = interceptor.query_ws_frames(&WsCaptureQuery {
        rule_id: Some("  feed  ".into()),
        tab_id: Some("   ".into()),
        ..Default::default()
    });
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0].rule_id, "feed");

    // Whitespace-only rule_id on wait_for_ws_frame must act as None (ephemeral waiter).
    let ic_blank = Arc::new(NetworkInterceptor::new());
    let ic_bg = Arc::clone(&ic_blank);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        ic_bg.record_ws_frame(WsFrameInput {
            tab_id: "tab-7",
            ws_id: 3,
            url: "ws://127.0.0.1/ws/ephemeral",
            direction: WsDirection::Inbound,
            opcode: WsOpcode::Text,
            payload: b"pong",
        });
    });
    let hit = ic_blank
        .wait_for_ws_frame(&WaitForWsFrameOptions {
            rule_id: Some("   ".into()),
            tab_id: Some(" tab-7 ".into()),
            url_pattern: Some(UrlPattern::Substring("/ws/ephemeral".into())),
            timeout_ms: Some(1_000),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(hit.payload_text.as_deref(), Some("pong"));
    assert!(!ic_blank.has_ws_capture_interest());
}

#[tokio::test]
async fn wait_for_ws_frame_wakes_race_free_and_cleans_ephemeral_waiter() {
    let interceptor = Arc::new(NetworkInterceptor::new());
    let ic_bg = Arc::clone(&interceptor);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        ic_bg.record_ws_frame(WsFrameInput {
            tab_id: "tab-2",
            ws_id: 42,
            url: "wss://stream.test/v1/ticker",
            direction: WsDirection::Inbound,
            opcode: WsOpcode::Text,
            payload: br#"{"symbol":"BTC","price":99999}"#,
        });
    });

    let hit = interceptor
        .wait_for_ws_frame(&WaitForWsFrameOptions {
            url_pattern: Some(UrlPattern::Glob("*/v1/ticker".into())),
            direction: Some(WsDirectionFilter::Inbound),
            payload_pattern: Some(UrlPattern::Regex(r#""price":\d+"#.into())),
            tab_id: Some("tab-2".into()),
            timeout_ms: Some(2_000),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(hit.seq, 1);
    assert_eq!(hit.ws_id, 42);
    assert_eq!(hit.tab_id, "tab-2");
    assert_eq!(
        hit.payload_text.as_deref(),
        Some(r#"{"symbol":"BTC","price":99999}"#)
    );
    assert!(!interceptor.has_ws_capture_interest());
}
