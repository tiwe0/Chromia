use super::parser::{domain_matches, parse_http_date, path_matches};
use super::*;

#[test]
fn set_and_get_cookie() {
    let mut jar = CookieJar::new();
    let url = Url::parse("https://example.com/path").unwrap();
    jar.set_cookies(&url, &["session=abc123; Path=/; Secure".to_string()]);

    let cookies = jar.cookies_for(&url);
    assert_eq!(cookies, Some("session=abc123".to_string()));
}

#[test]
fn no_cookies_for_different_domain() {
    let mut jar = CookieJar::new();
    let url1 = Url::parse("https://example.com/").unwrap();
    let url2 = Url::parse("https://other.com/").unwrap();
    jar.set_cookies(&url1, &["key=val".to_string()]);

    assert!(jar.cookies_for(&url2).is_none());
}

#[test]
fn secure_cookie_not_sent_over_http() {
    let mut jar = CookieJar::new();
    let https_url = Url::parse("https://example.com/").unwrap();
    let http_url = Url::parse("http://example.com/").unwrap();
    jar.set_cookies(&https_url, &["token=secret; Secure".to_string()]);

    assert!(jar.cookies_for(&https_url).is_some());
    assert!(jar.cookies_for(&http_url).is_none());
}

#[test]
fn multiple_cookies() {
    let mut jar = CookieJar::new();
    let url = Url::parse("https://example.com/").unwrap();
    jar.set_cookies(&url, &["a=1".to_string(), "b=2".to_string()]);

    let cookies = jar.cookies_for(&url).unwrap();
    assert!(cookies.contains("a=1"));
    assert!(cookies.contains("b=2"));
}

// ---- RFC 6265 §5.1.4 path matching ----

#[test]
fn path_matches_respects_rfc6265_segment_boundaries() {
    assert!(path_matches("/", "/"));
    assert!(path_matches("/anything", "/"));
    assert!(path_matches("/app", "/app"));
    assert!(path_matches("/app/sub", "/app"));
    assert!(path_matches("/app/sub/deep", "/app"));
    assert!(path_matches("/app/sub", "/app/"));
    assert!(!path_matches("/application", "/app"));
    assert!(!path_matches("/app2/sub", "/app"));
    assert!(!path_matches("/app", "/app/"));

    // End-to-end CookieJar check: Path=/app matches /app and /app/sub, NOT /application.
    let mut jar = CookieJar::new();
    let set_url = Url::parse("https://example.com/app/login").unwrap();
    jar.set_cookies(&set_url, &["scoped=1; Path=/app".to_string()]);

    let exact = Url::parse("https://example.com/app").unwrap();
    let sub = Url::parse("https://example.com/app/sub").unwrap();
    let sibling_prefix = Url::parse("https://example.com/application").unwrap();

    assert_eq!(jar.cookies_for(&exact).as_deref(), Some("scoped=1"));
    assert_eq!(jar.cookies_for(&sub).as_deref(), Some("scoped=1"));
    assert!(
        jar.cookies_for(&sibling_prefix).is_none(),
        "Path=/app must not match /application"
    );
    assert!(
        jar.js_cookies_for(&sibling_prefix).is_none(),
        "js_cookies_for must enforce RFC 6265 path boundaries too"
    );
}

// ---- Domain attribute parsing ----

#[test]
fn domain_attribute_carries_to_parent() {
    // mail-ru repro: e.mail.ru sets Domain=.mail.ru, then
    // mail.ru/?afterReload should receive the cookie.
    let mut jar = CookieJar::new();
    let set_url = Url::parse("https://e.mail.ru/login").unwrap();
    jar.set_cookies(&set_url, &["t=hash; Domain=.mail.ru; Path=/".to_string()]);
    let parent = Url::parse("https://mail.ru/?afterReload").unwrap();
    let got = jar
        .cookies_for(&parent)
        .expect("cookie should be visible on parent domain");
    assert_eq!(got, "t=hash");
}

#[test]
fn domain_attribute_carries_to_sibling_subdomain() {
    // e.mail.ru sets Domain=.mail.ru → also visible on m.mail.ru.
    let mut jar = CookieJar::new();
    let set_url = Url::parse("https://e.mail.ru/").unwrap();
    jar.set_cookies(&set_url, &["t=v; Domain=mail.ru".to_string()]);
    let sibling = Url::parse("https://m.mail.ru/").unwrap();
    assert_eq!(jar.cookies_for(&sibling), Some("t=v".to_string()));
}

#[test]
fn expires_2digit_year_stored_not_deleted() {
    // Ozon (and others) emit `Mon, 31-May-27 …` (abbreviated weekday +
    // 2-digit year). The 4-digit %Y format mis-parsed "27" → year 0027 →
    // epoch-0 → the expiry guard DELETED the cookie, so Ozon's antibot
    // 307-redirect loop never broke. %y must parse 27→2027.
    let ts = parse_http_date("Mon, 31-May-27 00:05:44 GMT");
    assert!(
        ts.is_some() && ts.unwrap() > 1_800_000_000,
        "2-digit future year must parse to 2027 (stored), got {ts:?}"
    );
    // 4-digit and asctime forms still parse.
    assert!(parse_http_date("Wed, 09 Jun 2027 10:18:14 GMT").is_some());
    // Integration: the cookie must be STORED (not deleted) and echoed.
    let mut jar = CookieJar::new();
    let u = Url::parse("https://www.ozon.ru/").unwrap();
    jar.set_cookies(
        &u,
        &["antibot=tok; Expires=Mon, 31-May-27 00:05:44 GMT; Path=/".to_string()],
    );
    assert_eq!(
        jar.cookies_for(&u),
        Some("antibot=tok".to_string()),
        "2027-expiry cookie must be stored, not deleted"
    );
}

#[test]
fn domain_attribute_rejects_unrelated_origin() {
    // RFC 6265 §5.3 step 6: a Set-Cookie with Domain= that isn't a
    // suffix of the request URL is rejected entirely.
    let mut jar = CookieJar::new();
    let set_url = Url::parse("https://e.mail.ru/").unwrap();
    jar.set_cookies(&set_url, &["evil=1; Domain=evil.com".to_string()]);
    let evil = Url::parse("https://evil.com/").unwrap();
    assert!(
        jar.cookies_for(&evil).is_none(),
        "cross-origin Domain= must be rejected"
    );
    // Also not stored under e.mail.ru as a fallback — the cookie is
    // dropped entirely per spec.
    assert!(jar.cookies_for(&set_url).is_none());
}

#[test]
fn host_only_cookie_does_not_carry_to_parent() {
    // Without a Domain= attribute, a Set-Cookie is host-only:
    // visible on e.mail.ru but NOT on mail.ru.
    let mut jar = CookieJar::new();
    let set_url = Url::parse("https://e.mail.ru/").unwrap();
    jar.set_cookies(&set_url, &["s=1".to_string()]);
    let parent = Url::parse("https://mail.ru/").unwrap();
    assert!(
        jar.cookies_for(&parent).is_none(),
        "host-only cookie must not leak to parent"
    );
    // But it IS visible on the exact host that set it.
    assert_eq!(jar.cookies_for(&set_url), Some("s=1".to_string()));
}

#[test]
fn domain_attribute_strips_leading_dot() {
    // RFC 6265 ignores a leading dot on the Domain attribute. Both
    // forms should produce the same storage key.
    let mut jar1 = CookieJar::new();
    let mut jar2 = CookieJar::new();
    let url = Url::parse("https://e.mail.ru/").unwrap();
    jar1.set_cookies(&url, &["t=1; Domain=.mail.ru".to_string()]);
    jar2.set_cookies(&url, &["t=1; Domain=mail.ru".to_string()]);
    let parent = Url::parse("https://mail.ru/").unwrap();
    assert_eq!(jar1.cookies_for(&parent), jar2.cookies_for(&parent));
    assert_eq!(jar1.cookies_for(&parent), Some("t=1".to_string()));
}

#[test]
fn domain_matches_helper() {
    assert!(domain_matches("e.mail.ru", "mail.ru"));
    assert!(domain_matches("mail.ru", "mail.ru"));
    assert!(domain_matches("a.b.c.example.com", "example.com"));
    assert!(domain_matches("e.mail.ru", ".mail.ru")); // leading dot tolerated
    assert!(!domain_matches("mail.ru", "e.mail.ru")); // wrong direction
    assert!(!domain_matches("evilmail.ru", "mail.ru")); // not a suffix at boundary
    assert!(!domain_matches("mail.ru", "evil.com"));
}

// ===== clear_for_domain =====

#[test]
fn clear_for_domain_evicts_exact_and_subdomains() {
    let mut jar = CookieJar::new();
    let twitter = url::Url::parse("https://twitter.com/").unwrap();
    let mobile_twitter = url::Url::parse("https://mobile.twitter.com/").unwrap();
    let x = url::Url::parse("https://x.com/").unwrap();
    let other = url::Url::parse("https://example.com/").unwrap();

    jar.set_cookies(
        &twitter,
        &["guest_id=v1%3A123; Domain=.twitter.com".to_string()],
    );
    jar.set_cookies(&mobile_twitter, &["mobile_pref=dark".to_string()]);
    jar.set_cookies(&x, &["ct0=xyz".to_string()]);
    jar.set_cookies(&other, &["session=abc".to_string()]);

    let evicted = jar.clear_for_domain("twitter.com");

    // 2 stored-domain buckets had to go: ".twitter.com" (set via
    // Domain= attr) and "mobile.twitter.com" (host-only).
    assert_eq!(evicted, 2);
    // x.com and example.com cookies survive.
    assert!(jar.cookies_for(&x).is_some());
    assert!(jar.cookies_for(&other).is_some());
    // Twitter cookies gone — across both subdomains.
    assert!(jar.cookies_for(&twitter).is_none());
    assert!(jar.cookies_for(&mobile_twitter).is_none());
}

#[test]
fn clear_for_domain_no_match_returns_zero() {
    let mut jar = CookieJar::new();
    let twitter = url::Url::parse("https://twitter.com/").unwrap();
    jar.set_cookies(
        &twitter,
        &["guest_id=v1%3A123; Domain=.twitter.com".to_string()],
    );
    // Clearing an unrelated domain should leave the jar untouched.
    let evicted = jar.clear_for_domain("example.com");
    assert_eq!(evicted, 0);
    assert!(jar.cookies_for(&twitter).is_some());
}

#[test]
fn clear_for_domain_ignores_leading_dot_and_case() {
    let mut jar = CookieJar::new();
    let twitter = url::Url::parse("https://twitter.com/").unwrap();
    jar.set_cookies(
        &twitter,
        &["guest_id=v1%3A123; Domain=.twitter.com".to_string()],
    );
    // `.TWITTER.COM` (leading dot + uppercase) must still match.
    let evicted = jar.clear_for_domain(".TWITTER.COM");
    assert_eq!(evicted, 1);
    assert!(jar.cookies_for(&twitter).is_none());
}

// Regression: an Expires-in-the-past
// Set-Cookie deletes the cookie instead of storing an empty-value entry.
// This is the AWS-WAF imdb bug: challenge.js deletes stale `aws-waf-token`
// before setting the real one; the empty `aws-waf-token=` poisoned the
// Cookie header so AWS read an empty token and re-served the 202 stub.
#[test]
fn expired_set_cookie_deletes_instead_of_storing_empty() {
    let imdb = url::Url::parse("https://www.imdb.com/").unwrap();
    let mut jar = CookieJar::new();
    // Mirror AWS-WAF's exact flow: DELETE stale tokens across several
    // domain variants FIRST (jar empty), then SET the real token. The
    // deletes must NOT create empty `aws-waf-token=` entries.
    jar.set_cookies(
        &imdb,
        &[
            "aws-waf-token=; Path=/; Domain=www.imdb.com; Expires=Thu, 01 Jan 1970 00:00:01 GMT"
                .to_string(),
            "aws-waf-token=; Path=/; Domain=imdb.com; Expires=Thu, 01 Jan 1970 00:00:01 GMT"
                .to_string(),
            "aws-waf-token=; Path=/; Expires=Thu, 01 Jan 1970 00:00:01 GMT".to_string(),
        ],
    );
    assert!(
        jar.cookies_for(&imdb).is_none(),
        "deletes on an empty jar must not create empty entries, got {:?}",
        jar.cookies_for(&imdb)
    );
    // Now the real set.
    jar.set_cookies(&imdb, &["aws-waf-token=REALTOKEN123; Path=/".to_string()]);
    let hdr = jar.cookies_for(&imdb).unwrap_or_default();
    assert_eq!(
        hdr, "aws-waf-token=REALTOKEN123",
        "header must carry ONLY the real token (no empty-token poison): '{hdr}'"
    );

    // Max-Age=0 deletes the live token.
    jar.set_cookies(&imdb, &["aws-waf-token=; Path=/; Max-Age=0".to_string()]);
    assert!(
        jar.cookies_for(&imdb).is_none(),
        "Max-Age=0 must remove the cookie entirely"
    );

    // A future Expires keeps the cookie.
    jar.set_cookies(
        &imdb,
        &["sess=keepme; Path=/; Expires=Tue, 01 Jan 2999 00:00:01 GMT".to_string()],
    );
    assert_eq!(jar.cookies_for(&imdb).as_deref(), Some("sess=keepme"));
}

#[test]
fn export_and_import_cookies_round_trip_all_attributes() {
    let mut jar1 = CookieJar::new();
    let sub_url = Url::parse("https://app.example.com/dashboard").unwrap();
    let parent_url = Url::parse("https://example.com/").unwrap();
    let http_url = Url::parse("http://app.example.com/dashboard").unwrap();

    jar1.set_cookies(
        &sub_url,
        &[
            "host_tok=v1; Path=/; HttpOnly; SameSite=Strict".to_string(),
            "dom_tok=v2; Domain=.example.com; Path=/; Secure; SameSite=Lax; Expires=Tue, 01 Jan 2999 00:00:01 GMT".to_string(),
        ],
    );

    let exported = jar1.export_cookies();
    assert_eq!(exported.len(), 2);

    let host_c = exported.iter().find(|c| c.name == "host_tok").unwrap();
    assert!(host_c.host_only);
    assert!(host_c.http_only);
    assert!(!host_c.secure);
    assert_eq!(host_c.domain, "app.example.com");
    assert_eq!(host_c.same_site.as_deref(), Some("Strict"));

    let dom_c = exported.iter().find(|c| c.name == "dom_tok").unwrap();
    assert!(!dom_c.host_only);
    assert!(dom_c.secure);
    assert_eq!(dom_c.domain, "example.com");
    assert_eq!(dom_c.same_site.as_deref(), Some("Lax"));
    assert!(dom_c.expires.is_some());

    // Import into a brand-new jar and verify scoping & attributes match.
    let mut jar2 = CookieJar::new();
    jar2.import_cookies(&exported);

    let sub_hdr = jar2.cookies_for(&sub_url).unwrap();
    assert!(sub_hdr.contains("host_tok=v1"));
    assert!(sub_hdr.contains("dom_tok=v2"));

    // Host-only cookie must NOT leak to parent domain; domain cookie MUST carry.
    assert_eq!(jar2.cookies_for(&parent_url).as_deref(), Some("dom_tok=v2"));
    // Secure cookie must NOT be sent over plain HTTP; non-secure host cookie MUST.
    assert_eq!(jar2.cookies_for(&http_url).as_deref(), Some("host_tok=v1"));

    // Re-exporting produces identical snapshot.
    assert_eq!(jar2.export_cookies(), exported);
}
