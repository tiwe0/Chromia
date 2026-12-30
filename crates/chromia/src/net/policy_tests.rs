use super::*;

#[test]
fn allow_patterns_override_block_types_and_block_urls() {
    let policy = NetworkPolicy {
        block_resource_types: vec![ResourceType::Image, ResourceType::Font],
        block_url_patterns: vec![UrlPattern::Glob("https://cdn.example.com/*".into())],
        allow_url_patterns: vec![UrlPattern::Substring("/hero.png".into())],
        mock_responses: vec![MockResponseRule {
            id: "mock-api".into(),
            url_pattern: UrlPattern::Regex(r"/api/v\d+/config$".into()),
            methods: vec!["GET".into()],
            status: 200,
            content_type: Some("application/json".into()),
            headers: HashMap::from([("X-Mock".into(), "1".into())]),
            body: Some(r#"{"ok":true}"#.into()),
            body_base64: None,
        }],
    };
    let compiled = policy.compile().unwrap();

    assert_eq!(
        compiled.decide("GET", "https://cdn.example.com/a.jpg", ResourceType::Image),
        PolicyDecision::Block
    );
    assert_eq!(
        compiled.decide(
            "GET",
            "https://cdn.example.com/hero.png",
            ResourceType::Image
        ),
        PolicyDecision::Allow
    );
    assert_eq!(
        compiled.decide("GET", "https://site.test/app.woff2", ResourceType::Font),
        PolicyDecision::Block
    );
    match compiled.decide(
        "GET",
        "https://site.test/api/v2/config",
        ResourceType::Fetch,
    ) {
        PolicyDecision::Mock(payload) => {
            assert_eq!(payload.rule_id, "mock-api");
            assert_eq!(payload.status, 200);
            assert_eq!(payload.headers.get("x-mock").map(String::as_str), Some("1"));
            assert_eq!(
                payload.headers.get("content-type").map(String::as_str),
                Some("application/json")
            );
            assert_eq!(payload.body, br#"{"ok":true}"#);
        }
        other => panic!("expected Mock, got {other:?}"),
    }
    assert_eq!(
        compiled.decide(
            "POST",
            "https://site.test/api/v2/config",
            ResourceType::Fetch
        ),
        PolicyDecision::Allow
    );
}

#[test]
fn infer_resource_type_handles_hints_and_extensions() {
    assert_eq!(
        infer_resource_type("https://a.test/x", Some("xhr")),
        ResourceType::Xhr
    );
    assert_eq!(
        infer_resource_type("https://a.test/app.mjs?v=1", None),
        ResourceType::Script
    );
    assert_eq!(
        infer_resource_type("https://a.test/site.css", None),
        ResourceType::Stylesheet
    );
    assert_eq!(
        infer_resource_type("https://a.test/pic.webp", None),
        ResourceType::Image
    );
    assert_eq!(
        infer_resource_type("https://a.test/font.woff2", None),
        ResourceType::Font
    );
    assert_eq!(
        infer_resource_type("https://a.test/vid.mp4", None),
        ResourceType::Media
    );
}

#[test]
fn mock_rule_validation_rejects_dual_body_and_crlf() {
    let bad_dual = NetworkPolicy {
        mock_responses: vec![MockResponseRule {
            id: "bad".into(),
            url_pattern: UrlPattern::Substring("/x".into()),
            methods: vec![],
            status: 200,
            content_type: None,
            headers: HashMap::new(),
            body: Some("a".into()),
            body_base64: Some("YQ==".into()),
        }],
        ..Default::default()
    };
    assert!(bad_dual.compile().is_err());

    let bad_hdr = NetworkPolicy {
        mock_responses: vec![MockResponseRule {
            id: "bad-hdr".into(),
            url_pattern: UrlPattern::Substring("/x".into()),
            methods: vec![],
            status: 200,
            content_type: None,
            headers: HashMap::from([("X-Bad".into(), "1\r\nInjected: 2".into())]),
            body: None,
            body_base64: None,
        }],
        ..Default::default()
    };
    assert!(bad_hdr.compile().is_err());
}

#[test]
fn infer_type_from_headers_prioritizes_sec_fetch_dest_over_url_extension() {
    use crate::net::intercept_hooks::infer_type_from_headers;
    let nav_hdrs = vec![
        ("sec-fetch-dest".to_string(), "document".to_string()),
        (
            "accept".to_string(),
            "text/html,application/xhtml+xml".to_string(),
        ),
    ];
    // Direct top-level navigation to .js/.css/.png stays Document (not blocked as Script/Image).
    assert_eq!(
        infer_type_from_headers("https://site.test/static/bundle.js", &nav_hdrs),
        ResourceType::Document
    );
    assert_eq!(
        infer_type_from_headers("https://site.test/photo.png", &nav_hdrs),
        ResourceType::Document
    );
    assert_eq!(
        infer_type_from_headers("https://site.test/articles/42", &nav_hdrs),
        ResourceType::Document
    );
    let style_hdrs = vec![("sec-fetch-dest".to_string(), "style".to_string())];
    assert_eq!(
        infer_type_from_headers("https://site.test/theme?v=2", &style_hdrs),
        ResourceType::Stylesheet
    );
    let script_hdrs = vec![("sec-fetch-dest".to_string(), "script".to_string())];
    assert_eq!(
        infer_type_from_headers("https://site.test/bundle?id=1", &script_hdrs),
        ResourceType::Script
    );
    // Raw callers with no fetch metadata still fall back to URL extension.
    assert_eq!(
        infer_type_from_headers("https://site.test/static/app.css?v=1", &[]),
        ResourceType::Stylesheet
    );
}

#[test]
fn mock_rule_rejects_oversized_base64_before_decode() {
    let huge = NetworkPolicy {
        mock_responses: vec![MockResponseRule {
            id: "huge".into(),
            url_pattern: UrlPattern::Substring("/x".into()),
            methods: vec![],
            status: 200,
            content_type: None,
            headers: HashMap::new(),
            body: None,
            body_base64: Some("A".repeat((MAX_MOCK_BODY_BYTES / 3 + 3) * 4)),
        }],
        ..Default::default()
    };
    assert!(huge.compile().is_err());
}
