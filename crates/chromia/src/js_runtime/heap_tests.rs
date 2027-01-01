use super::*;
use crate::page::Page;
use std::time::Duration;

fn in_use() -> usize {
    IN_USE.load(Ordering::Relaxed)
}

/// Whether `Cargo.toml` and [`HAS_COMPRESSED_POINTERS`] mean the same targets.
#[tokio::test]
async fn pointers_have_the_expected_size() {
    let mut page = Page::from_html("", None).await.unwrap();
    page.collect_garbage();
    let before = page.v8_heap_used_bytes();
    page.evaluate("window.a = Array(1e6).fill({})").unwrap();
    page.collect_garbage();
    let pointer = (page.v8_heap_used_bytes() - before) / 1_000_000;
    assert_eq!(pointer, if HAS_COMPRESSED_POINTERS { 4 } else { 8 });
}

#[tokio::test]
async fn heaps_are_counted_as_long_as_they_exist() {
    let before = in_use();
    let mut page = Page::from_html("", None).await.unwrap();
    let small = in_use() - before;
    assert!((MIB / 2..20 * MIB).contains(&small), "{small}");
    page.evaluate_async("window.a = Array(1e7).fill({})", std::time::Duration::ZERO)
        .await
        .unwrap();
    assert!(in_use() - before > small + 30 * MIB);
    drop(page);
    assert_eq!(in_use(), before);
}

#[tokio::test]
async fn no_page_or_worker_is_created_without_room() {
    if !HAS_COMPRESSED_POINTERS {
        return;
    }
    let limit = |page: &mut Page| {
        let isolate = page.event_loop().runtime_mut().inner().v8_isolate();
        isolate.get_heap_statistics().heap_size_limit()
    };
    let mut page = Page::from_html("", None).await.unwrap();
    assert!(limit(&mut page) >= DEFAULT_HEAP_MAX_MB * MIB);
    drop(page);

    let others = ROOM - MIN_FREE - in_use();
    IN_USE.fetch_add(others, Ordering::Relaxed);
    let mut page = Page::from_html("", None).await.unwrap();
    assert!(limit(&mut page) < 600 * MIB);
    let refused = Page::from_html("", None).await;
    assert!(refused.is_err_and(|error| error.to_string().contains("no room for more scripts")));

    let script = "new Promise((done) => {
        const address = URL.createObjectURL(new Blob(['postMessage(0)']));
        new Worker(address).onmessage = () => done('started');
        setTimeout(done, 1000, 'not started');
    })";
    let limit = Duration::from_secs(5);
    let result = page.evaluate_with_options(script, true, limit).await;
    assert_eq!(result.unwrap(), "not started");
    IN_USE.fetch_sub(others, Ordering::Relaxed);
    let result = page.evaluate_with_options(script, true, limit).await;
    assert_eq!(result.unwrap(), "started");
    drop(page);
    assert!(Page::from_html("", None).await.is_ok());
}

/// What one page takes is missing in all others of the process.
#[tokio::test]
async fn the_largest_page_is_stopped_when_all_together_take_too_much() {
    if !HAS_COMPRESSED_POINTERS {
        return;
    }
    let mut small = Page::from_html("", None).await.unwrap();
    let mut large = Page::from_html("", None).await.unwrap();
    let fill = "window.a = [1, 2, 3, 4].map(() => Array(1e7).fill({})); 1";
    large.evaluate(fill).unwrap();

    let others = MOST - in_use();
    IN_USE.fetch_add(others, Ordering::Relaxed);
    HEAPS.fetch_add(30, Ordering::Relaxed); // 100 MB for each
    let allocate = "let a; for (let i = 0; i < 3e6; i++) a = { i }; 1";
    let of_small = small.evaluate(allocate);
    let of_large = large.evaluate(allocate);
    IN_USE.fetch_sub(others, Ordering::Relaxed);
    HEAPS.fetch_sub(30, Ordering::Relaxed);

    assert_eq!(of_small.unwrap(), "1");
    let error = of_large.unwrap_err().to_string();
    assert!(error.contains("too much of the 4096 MB"), "{error}");
    assert!(large.evaluate("1").is_err());
    assert_eq!(small.evaluate("1").unwrap(), "1");
}
