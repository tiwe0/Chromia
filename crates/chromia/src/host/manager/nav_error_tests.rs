use super::{format_nav_timeout_message, is_budget_timeout_error};
use std::time::Duration;

#[test]
fn budget_timeout_error_matcher_distinguishes_budget_and_transport_errors() {
    assert!(is_budget_timeout_error(
        "navigation timed out after 400ms (initial fetch)"
    ));
    assert!(is_budget_timeout_error(
        "navigation timed out after 15000ms (SPA wait condition not met: selector '#missing')"
    ));
    assert!(is_budget_timeout_error(
        "Navigation Budget Exhausted before iter=1"
    ));
    assert!(!is_budget_timeout_error("connection refused"));
    assert!(!is_budget_timeout_error(
        "DNS lookup failed for example.invalid"
    ));
}

#[test]
fn nav_timeout_message_never_double_nests_timed_out() {
    let msg = format_nav_timeout_message(
        "https://example.com",
        Some(Duration::from_secs(15)),
        "navigation timed out after 14650ms (SPA wait condition not met: selector '#missing')",
    );
    assert_eq!(
        msg,
        "navigation to https://example.com timed out after 15000ms: SPA wait condition not met: selector '#missing'"
    );
    assert_eq!(msg.matches("timed out").count(), 1);

    let build_msg = format_nav_timeout_message(
        "http://127.0.0.1/spin",
        Some(Duration::from_millis(700)),
        "navigation timed out after 700ms (during page build)",
    );
    assert_eq!(
        build_msg,
        "navigation to http://127.0.0.1/spin timed out after 700ms: during page build"
    );
    assert_eq!(build_msg.matches("timed out").count(), 1);

    let fetch_msg = format_nav_timeout_message(
        "http://127.0.0.1/hang",
        Some(Duration::from_millis(250)),
        "navigation timed out after 250ms during initial fetch",
    );
    assert_eq!(
        fetch_msg,
        "navigation to http://127.0.0.1/hang timed out after 250ms: during initial fetch"
    );
    assert_eq!(fetch_msg.matches("timed out").count(), 1);

    let exhausted_msg = format_nav_timeout_message(
        "http://127.0.0.1/zero",
        Some(Duration::ZERO),
        "navigation budget exhausted (0ms)",
    );
    assert_eq!(
        exhausted_msg,
        "navigation to http://127.0.0.1/zero timed out after 0ms"
    );
}
