use super::*;

#[test]
fn strips_mixed_case_self_closing_and_unclosed_scripts() {
    let html = r#"<html><head><title>Test</title><ScRiPt type="module">alert(1)</sCrIpT><script src="x.js"/></head><body><p>Hello</p><script>unclosed_payload()"#;
    let out = sanitize_preview_html(html, Some("https://example.com/page"));
    assert!(!out.to_ascii_lowercase().contains("<script"));
    assert!(!out.contains("alert(1)"));
    assert!(!out.contains("unclosed_payload"));
    assert!(out.contains("<p>Hello</p>"));
    assert!(out.contains(r#"<head><base href="https://example.com/page">"#));
}

#[test]
fn strips_meta_refresh_quoted_and_unquoted() {
    let html = r#"<head><meta charset="utf-8"><META HTTP-EQUIV=Refresh CONTENT="0;url=https://evil.test"><meta http-equiv='refresh' content="1"></head><body>ok</body>"#;
    let out = sanitize_preview_html(html, Some("https://example.com/"));
    assert!(out.contains(r#"<meta charset="utf-8">"#));
    assert!(!out.to_ascii_lowercase().contains("refresh"));
    assert!(out.contains("<body>ok</body>"));
}

#[test]
fn strips_event_handlers_srcdoc_and_dangerous_urls() {
    let html = r#"<body onload=alert(1)><a href="javascript:alert(1)" onClick="steal()">bad</a><a href="java&#x09;script:alert(2)">entity</a><a href="&#106;avascript:alert(3)">dec</a><form action="vbscript:msgbox(1)"><button formaction="data:text/html,<script>1</script>">go</button></form><iframe srcdoc="<script>x</script>" src="https://safe.example/embed"></iframe><a href="https://safe.example/ok">safe</a></body>"#;
    let out = sanitize_preview_html(html, Some("https://example.com/"));
    let lower = out.to_ascii_lowercase();
    assert!(!lower.contains("onload"));
    assert!(!lower.contains("onclick"));
    assert!(!lower.contains("javascript:"));
    assert!(!lower.contains("vbscript:"));
    assert!(!lower.contains("data:text/html"));
    assert!(!lower.contains("srcdoc"));
    assert!(out.contains(r#"href="https://safe.example/ok""#));
    assert!(out.contains(r#"src="https://safe.example/embed""#));
}

#[test]
fn escapes_base_href_and_ignores_header_tag_and_existing_base() {
    let html = r#"<html><header>Top</header><head><base href="javascript:alert(1)"><title>Hi</title></head><body>Main</body></html>"#;
    let tricky_url = r#"https://example.com/a"><script>alert(1)</script>"#;
    let out = sanitize_preview_html(html, Some(tricky_url));
    assert!(!out.contains("javascript:alert(1)"));
    assert!(!out.contains("<script>"));
    // Must NOT inject <base> into <header>
    assert!(out.contains("<header>Top</header>"));
    assert!(out.contains(r#"<head><base href="https://example.com/a"#));
    // Double quotes and angle brackets must be escaped inside attribute value
    assert!(!out.contains(r#"href="https://example.com/a">"#));
}

#[test]
fn prepends_base_when_no_head_and_skips_invalid_base() {
    let out = sanitize_preview_html("<div>fragment</div>", Some("https://example.com/dir/"));
    assert_eq!(
        out,
        r#"<base href="https://example.com/dir/"><div>fragment</div>"#
    );

    let no_base = sanitize_preview_html("<div>ok</div>", Some("javascript:alert(1)"));
    assert_eq!(no_base, "<div>ok</div>");
}

#[test]
fn extract_html_title_decodes_entities() {
    assert_eq!(
        extract_html_title("<html><head><TITLE>A &amp; B</TITLE></head></html>").as_deref(),
        Some("A & B")
    );
}

#[test]
fn handles_abrupt_and_bang_html5_comment_terminators() {
    let html = concat!(
        "<!--><script>alert(1)</script><!-- -->",
        "<!---><script>alert(2)</script><!-- -->",
        "<!-- x --!><img src=\"/ok.png\" onerror=\"alert(3)\"><!-- -->",
        "<p>safe</p>",
    );
    let out = sanitize_preview_html(html, None);
    let lower = out.to_ascii_lowercase();
    assert!(!lower.contains("<script"));
    assert!(!lower.contains("alert("));
    assert!(!lower.contains("onerror"));
    assert!(out.contains(r#"<img src="/ok.png">"#));
    assert!(out.contains("<p>safe</p>"));
}

#[test]
fn strips_semicolonless_and_zero_padded_numeric_entity_urls() {
    let html = concat!(
        r#"<a href="&#106avascript:alert(1)">no-semi-dec</a>"#,
        r#"<a href="&#x6a&#x61vascript:alert(2)">no-semi-hex</a>"#,
        r#"<a href="&#000000000000106;avascript:alert(3)">padded-dec</a>"#,
        r#"<a href="&#x0000000000006A;avascript:alert(4)">padded-hex</a>"#,
        r#"<a href="https://safe.example/ok">safe</a>"#,
    );
    let out = sanitize_preview_html(html, None);
    let lower = out.to_ascii_lowercase();
    assert!(!lower.contains("alert("));
    assert!(!lower.contains("vascript"));
    assert!(out.contains(r#"href="https://safe.example/ok""#));
}

#[test]
fn preserves_rawtext_style_textarea_title_without_truncating_page() {
    let html = concat!(
        r#"<html><head><title>a &lt;script&gt; b</title>"#,
        r#"<style>body::before{content:"<script>"}</style></head>"#,
        r#"<body><textarea><script>foo</textarea>"#,
        r#"<noscript><img src="/x.png" onerror="alert(1)"></noscript>"#,
        r#"<p>Body intact</p></body></html>"#,
    );
    let out = sanitize_preview_html(html, Some("https://example.com/"));
    assert!(out.contains(r#"<style>body::before{content:"\3C script>"}</style>"#));
    assert!(out.contains("<textarea>&lt;script>foo</textarea>"));
    assert!(out.contains("<p>Body intact</p>"));
    // `<noscript>` MUST still be sanitized when scripts are disabled!
    assert!(!out.to_ascii_lowercase().contains("onerror"));
    assert!(out.contains(r#"<noscript><img src="/x.png"></noscript>"#));
}

#[test]
fn unquoted_attribute_quote_does_not_swallow_following_script() {
    let html = r#"<p title=a"b><script>alert(1)</script><span title="c>d">ok</span>"#;
    let out = sanitize_preview_html(html, None);
    assert!(!out.to_ascii_lowercase().contains("<script"));
    assert!(!out.contains("alert(1)"));
    assert!(out.contains(r#"<span title="c>d">ok</span>"#));
}

#[test]
fn valid_base_href_strips_embedded_userinfo() {
    assert_eq!(
        valid_base_href("https://alice:SuperSecret@example.com:8443/app/page?x=1").as_deref(),
        Some("https://example.com:8443/app/page?x=1")
    );
}

#[test]
fn no_text_becomes_markup() {
    let bad = r#"<img src=x onerror=alert(1)>"#;
    for html in [
        format!("<xmp><!--</xmp>{bad}"),
        format!("<style/><!--</style>{bad}"),
        format!("<noembed><!--</noembed>{bad}"),
        format!("<svg><title>{bad}</title></svg>"),
        format!("<svg><style>{bad}</style></svg>"),
        format!("<svg><xmp>{bad}</xmp></svg>"),
        format!("<plaintext><!--{bad}"),
    ] {
        let out = sanitize_preview_html(&html, None);
        // What is left of it is text, where `<` is escaped.
        let tags = out
            .split('<')
            .skip(1)
            .filter_map(|rest| rest.split('>').next());
        assert!(
            tags.clone().all(|tag| !tag.contains("onerror")),
            "{html}: {out}"
        );
    }
}

#[test]
fn css_keeps_its_meaning() {
    let css = r#"@media (width < 600px) { a { background: url("data:image/svg+xml,<svg/>") } }"#;
    let out = sanitize_preview_html(&format!("<style>{css}</style>"), None);
    assert_eq!(
        out,
        format!("<style>{}</style>", css.replace("<svg", "\\3C svg"))
    );
}

/// What is left of `html`, as a browser without scripts reads it.
fn active_content(html: &str) -> Vec<String> {
    let clean = sanitize_preview_html(html, None);
    // Without scripts, the content of `<noscript>` is markup like any other.
    let dom = chromia::html_parser::parse_html(&clean.replace("noscript", "section"));
    let mut found = Vec::new();
    for node in dom.preorder(chromia::dom::NodeId::DOCUMENT) {
        let Some(element) = node.as_element() else {
            continue;
        };
        if matches!(&*element.name.local, "script" | "base") {
            found.push(element.name.local.to_string());
        }
        let names = element.attrs.iter().map(|attr| attr.name.local.to_string());
        found.extend(names.filter(|name| name.starts_with("on") || name == "srcdoc"));
    }
    found
}

#[test]
fn nothing_hides_from_a_tokenizer() {
    for html in [
        r#"<noscript></ a="><script>alert(1)</script>"></noscript>"#,
        r#"<noscript></!a="><img src=x onerror=alert(1)>"></noscript>"#,
        r#"<a=">x</a="><script>alert(1)</script><p title="y">z</p>"#,
        r#"<svg><![CDATA[><p title="]]><img src=x onerror=alert(1)>"></svg>"#,
        r#"<?x a="><img src=x onerror=alert(1)>">"#,
        r#"<img =="  x="><a title=" src=x onerror=alert(1) ">"#,
    ] {
        assert_eq!(active_content(html), [""; 0], "{html}");
    }
}

#[test]
fn nothing_hides_in_random_markup() {
    const PIECES: [&str; 22] = [
        "<",
        "</",
        "<!",
        "<!--",
        "-->",
        "<a",
        " a=\"",
        " =",
        " src=x onerror=alert(1) ",
        "\"",
        ">",
        "<script>",
        "</script>",
        "<style>",
        "</style>",
        "<title>",
        "<svg>",
        "<![CDATA[",
        "]]>",
        "<noscript>",
        "<iframe srcdoc=x>",
        "<img src=x onerror=alert(1)>",
    ];
    let mut random = 1u64;
    for _ in 0..30_000 {
        let pieces = (0..14).map(|_| {
            random = random
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            PIECES[(random >> 33) as usize % PIECES.len()]
        });
        let html: String = pieces.collect();
        assert_eq!(active_content(&html), [""; 0], "{html}");
    }
}

/// These took minutes when every tag was compared with all that follows.
#[test]
fn large_pages_take_no_longer_per_tag() {
    let start = std::time::Instant::now();
    for html in [
        "<br>x".repeat(200_000),
        format!("<noscript>{}</noscript>", "<".repeat(1_000_000)),
        "<a b=\"".repeat(150_000),
    ] {
        sanitize_preview_html(&html, None);
        extract_html_title(&html);
    }
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
}
