use super::*;
use crate::page::Page;
use crate::stealth::presets::chrome_160_macos;
use std::time::Duration;

fn key(n: usize) -> Key {
    Key::new(&n.to_string(), false)
}

fn code(len: usize) -> Option<Arc<[u8]>> {
    Some(vec![0; len].into())
}

/// How often a script came, and whether its code is kept, for each session that
/// has brought it.
fn all_known(script: &str, is_module: bool) -> Vec<(u32, bool)> {
    with_cache(|cache| {
        let known = cache.scripts.get(&Key::new(script, is_module));
        let all = known.into_iter().flat_map(Known::all);
        all.map(|kept| (kept.times, kept.code.is_some())).collect()
    })
}

/// The same for a script of a single session.
fn known(script: &str, is_module: bool) -> Option<(u32, bool)> {
    let known = all_known(script, is_module);
    assert!(known.len() < 2, "{known:?}");
    known.first().copied()
}

/// A script of more than `MIN_LEN` bytes.
fn long(script: &str) -> String {
    format!("{script}\n//{}", "x".repeat(MIN_LEN))
}

fn new_session() -> HttpClient {
    HttpClient::new_isolated(&chrome_160_macos(), None).unwrap()
}

async fn page_of(session: &HttpClient) -> Page {
    let mut page = Page::from_html("<body>", None).await.unwrap();
    page.event_loop().runtime_mut().set_http_client(session);
    page
}

/// A page of `session` that has run `script`.
async fn page_with(session: &HttpClient, script: &str) -> Page {
    let mut page = page_of(session).await;
    let script = serde_json::to_string(script).unwrap();
    let insert = format!(
        "{{
            const script = document.createElement('script');
            script.textContent = {script};
            document.body.append(script);
        }}"
    );
    page.evaluate_async(&insert, Duration::from_secs(5))
        .await
        .unwrap();
    page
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
    let session = Session::new();
    let len = |cache: &Cache| -> usize { cache.scripts.values().map(Known::code_len).sum() };
    for n in 0..4 {
        cache.meet(key(n), &session);
        cache.keep_code(&key(n), &session, code(MAX_CODE_OF_ONE));
    }
    assert_eq!(len(&cache), MAX_CODE);
    cache.meet(key(0), &session);
    cache.meet(key(4), &session);
    cache.keep_code(&key(4), &session, code(10));
    assert_eq!(len(&cache), MAX_CODE_OF_ONE * 3 + 10);
    for (n, is_kept) in [(0, true), (1, false), (2, true), (3, true), (4, true)] {
        assert_eq!(cache.scripts[&key(n)].code_len() > 0, is_kept, "{n}");
    }
    // Its code is kept again after the second time.
    let times = [(); 2].map(|()| cache.meet(key(1), &session).1);
    assert_eq!(times, [1, 2]);
    cache.keep_code(&key(4), &session, code(5));
    cache.keep_code(&key(0), &session, None);
    assert_eq!(len(&cache), MAX_CODE_OF_ONE * 2 + 5);
    cache.keep_code(&key(5), &session, code(5)); // not known
    assert_eq!(len(&cache), MAX_CODE_OF_ONE * 2 + 5);
}

/// One huge script takes nothing from the others, and is not compiled for the
/// cache again and again.
#[test]
fn too_much_code_is_not_kept() {
    let mut cache = Cache::default();
    let session = Session::new();
    cache.meet(key(0), &session);
    cache.keep_code(&key(0), &session, code(5));
    for _ in 0..2 {
        cache.meet(key(1), &session);
    }
    cache.keep_code(&key(1), &session, code(MAX_CODE_OF_ONE + 1));
    assert_eq!(cache.scripts[&key(1)].code_len(), 0);
    assert_eq!(cache.scripts[&key(0)].code_len(), 5);
    assert_eq!(cache.meet(key(1), &session), (None, 3));

    let (module, number) = (Key::new("2", true), 7);
    cache.meet(module, &session);
    cache.kept(module, &session).number = Some(number);
    cache.modules.insert(number, module);
    cache.keep_module_code(number, &vec![0; MAX_CODE_OF_ONE + 1]);
    assert_eq!(cache.scripts[&module].code_len(), 0);
    cache.keep_module_code(number, &[0; 5]);
    assert_eq!(cache.scripts[&module].code_len(), 5);
}

#[test]
fn the_oldest_scripts_make_room() {
    let mut cache = Cache::default();
    let session = Session::new();
    for n in 0..MAX_SCRIPTS {
        cache.meet(key(n), &session);
        cache.share(key(n), &session, "a");
        cache.keep_code(&key(n), &session, None);
    }
    cache.meet(key(0), &session);
    cache.meet(key(MAX_SCRIPTS), &session);
    assert!(cache.scripts.len() <= MAX_SCRIPTS / 2 + 1);
    assert!(cache.scripts.contains_key(&key(0)));
    assert!(!cache.scripts.contains_key(&key(1)));
    let kept = cache.scripts.values().flat_map(Known::all);
    let with_text = kept.filter(|kept| kept.text.is_some()).count();
    assert_eq!(cache.texts.len(), with_text);
}

/// What one session did must not show in another one, unless so many have done
/// the same that it says nothing about any of them.
#[test]
fn sessions_share_only_what_several_have_brought() {
    let mut cache = Cache::default();
    let clients: Vec<HttpClient> = (0..ENOUGH_SESSIONS + 2).map(|_| new_session()).collect();
    let sessions: Vec<Session> = clients.iter().map(HttpClient::session).collect();
    assert!(clients[0].session().ptr_eq(&sessions[0]));
    assert!(!sessions[0].ptr_eq(&sessions[1]));

    let (first, others) = sessions.split_first().unwrap();
    assert_eq!(cache.meet(key(0), first).1, 1);
    assert_eq!(cache.meet(key(0), first).1, 2);
    cache.keep_code(&key(0), first, code(7));
    let text = cache.share(key(0), first, "a").address();
    assert!(cache.meet(key(0), first).0.is_some());

    let (strangers, late) = others.split_at(ENOUGH_SESSIONS - 1);
    for stranger in strangers {
        for times in 1..3 {
            assert_eq!(cache.meet(key(0), stranger), (None, times));
        }
        assert_ne!(cache.share(key(0), stranger, "a").address(), text);
    }
    assert!(cache.meet(key(0), first).0.is_some());
    for session in late {
        assert!(cache.meet(key(0), session).0.is_some());
        assert_eq!(cache.share(key(0), session, "a").address(), text);
    }
    assert_eq!(cache.scripts[&key(0)].code_len(), 7);
}

/// The third page starts from compiled code. Nobody can tell.
#[tokio::test]
async fn code_is_kept_when_a_script_comes_again() {
    let session = new_session();
    for letter in ["a", "é", "中"] {
        let script = long(&format!(
            "function inner() {{ return '{letter}' + new Error().stack.split('\\n').length }}
             window.out = inner() + inner.toString() + (() => 1).toString()"
        ));
        assert_eq!(known(&script, false), None);
        let mut expected = String::new();
        for (times, is_kept) in [(1, false), (2, true), (3, true), (4, true)] {
            let mut page = page_with(&session, &script).await;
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
        let source = module_source(script.clone(), &specifier, None);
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
        module_source("1".to_string(), &specifier, None)
            .code_cache
            .is_none()
    );
}

/// V8 refuses code that it has not made itself, or that is damaged. What it makes
/// instead takes the place of it at once.
#[tokio::test]
async fn refused_code_of_a_module_is_replaced() {
    let client = new_session();
    let session = client.session();
    let script = long("window.out = (window.out || 0) + 1");
    let key = Key::new(&script, true);
    for times in 1..=4 {
        let mut page = page_of(&client).await;
        let event_loop = page.event_loop();
        let run = event_loop.eval_module_code("https://a.test/#1", script.clone());
        run.await.unwrap();
        event_loop.run_for(Duration::from_millis(1)).await;
        assert_eq!(page.evaluate("window.out").unwrap(), "1");
        let is_kept = with_cache(|cache| {
            let code = cache.kept(key, &session).code.clone();
            let is_kept = code.as_ref().is_some_and(|code| code[..] != b"damaged"[..]);
            if times == 3 {
                cache.keep_code(&key, &session, Some(b"damaged"[..].into()));
            }
            is_kept
        });
        assert_eq!(is_kept, times > 1, "{times}");
    }
}

/// A page that is used again must not keep the code of the one before in the name
/// of its own session.
#[tokio::test]
async fn code_of_the_last_page_is_forgotten() {
    let session = new_session();
    let script = long("window.out = 1");
    drop(page_with(&session, &script).await);
    let mut page = page_of(&session).await;
    let insert = format!(
        "const script = document.createElement('script');
         script.textContent = {};
         document.body.append(script)",
        serde_json::to_string(&script).unwrap()
    );
    page.evaluate(&insert).unwrap();
    let state = page.event_loop().runtime_mut().op_state();
    assert!(state.borrow().has::<NewCode>());
    page.reset_for_reuse();
    assert!(!state.borrow().has::<NewCode>());
    assert_eq!(known(&script, false), Some((2, false)));
}

#[tokio::test]
async fn pages_share_the_text_of_a_script() {
    let session = new_session();
    for letter in ["a", "中"] {
        let script = long(&format!("var shared = '{letter}'"));
        let users = || {
            with_cache(|cache| {
                let kept = cache.scripts[&Key::new(&script, false)].all().next();
                let text = kept.and_then(|kept| kept.text.as_ref());
                text.map_or(0, |text| {
                    assert!(cache.texts.contains_key(&text.address()));
                    text.users() - 1 // the cache
                })
            })
        };
        let first = page_with(&session, &script).await;
        assert_eq!(users(), 1);
        let second = page_with(&session, &script).await;
        assert_eq!(users(), 2);
        drop(second);
        assert_eq!(users(), 1);
        drop(first);
        assert_eq!(users(), 0, "the text is gone with the last page");
        drop(page_with(&session, &script).await);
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
    let session = new_session();
    let wrong = long("var wrong = ;");
    let throws = long("window.out = 1; throw new Error('a')");
    for _ in 0..3 {
        let mut page = page_with(&session, &wrong).await;
        assert_eq!(page.evaluate("typeof wrong").unwrap(), "undefined");
        let mut page = page_with(&session, &throws).await;
        assert_eq!(page.evaluate("window.out").unwrap(), "1");
    }
    assert_eq!(known(&wrong, false), Some((3, false)));
    assert_eq!(known(&throws, false), Some((3, true)));
}
