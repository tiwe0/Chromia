//! What one page costs: wall time, CPU time and memory, as one JSON line.
//!
//! ```text
//! cargo run --release -p chromia --example page_cost -- <url> [cold|hold] [n]
//! ```
//!
//! - `cold` (default): navigate to `url` `n` times, a fresh `Page` each time.
//!   Reports the median and the CPU time per page.
//! - `hold`: open `n` pages, one OS thread each as the host layer does, keep
//!   them all alive, and report the memory each additional page adds.
//!
//! Memory is what the operating system charges the process for: the physical
//! footprint on macOS, the proportional set size (PSS) on Linux. Unlike RSS,
//! neither counts shared pages twice, so numbers can be compared with a
//! multi-process browser.

use std::sync::{Arc, Barrier, mpsc};
use std::time::{Duration, Instant};

use chromia::Page;
use chromia::stealth::presets::chrome_160_macos;

/// Same stack size as the host layer's tab threads.
const TAB_STACK: usize = 64 * 1024 * 1024;

fn main() {
    let mut args = std::env::args().skip(1);
    let url = args.next().expect("usage: page_cost <url> [cold|hold] [n]");
    let mode = args.next().unwrap_or_else(|| "cold".to_string());
    let n: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(10);

    let report = match mode.as_str() {
        "cold" => cold(&url, n),
        "hold" => hold(&url, n),
        other => panic!("unknown mode {other}"),
    };
    println!("{report}");
}

/// Navigate `n` times, a fresh page each time.
fn cold(url: &str, n: usize) -> serde_json::Value {
    let url = url.to_string();
    on_tab_thread(move || {
        // The first page also starts V8 and builds or loads the snapshot.
        let first = Instant::now();
        let bytes = block_on(navigate(&url)).content().len();
        let first_ms = ms(first.elapsed());

        let cpu_before = cpu_time();
        let mut walls: Vec<f64> = (0..n)
            .map(|_| {
                let t = Instant::now();
                drop(block_on(navigate(&url)));
                ms(t.elapsed())
            })
            .collect();
        let cpu = cpu_time() - cpu_before;
        walls.sort_by(f64::total_cmp);

        serde_json::json!({
            "mode": "cold",
            "pages": n,
            "html_bytes": bytes,
            "first_ms": round(first_ms),
            "median_ms": round(walls[n / 2]),
            "min_ms": round(walls[0]),
            "max_ms": round(walls[n - 1]),
            "cpu_ms_per_page": round(ms(cpu) / n as f64),
            "peak_memory_mb": round(memory_mb().1),
        })
    })
}

/// Hold `n` pages open at once and report what each one adds.
fn hold(url: &str, n: usize) -> serde_json::Value {
    // One page first, so the process-wide cost (V8, snapshot, fonts) is not
    // charged to the pages measured below.
    let base_url = url.to_string();
    on_tab_thread(move || drop(block_on(navigate(&base_url))));
    let base = memory_mb().0;

    let release = Arc::new(Barrier::new(n + 1));
    let (ready_tx, ready_rx) = mpsc::channel();
    let tabs: Vec<_> = (0..n)
        .map(|_| {
            let (url, release, ready) = (url.to_string(), release.clone(), ready_tx.clone());
            let tab = std::thread::Builder::new()
                .stack_size(TAB_STACK)
                .spawn(move || {
                    let page = block_on(navigate(&url));
                    ready.send(()).expect("main thread is waiting");
                    release.wait();
                    drop(page);
                })
                .expect("spawn tab thread");
            // Open one after the other: this measures memory, not contention.
            ready_rx.recv().expect("tab loaded");
            tab
        })
        .collect();

    std::thread::sleep(Duration::from_millis(500));
    let held = memory_mb().0;
    release.wait();
    for tab in tabs {
        tab.join().expect("tab thread");
    }

    serde_json::json!({
        "mode": "hold",
        "pages": n,
        "process_base_mb": round(base),
        "total_mb": round(held),
        "mb_per_page": round((held - base) / n as f64),
    })
}

async fn navigate(url: &str) -> Page {
    Page::navigate(url, chrome_160_macos(), 1)
        .await
        .expect("navigation failed")
}

fn on_tab_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(TAB_STACK)
        .spawn(f)
        .expect("spawn tab thread")
        .join()
        .expect("tab thread")
}

/// `Page` is `!Send`: drive it on a current-thread runtime with a `LocalSet`.
fn block_on<T>(future: impl Future<Output = T>) -> T {
    thread_local! {
        static RUNTIME: tokio::runtime::Runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
    }
    RUNTIME.with(|rt| tokio::task::LocalSet::new().block_on(rt, future))
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn round(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// User plus system CPU time of this process, all threads.
#[cfg(unix)]
fn cpu_time() -> Duration {
    let out = std::process::Command::new("ps")
        .args(["-o", "time=", "-p", &std::process::id().to_string()])
        .output()
        .expect("ps");
    parse_cpu_time(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(not(unix))]
fn cpu_time() -> Duration {
    Duration::ZERO
}

/// Parse `[[dd-]hh:]mm:ss[.cc]` as printed by `ps -o time`.
#[cfg_attr(not(unix), allow(dead_code, reason = "only `ps` output is parsed"))]
fn parse_cpu_time(text: &str) -> Duration {
    let (days, clock) = match text.trim().split_once('-') {
        Some((d, rest)) => (d.parse().unwrap_or(0.0), rest),
        None => (0.0, text.trim()),
    };
    let seconds = clock
        .split(':')
        .fold(0.0, |acc, part| acc * 60.0 + part.parse().unwrap_or(0.0));
    Duration::from_secs_f64(days * 86_400.0 + seconds)
}

/// `(current, peak)` memory of this process in MB.
#[cfg(target_os = "macos")]
fn memory_mb() -> (f64, f64) {
    let out = std::process::Command::new("footprint")
        .args(["-f", "bytes", "-p", &std::process::id().to_string()])
        .output()
        .expect("footprint");
    let text = String::from_utf8_lossy(&out.stdout);
    let field = |key: &str| {
        text.lines()
            .find_map(|l| l.trim().strip_prefix(key))
            .and_then(|rest| rest.split_whitespace().next()?.parse::<f64>().ok())
            .map_or(0.0, |bytes| bytes / 1e6)
    };
    (field("phys_footprint:"), field("phys_footprint_peak:"))
}

#[cfg(target_os = "linux")]
fn memory_mb() -> (f64, f64) {
    let field = |path: &str, key: &str| {
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .find_map(|l| l.strip_prefix(key))
            .and_then(|rest| rest.split_whitespace().next()?.parse::<f64>().ok())
            .map_or(0.0, |kib| kib * 1024.0 / 1e6)
    };
    (
        field("/proc/self/smaps_rollup", "Pss:"),
        field("/proc/self/status", "VmHWM:"),
    )
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn memory_mb() -> (f64, f64) {
    (0.0, 0.0)
}
