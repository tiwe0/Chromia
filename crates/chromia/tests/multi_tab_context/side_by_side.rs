//! Tabs of one session share cookies, connections and more, but none of them
//! waits for another.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use chromia::host::{CreateInstanceRequest, CreateTabRequest, InstanceManager};
use futures_util::future::join_all;

use crate::common;

const APP: &str = "<!doctype html><script>
    window.seen = 0;
    window.go = (route) => {
        import(`/${route}.js`).then((chunk) => { seen += chunk.default; });
    };
</script>";

/// Nothing polls the page of a tab between two commands. If its request for a
/// module was the next to get the cookies then, all tabs waited for ever.
#[tokio::test]
async fn tabs_that_import_modules_do_not_hold_each_other_up() {
    const TABS: usize = 6;
    const ROUTES: usize = 20;

    let requests = AtomicUsize::new(0);
    let base = common::serve_raw(move |path| {
        let number = requests.fetch_add(1, Ordering::SeqCst);
        let (kind, body) = match path {
            "/" => ("text/html", APP),
            _ => ("text/javascript", "export default 1"),
        };
        if path != "/" {
            std::thread::sleep(Duration::from_millis(number as u64 % 8));
        }
        let head = format!("200 OK\r\nContent-Type: {kind}\r\nSet-Cookie: a={number}");
        common::raw(&head, body)
    });

    let hosts = InstanceManager::new(1);
    let request = CreateInstanceRequest::default();
    let info = hosts.create_instance(request).await.unwrap();
    let host = hosts.get_instance(&info.instance_id).await.unwrap();

    let use_tab = async |number: usize| {
        let tab = host.create_tab(CreateTabRequest::default()).await.unwrap();
        host.tab_navigate(&tab.tab_id, &base, 1).await.unwrap();
        let evaluate = async |script: &str| host.tab_evaluate(&tab.tab_id, script).await.unwrap();
        for route in 0..ROUTES {
            evaluate(&format!("go('{number}-{route}')")).await;
            for _ in 0..4 {
                evaluate("seen").await;
            }
        }
        while evaluate("seen").await != ROUTES.to_string() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let all = join_all((0..TABS).map(use_tab));
    let limit = Duration::from_secs(20);
    let is_over = tokio::time::timeout(limit, all).await.is_ok();
    if !is_over {
        // Tabs that wait for ever would not close either.
        std::mem::forget((host, hosts));
    }
    assert!(is_over);
}
