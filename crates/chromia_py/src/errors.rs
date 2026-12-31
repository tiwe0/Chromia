//! Typed Python exception hierarchy and credential-redacted `HostError` mapping.

use chromia::host::{ExtractError, FrameError, HostError, LocatorError};
use chromia::profile_store::ProfileStoreError;
use pyo3::create_exception;
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;

create_exception!(
    chromia._native,
    ChromiaError,
    PyRuntimeError,
    "Base exception for all Chromia browser engine errors."
);
create_exception!(
    chromia._native,
    NavigationTimeoutError,
    ChromiaError,
    "Raised when a page navigation exceeds its wall-clock timeout."
);
create_exception!(
    chromia._native,
    EvaluateTimeoutError,
    ChromiaError,
    "Raised when JavaScript evaluation exceeds its wall-clock timeout."
);
create_exception!(
    chromia._native,
    WaitTimeoutError,
    ChromiaError,
    "Raised when wait_for() or wait_for_response() times out."
);
create_exception!(
    chromia._native,
    ElementNotFoundError,
    ChromiaError,
    "Raised when a target DOM selector cannot be found."
);
create_exception!(
    chromia._native,
    TabNotFoundError,
    ChromiaError,
    "Raised when referencing a closed or unknown browser tab."
);
create_exception!(
    chromia._native,
    FrameNotFoundError,
    ChromiaError,
    "Raised when a target iframe cannot be found on the page."
);
create_exception!(
    chromia._native,
    StrictModeError,
    ChromiaError,
    "Raised when a strict-mode locator matches more than one element."
);
create_exception!(
    chromia._native,
    StaleElementError,
    ChromiaError,
    "Raised when an ElementHandle no longer refers to its original live DOM element."
);

/// Register all typed Chromia exception classes onto `_native`.
pub(crate) fn register_exceptions(py: Python<'_>, m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("ChromiaError", py.get_type::<ChromiaError>())?;
    m.add(
        "NavigationTimeoutError",
        py.get_type::<NavigationTimeoutError>(),
    )?;
    m.add(
        "EvaluateTimeoutError",
        py.get_type::<EvaluateTimeoutError>(),
    )?;
    m.add("WaitTimeoutError", py.get_type::<WaitTimeoutError>())?;
    m.add(
        "ElementNotFoundError",
        py.get_type::<ElementNotFoundError>(),
    )?;
    m.add("TabNotFoundError", py.get_type::<TabNotFoundError>())?;
    m.add("FrameNotFoundError", py.get_type::<FrameNotFoundError>())?;
    m.add("StrictModeError", py.get_type::<StrictModeError>())?;
    m.add("StaleElementError", py.get_type::<StaleElementError>())?;
    Ok(())
}

/// Map a [`HostError`] to the corresponding typed Python exception while
/// scrubbing any embedded proxy credentials (`scheme://user:pass@host`).
pub(crate) fn host_err_to_py(err: HostError) -> PyErr {
    match err {
        HostError::Timeout(msg) => NavigationTimeoutError::new_err(redact_proxy_urls_in_text(&msg)),
        HostError::EvaluateTimeout(msg) => {
            EvaluateTimeoutError::new_err(redact_proxy_urls_in_text(&msg))
        }
        HostError::WaitTimeout(msg) => WaitTimeoutError::new_err(redact_proxy_urls_in_text(&msg)),
        HostError::ElementNotFound(msg) => {
            ElementNotFoundError::new_err(redact_proxy_urls_in_text(&msg))
        }
        HostError::FrameNotFound(msg) => {
            FrameNotFoundError::new_err(redact_proxy_urls_in_text(&msg))
        }
        HostError::TabNotFound(id) => TabNotFoundError::new_err(format!("tab '{id}' not found")),
        HostError::Disconnected => ChromiaError::new_err("browser engine thread disconnected"),
        HostError::NoPage => ChromiaError::new_err("no active page loaded; call navigate() first"),
        HostError::NoProfileBound => ChromiaError::new_err(
            "browser is not bound to a persistent profile (pass both profile_id and data_dir)",
        ),
        HostError::Cancelled => ChromiaError::new_err(
            "operation cancelled because the browser was closed or the request was aborted",
        ),
        HostError::Locator(err) => locator_err_to_py(err),
        HostError::Extract(err) => extract_err_to_py(err),
        other => ChromiaError::new_err(redact_proxy_urls_in_text(&other.to_string())),
    }
}

fn frame_err_to_py(err: FrameError) -> PyErr {
    match err {
        FrameError::InvalidTarget(msg) | FrameError::InvalidOptions(msg) => {
            PyValueError::new_err(redact_proxy_urls_in_text(&msg))
        }
        other => host_err_to_py(HostError::from(other)),
    }
}

fn locator_err_to_py(err: LocatorError) -> PyErr {
    match err {
        LocatorError::InvalidQuery(msg) | LocatorError::InvalidOptions(msg) => {
            PyValueError::new_err(redact_proxy_urls_in_text(&msg))
        }
        LocatorError::NotFound(msg) => {
            ElementNotFoundError::new_err(redact_proxy_urls_in_text(&msg))
        }
        err @ LocatorError::StrictModeViolation { .. } => {
            StrictModeError::new_err(redact_proxy_urls_in_text(&err.to_string()))
        }
        LocatorError::StaleElement(msg) => {
            StaleElementError::new_err(redact_proxy_urls_in_text(&msg))
        }
        LocatorError::WaitTimeout(msg) => {
            WaitTimeoutError::new_err(redact_proxy_urls_in_text(&msg))
        }
        LocatorError::Frame(frame_err) => frame_err_to_py(frame_err),
        LocatorError::Engine(msg) => ChromiaError::new_err(redact_proxy_urls_in_text(&msg)),
    }
}

fn extract_err_to_py(err: ExtractError) -> PyErr {
    match err {
        ExtractError::InvalidSelector(msg)
        | ExtractError::InvalidSpec(msg)
        | ExtractError::LimitExceeded(msg) => {
            PyValueError::new_err(redact_proxy_urls_in_text(&msg))
        }
        err @ ExtractError::MissingAttribute { .. } => {
            PyValueError::new_err(redact_proxy_urls_in_text(&err.to_string()))
        }
        ExtractError::Frame(frame_err) => frame_err_to_py(frame_err),
        ExtractError::Engine(msg) => ChromiaError::new_err(redact_proxy_urls_in_text(&msg)),
    }
}

/// Map a [`ProfileStoreError`] to a Python exception (invalid IDs/configs to
/// `ValueError`, I/O and storage errors to `ChromiaError`).
pub(crate) fn store_err_to_py(err: ProfileStoreError) -> PyErr {
    match err {
        ProfileStoreError::InvalidProfileId(msg) | ProfileStoreError::InvalidConfig(msg) => {
            PyValueError::new_err(redact_proxy_urls_in_text(&msg))
        }
        ProfileStoreError::InvalidFingerprint(errs) => {
            PyValueError::new_err(redact_proxy_urls_in_text(&errs.join("; ")))
        }
        other => ChromiaError::new_err(redact_proxy_urls_in_text(&other.to_string())),
    }
}

/// Map an arbitrary displayable error into `ChromiaError` with credential scrubbing.
pub(crate) fn display_to_chromia_err<E: std::fmt::Display>(err: E) -> PyErr {
    ChromiaError::new_err(redact_proxy_urls_in_text(&err.to_string()))
}

/// Redact embedded credentials in a single URL (`scheme://user:pass@host:port`
/// -> `scheme://***@host:port`).
fn redact_proxy_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let Some(scheme_pos) = trimmed.find("://") else {
        return match trimmed.rfind('@') {
            Some(at) => format!("***@{}", &trimmed[at + 1..]),
            None => trimmed.to_string(),
        };
    };

    let after_scheme = scheme_pos + 3;
    let rest = &trimmed[after_scheme..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let suffix = &rest[authority_end..];

    match authority.rfind('@') {
        Some(at) => format!(
            "{}***@{}{}",
            &trimmed[..after_scheme],
            &authority[at + 1..],
            suffix
        ),
        None => trimmed.to_string(),
    }
}

/// Defense-in-depth scrubbing of any `scheme://user[:pass]@host` tokens inside
/// free-form error messages so proxy passwords never leak into Python tracebacks.
pub(crate) fn redact_proxy_urls_in_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;

    while let Some(rel) = text[cursor..].find("://") {
        let sep = cursor + rel;
        let scheme_start = text[cursor..sep]
            .rfind(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
            .map(|idx| cursor + idx + 1)
            .unwrap_or(cursor);

        out.push_str(&text[cursor..scheme_start]);

        let after_sep = sep + 3;
        let url_end = text[after_sep..]
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ',' | ';' | '<' | '>' | '\\')
            })
            .map(|idx| after_sep + idx)
            .unwrap_or(text.len());

        let token = &text[scheme_start..url_end];
        out.push_str(&redact_proxy_url(token));
        cursor = url_end;
    }

    out.push_str(&text[cursor..]);
    out
}
