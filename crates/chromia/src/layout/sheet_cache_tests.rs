use super::*;
use crate::net::cookies::CookieJar;

/// A cache that one session uses.
struct Own {
    cache: SheetCache,
    session: Session,
}

impl Own {
    fn with_limits(entries: usize, bytes: usize, single_bytes: usize) -> Self {
        Self {
            cache: SheetCache::with_limits(entries, bytes, single_bytes),
            session: Session::new(),
        }
    }

    fn get_or_parse(&mut self, css_text: &str) -> Arc<ParsedStylesheet> {
        self.cache.get_or_parse(css_text, &self.session)
    }

    fn stats(&self) -> SheetCacheStats {
        self.cache.stats()
    }
}

#[test]
fn lru_evicts_by_entry_count_and_promotes_hits() {
    let mut cache = Own::with_limits(2, 1024 * 1024, 1024 * 1024);
    let a1 = cache.get_or_parse(".a { color: red; }");
    let _b1 = cache.get_or_parse(".b { color: blue; }");
    assert_eq!(cache.stats().entries, 2);
    assert_eq!(cache.stats().misses, 2);

    let a2 = cache.get_or_parse(".a { color: red; }");
    assert!(Arc::ptr_eq(&a1, &a2));
    assert_eq!(cache.stats().hits, 1);

    let _c1 = cache.get_or_parse(".c { color: green; }");
    assert_eq!(cache.stats().entries, 2);
    assert_eq!(cache.stats().evictions, 1);

    let a3 = cache.get_or_parse(".a { color: red; }");
    assert!(Arc::ptr_eq(&a1, &a3));
    assert_eq!(cache.stats().hits, 2);

    let misses_before = cache.stats().misses;
    let _b2 = cache.get_or_parse(".b { color: blue; }");
    assert_eq!(cache.stats().misses, misses_before + 1);
}

#[test]
fn lru_enforces_byte_budget_and_skips_oversized_single_sheet() {
    let one = SheetCache::with_limits(1, usize::MAX, usize::MAX)
        .get_or_parse(".s0 { color: red; width: 0px; }", &Session::new())
        .bytes;
    let budget = 4 * one;
    let mut cache = Own::with_limits(64, budget, 2 * one);
    for i in 0..8 {
        let css = format!(".s{i} {{ color: red; width: {}px; }}", i * 10);
        let _ = cache.get_or_parse(&css);
    }
    assert!(cache.stats().bytes <= budget);
    assert!(cache.stats().entries < 8);
    assert!(cache.stats().evictions >= 1);

    let before = cache.stats();
    let huge = format!(".big {{ content: \"{}\"; }}", "x".repeat(one));
    let parsed = cache.get_or_parse(&huge);
    assert_eq!(parsed.items.len(), 1);
    assert_eq!(cache.stats().entries, before.entries);
    assert_eq!(cache.stats().evictions, before.evictions);
}

/// The text is the smallest part of these.
#[test]
fn every_part_of_a_selector_has_its_weight() {
    let component = size_of::<crate::css_selectors::ast::Component>();
    let selectors = [
        "a ".repeat(1000),
        format!(":not({})", "a ".repeat(1000)),
        format!(":is({})", vec!["a"; 1000].join(",")),
        format!(":has({})", vec!["a"; 1000].join(",")),
        format!("li:nth-child(2n of {})", vec!["a"; 1000].join(",")),
    ];
    for selector in selectors {
        let css = format!("{selector}{{color:red}}");
        let sheet = parse_stylesheet(&css, 0);
        assert!(sheet.bytes > css.len() + 1000 * component, "{selector:.20}");
    }
}

/// However often it stands in a sheet, and wherever.
#[test]
fn a_declaration_is_read_once() {
    let css = "a{width:1px;color:red}@media x{b{color:red;width:1px}}";
    let sheet = parse_stylesheet(css, 0);
    let [
        ParsedSheetItem::Style(a),
        ParsedSheetItem::Media { items, .. },
    ] = &sheet.items[..]
    else {
        panic!("two items: {:?}", sheet.items);
    };
    let [ParsedSheetItem::Style(b)] = &items[..] else {
        panic!("one rule: {items:?}");
    };
    assert!(Arc::ptr_eq(&a.decls[0], &b.decls[1]));
    assert!(Arc::ptr_eq(&a.decls[1], &b.decls[0]));
    let [a, b] = [a, b].map(|rule| match &rule.layout_decls[..] {
        [width] => &width.action,
        other => panic!("one declaration: {other:?}"),
    });
    assert!(Arc::ptr_eq(a, b));
}

#[test]
fn what_rules_share_has_its_weight_once() {
    let long = "x".repeat(10_000);
    let css = format!("a{{content:'{long}'}}").repeat(100);
    let beside_the_text = parse_stylesheet(&css, 0).bytes - css.len();
    assert!(beside_the_text > long.len(), "{beside_the_text}");
    assert!(beside_the_text < 10 * long.len(), "{beside_the_text}");
}

#[test]
fn a_session_does_not_see_what_few_others_have_loaded() {
    let jars: Vec<_> = (0..ENOUGH_SESSIONS + 1)
        .map(|_| Arc::new(Mutex::new(CookieJar::default())))
        .collect();
    let mut cache = SheetCache::with_limits(8, 1 << 20, 1 << 20);
    let mut first = None;
    for (number, jar) in jars.iter().enumerate() {
        let session = Arc::downgrade(jar);
        let sheet = cache.get_or_parse("a { color: red }", &session);
        let stats = cache.stats();
        assert_eq!(stats.misses, ENOUGH_SESSIONS.min(number + 1) as u64);
        assert_eq!(stats.entries, 1);
        let first = first.get_or_insert_with(|| Arc::clone(&sheet));
        assert!(Arc::ptr_eq(first, &sheet), "it is in memory only once");

        let _ = cache.get_or_parse("a { color: red }", &session);
        assert_eq!(cache.stats().misses, stats.misses, "its own sheet");
    }
}

#[test]
fn a_session_parses_a_sheet_once_at_a_time() {
    let css = "a { color: red }";
    let hash = hash_of(css);
    let (session, other) = (Session::new(), Arc::new(Mutex::new(CookieJar::default())));
    let other = Arc::downgrade(&other);
    let mut cache = SheetCache::with_limits(8, 1 << 20, 1 << 20);
    let mut work = |session: &Session| match cache.find(hash, css, session) {
        Found::Work(work) => work,
        Found::Sheet(_) => panic!("nobody has parsed it"),
    };
    let [first, second, third] = [&session, &session, &other].map(&mut work);
    assert!(Arc::ptr_eq(&first, &second), "two tabs share the work");
    assert!(!Arc::ptr_eq(&first, &third), "another session does its own");

    let sheet = cache.finish(parse_stylesheet(css, hash), &session);
    let Found::Sheet(found) = cache.find(hash, css, &session) else {
        panic!("it is there now");
    };
    assert!(Arc::ptr_eq(&sheet, &found));
    let Found::Work(still_third) = cache.find(hash, css, &other) else {
        panic!("another session must not see it");
    };
    assert!(Arc::ptr_eq(&third, &still_third));
}
