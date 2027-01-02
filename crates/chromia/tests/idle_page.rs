//! A page that waits for its next command gives back memory.

use std::time::Duration;

use chromia::host::{CreateInstanceRequest, CreateTabRequest, EngineHandle, InstanceManager};
use chromia::stealth::presets::chrome_160_macos;

mod common;

/// The address of a page with a title.
fn serve() -> String {
    common::serve(|_| "<title>page</title>".into())
}

/// Leaves garbage behind, and a way to see whether it is still there.
const LEAVE: &str = "window.garbage = new WeakRef(new Array(200000).fill(1.5)); document.title";
const IS_GONE: &str = "String(garbage.deref() === undefined)";
const PAUSE: Duration = Duration::from_millis(3500);

#[tokio::test]
async fn a_tab_is_cleaned_up_after_a_while() {
    let hosts = InstanceManager::new(1);
    let request = CreateInstanceRequest::default();
    let info = hosts.create_instance(request).await.unwrap();
    let host = hosts.get_instance(&info.instance_id).await.unwrap();
    let tab = host.create_tab(CreateTabRequest::default()).await.unwrap();
    host.tab_navigate(&tab.tab_id, &serve(), 1).await.unwrap();
    for _ in 0..2 {
        let title = host.tab_evaluate(&tab.tab_id, LEAVE).await.unwrap();
        assert_eq!(title, "page");
        tokio::time::sleep(PAUSE).await;
        let is_gone = host.tab_evaluate(&tab.tab_id, IS_GONE).await.unwrap();
        assert_eq!(is_gone, "true");
    }
}

#[test]
fn a_single_page_is_cleaned_up_after_a_while() {
    let engine = EngineHandle::spawn();
    engine.navigate(&serve(), chrome_160_macos(), 1).unwrap();
    assert_eq!(engine.evaluate(LEAVE).unwrap(), "page");
    std::thread::sleep(PAUSE);
    assert_eq!(engine.evaluate(IS_GONE).unwrap(), "true");
}
