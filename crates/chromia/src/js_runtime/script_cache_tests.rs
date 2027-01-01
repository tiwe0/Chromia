use super::*;
use crate::page::Page;
use std::time::Duration;

fn key(n: usize) -> Key {
    Key::new(&n.to_string(), false)
}

fn code(len: usize) -> Option<Arc<[u8]>> {
    Some(vec![0; len].into())
}

/// How often a script came, and whether its code is kept.
fn known(script: &str, is_module: bool) -> Option<(u32, bool)> {
    let cache = cache();
    let known = cache.scripts.get(&Key::new(script, is_module))?;
    Some((known.times, known.code.is_some()))
}

/// A script of more than `MIN_LEN` bytes.
fn long(script: &str) -> String {
    format!("{script}\n//{}", "x".repeat(MIN_LEN))
}

async fn page_with(script: &str) -> Page {
    let html = format!("<body><script>{script}</script>");
    Page::from_html(&html, None).await.unwrap()
}

#[test]
fn a_text_is_as_narrow_as_it_can_be() {
    for (text, is_narrow) in [
        ("abc", true),
        ("é\u{A0}ÿ", true),
        ("aĀ", false),
        ("😀", false),
    ] {
        match Text::new(text) {
            Text::Latin1(bytes) => {
                assert!(is_narrow, "{text}");
                let chars: String = bytes.iter().map(|b| char::from(*b)).collect();
                assert_eq!(chars, text);
            }
            Text::Utf16(units) => {
                assert!(!is_narrow, "{text}");
                assert_eq!(String::from_utf16(&units).unwrap(), text);
            }
        }
    }
}

#[test]
fn the_oldest_code_makes_room() {
    let mut cache = Cache::default();
    for n in 0..3 {
        cache.meet(key(n));
        cache.keep_code(&key(n), code(MAX_CODE / 3));
    }
    assert!(cache.scripts.values().all(|known| known.code.is_some()));
    cache.meet(key(0));
    cache.meet(key(3));
    cache.keep_code(&key(3), code(10));
    assert_eq!(cache.code_len, MAX_CODE / 3 * 2 + 10);
    for (n, is_kept) in [(0, true), (1, false), (2, true), (3, true)] {
        assert_eq!(cache.scripts[&key(n)].code.is_some(), is_kept, "{n}");
    }
    cache.keep_code(&key(3), code(5));
    cache.keep_code(&key(0), None);
    assert_eq!(cache.code_len, MAX_CODE / 3 + 5);
    cache.keep_code(&key(4), code(5)); // not known
    assert_eq!(cache.code_len, MAX_CODE / 3 + 5);
    cache.meet(key(0));
    cache.keep_code(&key(0), code(MAX_CODE + 1)); // alone more than there is room
    assert_eq!(cache.code_len, 0);
}

#[test]
fn the_oldest_scripts_make_room() {
    let mut cache = Cache::default();
    for n in 0..MAX_SCRIPTS {
        cache.meet(key(n));
        cache.share(key(n), "a");
        cache.keep_code(&key(n), code(1));
    }
    cache.meet(key(0));
    cache.meet(key(MAX_SCRIPTS));
    assert!(cache.scripts.len() <= MAX_SCRIPTS / 2 + 1);
    assert!(cache.scripts.contains_key(&key(0)));
    assert!(!cache.scripts.contains_key(&key(1)));
    let count = |has: fn(&Known) -> bool| cache.scripts.values().filter(|known| has(known)).count();
    assert_eq!(cache.code_len, count(|known| known.code.is_some()));
    assert_eq!(cache.texts.len(), count(|known| known.text.is_some()));
}

/// The third page starts from compiled code. Nobody can tell.
#[tokio::test]
async fn code_is_kept_when_a_script_comes_again() {
    for letter in ["a", "é", "中"] {
        let script = long(&format!(
            "function inner() {{ return '{letter}' + new Error().stack.split('\\n').length }}
             window.out = inner() + inner.toString() + (() => 1).toString()"
        ));
        assert_eq!(known(&script, false), None);
        let mut expected = String::new();
        for (times, is_kept) in [(1, false), (2, true), (3, true), (4, true)] {
            let mut page = page_with(&script).await;
            assert_eq!(known(&script, false), Some((times, is_kept)), "{letter}");
            let out = page.evaluate("window.out").unwrap();
            assert!(out.contains(&format!("return '{letter}'")), "{out}");
            if times == 1 {
                expected = out;
            } else {
                assert_eq!(out, expected);
            }
        }
    }
}

#[test]
fn the_code_of_modules_is_kept_too() {
    let script = long("export const answer = 42");
    let specifier = ModuleSpecifier::parse("https://a.test/a.js").unwrap();
    let data = || {
        let source = module_source(script.clone(), &specifier);
        source.code_cache.map(|code| (code.hash, code.data))
    };
    assert_eq!(data(), None);
    let (number, code) = data().unwrap();
    assert_eq!(code, None, "the module is to be compiled");
    keep_module_code(number, b"code");
    assert_eq!(known(&script, true), Some((2, true)));
    assert_eq!(known(&script, false), None);
    assert_eq!(data(), Some((number, Some(Cow::Borrowed(&b"code"[..])))));
    keep_module_code(number + 1, b"of an unknown module");
    assert!(
        module_source("1".to_string(), &specifier)
            .code_cache
            .is_none()
    );
}

#[tokio::test]
async fn pages_share_the_text_of_a_script() {
    for letter in ["a", "中"] {
        let script = long(&format!("var shared = '{letter}'"));
        let users = || {
            let cache = cache();
            let text = cache.scripts[&Key::new(&script, false)].text.as_ref();
            text.map_or(0, |text| {
                assert!(cache.texts.contains_key(&text.address()));
                text.users() - 1 // the cache
            })
        };
        let first = page_with(&script).await;
        assert_eq!(users(), 1);
        let second = page_with(&script).await;
        assert_eq!(users(), 2);
        drop(second);
        assert_eq!(users(), 1);
        drop(first);
        assert_eq!(users(), 0, "the text is gone with the last page");
        drop(page_with(&script).await);
        assert_eq!(users(), 0);
    }
}

#[tokio::test]
async fn workers_start_from_compiled_code_too() {
    let script = long("onmessage = event => postMessage(event.data + 1)");
    let mut page = Page::from_html("", None).await.unwrap();
    for (times, is_kept) in [(1, false), (2, true), (3, true)] {
        let start = format!(
            "{{
                const worker = new Worker(URL.createObjectURL(new Blob([{script:?}])));
                worker.onmessage = event => setTimeout(() => {{
                    window.out = event.data;
                    worker.terminate();
                }}, 50);
                worker.postMessage({times});
            }}"
        );
        page.evaluate_async(&start, Duration::from_secs(5))
            .await
            .unwrap();
        let out = page.evaluate("window.out").unwrap();
        assert_eq!(out, (times + 1).to_string());
        assert_eq!(known(&script, false), Some((times, is_kept)));
    }
}

#[tokio::test]
async fn scripts_that_fail_are_no_problem() {
    let wrong = long("var wrong = ;");
    let throws = long("window.out = 1; throw new Error('a')");
    for _ in 0..3 {
        let mut page = page_with(&wrong).await;
        assert_eq!(page.evaluate("typeof wrong").unwrap(), "undefined");
        let mut page = page_with(&throws).await;
        assert_eq!(page.evaluate("window.out").unwrap(), "1");
    }
    assert_eq!(known(&wrong, false), Some((3, false)));
    assert_eq!(known(&throws, false), Some((3, true)));
}
