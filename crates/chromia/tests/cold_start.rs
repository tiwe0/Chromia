//! What a page looks like in the first process on a machine, the one that has
//! to build the V8 snapshot itself.

use std::path::Path;
use std::process::Command;

use chromia::Page;

const CHILD: &str = "print_random_numbers";

/// Not a test of its own: V8 starts once per process, so the test below runs
/// this in new processes.
#[tokio::test]
#[ignore = "helper process of math_random_differs_between_cold_starts"]
async fn print_random_numbers() {
    let mut page = Page::from_html("<p>hi</p>", None).await.expect("page");
    let numbers = page
        .evaluate("[Math.random(), Math.random()].join()")
        .expect("evaluate");
    println!("random={numbers}");
}

#[test]
fn math_random_differs_between_cold_starts() {
    assert_ne!(cold_start("first"), cold_start("second"));
}

/// Run the helper in a new process that finds no snapshot on disk.
fn cold_start(name: &str) -> String {
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("cold-start-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&cache).expect("create cache directory");
    let output = Command::new(std::env::current_exe().expect("test binary"))
        .args(["--exact", CHILD, "--ignored", "--nocapture"])
        .env("CHROMIA_SNAPSHOT_CACHE", &cache)
        .output()
        .expect("run helper process");
    let built = cache.read_dir().expect("read cache").next().is_some();
    std::fs::remove_dir_all(&cache).expect("remove cache directory");
    assert!(built, "the helper process should have built the snapshot");

    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .split_once("random=")
        .and_then(|(_, rest)| rest.lines().next())
        .unwrap_or_else(|| panic!("no numbers in: {stdout}"))
        .to_string()
}
