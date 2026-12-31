//! Typed, credential-redacted error mapping from Chromia engine errors into
//! N-API [`napi::Error`] values with machine-readable `[ERR_CHROMIA_*]` codes.

use chromia::host::{ExtractError, HostError, LocatorError};
use chromia::profile_store::ProfileStoreError;
use napi::{Error, Status};

pub(crate) const CODE_NAVIGATION_TIMEOUT: &str = "ERR_CHROMIA_NAVIGATION_TIMEOUT";
pub(crate) const CODE_EVALUATE_TIMEOUT: &str = "ERR_CHROMIA_EVALUATE_TIMEOUT";
pub(crate) const CODE_WAIT_TIMEOUT: &str = "ERR_CHROMIA_WAIT_TIMEOUT";
pub(crate) const CODE_ELEMENT_NOT_FOUND: &str = "ERR_CHROMIA_ELEMENT_NOT_FOUND";
pub(crate) const CODE_STRICT_MODE_VIOLATION: &str = "ERR_CHROMIA_STRICT_MODE_VIOLATION";
pub(crate) const CODE_STALE_ELEMENT: &str = "ERR_CHROMIA_STALE_ELEMENT";
pub(crate) const CODE_FRAME_NOT_FOUND: &str = "ERR_CHROMIA_FRAME_NOT_FOUND";
pub(crate) const CODE_TAB_NOT_FOUND: &str = "ERR_CHROMIA_TAB_NOT_FOUND";
pub(crate) const CODE_INVALID_CONFIG: &str = "ERR_CHROMIA_INVALID_CONFIG";
pub(crate) const CODE_CLOSED: &str = "ERR_CHROMIA_CLOSED";
pub(crate) const CODE_NO_PAGE: &str = "ERR_CHROMIA_NO_PAGE";
pub(crate) const CODE_CANCELLED: &str = "ERR_CHROMIA_CANCELLED";
pub(crate) const CODE_ENGINE: &str = "ERR_CHROMIA_ENGINE";

/// Format a tagged N-API error carrying a machine-readable `[ERR_CHROMIA_*]`
/// prefix that the JS wrapper converts into a typed `ChromiaError`.
pub(crate) fn coded_err(status: Status, code: &str, msg: &str) -> Error {
    let clean = redact_proxy_urls_in_text(msg);
    Error::new(status, format!("[{code}] {clean}"))
}

/// Construct an `InvalidArg` error with `[ERR_CHROMIA_INVALID_CONFIG]`.
pub(crate) fn invalid_arg(msg: impl AsRef<str>) -> Error {
    coded_err(Status::InvalidArg, CODE_INVALID_CONFIG, msg.as_ref())
}

/// Construct a browser-closed error with `[ERR_CHROMIA_CLOSED]`.
pub(crate) fn closed_err() -> Error {
    coded_err(Status::GenericFailure, CODE_CLOSED, "browser is closed")
}

/// Map a [`HostError`] to a credential-redacted N-API error.
pub(crate) fn host_err_to_napi(err: HostError) -> Error {
    match err {
        HostError::Timeout(msg) => coded_err(Status::GenericFailure, CODE_NAVIGATION_TIMEOUT, &msg),
        HostError::EvaluateTimeout(msg) => {
            coded_err(Status::GenericFailure, CODE_EVALUATE_TIMEOUT, &msg)
        }
        HostError::WaitTimeout(msg) => coded_err(Status::GenericFailure, CODE_WAIT_TIMEOUT, &msg),
        HostError::ElementNotFound(msg) => {
            coded_err(Status::GenericFailure, CODE_ELEMENT_NOT_FOUND, &msg)
        }
        HostError::FrameNotFound(msg) => {
            coded_err(Status::GenericFailure, CODE_FRAME_NOT_FOUND, &msg)
        }
        HostError::TabNotFound(id) => coded_err(
            Status::GenericFailure,
            CODE_TAB_NOT_FOUND,
            &format!("tab '{id}' not found"),
        ),
        HostError::InvalidConfig(msg) => coded_err(Status::InvalidArg, CODE_INVALID_CONFIG, &msg),
        HostError::NoPage => coded_err(
            Status::GenericFailure,
            CODE_NO_PAGE,
            "no active page loaded; call navigate() first",
        ),
        HostError::NoProfileBound => coded_err(
            Status::InvalidArg,
            CODE_INVALID_CONFIG,
            "browser is not bound to a persistent profile (pass both profileId and dataDir)",
        ),
        HostError::Cancelled => coded_err(
            Status::Cancelled,
            CODE_CANCELLED,
            "operation cancelled because the browser was closed or the request was aborted",
        ),
        HostError::Disconnected => coded_err(
            Status::GenericFailure,
            CODE_ENGINE,
            "browser engine thread disconnected",
        ),
        HostError::Locator(err) => match err {
            LocatorError::InvalidQuery(msg) | LocatorError::InvalidOptions(msg) => {
                coded_err(Status::InvalidArg, CODE_INVALID_CONFIG, &msg)
            }
            LocatorError::NotFound(msg) => {
                coded_err(Status::GenericFailure, CODE_ELEMENT_NOT_FOUND, &msg)
            }
            LocatorError::StrictModeViolation { .. } => coded_err(
                Status::GenericFailure,
                CODE_STRICT_MODE_VIOLATION,
                &format!("strict_mode_violation: {err}"),
            ),
            LocatorError::StaleElement(msg) => coded_err(
                Status::GenericFailure,
                CODE_STALE_ELEMENT,
                &format!("stale_element: {msg}"),
            ),
            LocatorError::WaitTimeout(msg) => {
                coded_err(Status::GenericFailure, CODE_WAIT_TIMEOUT, &msg)
            }
            LocatorError::Frame(fe) => host_err_to_napi(HostError::from(fe)),
            LocatorError::Engine(msg) => coded_err(Status::GenericFailure, CODE_ENGINE, &msg),
        },
        HostError::Extract(err) => match err {
            ExtractError::InvalidSelector(msg)
            | ExtractError::InvalidSpec(msg)
            | ExtractError::LimitExceeded(msg) => {
                coded_err(Status::InvalidArg, CODE_INVALID_CONFIG, &msg)
            }
            ExtractError::MissingAttribute { .. } => {
                coded_err(Status::InvalidArg, CODE_INVALID_CONFIG, &err.to_string())
            }
            ExtractError::Frame(fe) => host_err_to_napi(HostError::from(fe)),
            ExtractError::Engine(msg) => coded_err(Status::GenericFailure, CODE_ENGINE, &msg),
        },
        other => coded_err(Status::GenericFailure, CODE_ENGINE, &other.to_string()),
    }
}

/// Map a [`ProfileStoreError`] to an N-API error with credential scrubbing.
pub(crate) fn store_err_to_napi(err: ProfileStoreError) -> Error {
    match err {
        ProfileStoreError::InvalidProfileId(msg) | ProfileStoreError::InvalidConfig(msg) => {
            invalid_arg(msg)
        }
        ProfileStoreError::InvalidFingerprint(errs) => invalid_arg(errs.join("; ")),
        other => coded_err(Status::GenericFailure, CODE_ENGINE, &other.to_string()),
    }
}

/// Map any displayable error into a credential-redacted engine error.
pub(crate) fn display_to_napi<E: std::fmt::Display>(err: E) -> Error {
    coded_err(Status::GenericFailure, CODE_ENGINE, &err.to_string())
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
/// free-form error messages so proxy credentials never leak into JS errors.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_embedded_proxy_credentials() {
        let raw = "connect failed via socks5://alice:s3cr3t@proxy.example:1080/path";
        let clean = redact_proxy_urls_in_text(raw);
        assert!(!clean.contains("alice"));
        assert!(!clean.contains("s3cr3t"));
        assert!(clean.contains("socks5://***@proxy.example:1080/path"));
    }

    #[test]
    fn maps_frame_not_found_to_typed_code() {
        let err = host_err_to_napi(HostError::FrameNotFound(
            "iframe matching selector '#missing' not found".to_string(),
        ));
        assert!(
            err.reason.starts_with("[ERR_CHROMIA_FRAME_NOT_FOUND]"),
            "unexpected reason: {}",
            err.reason
        );
    }

    #[test]
    fn maps_locator_and_extract_errors_to_typed_codes() {
        let strict = host_err_to_napi(HostError::Locator(LocatorError::StrictModeViolation {
            count: 3,
            selector: ".card".to_string(),
        }));
        assert!(
            strict
                .reason
                .starts_with("[ERR_CHROMIA_STRICT_MODE_VIOLATION]"),
            "unexpected reason: {}",
            strict.reason
        );
        assert!(strict.reason.contains("strict_mode_violation"));

        let stale = host_err_to_napi(HostError::Locator(LocatorError::StaleElement(
            "document navigated".to_string(),
        )));
        assert!(
            stale.reason.starts_with("[ERR_CHROMIA_STALE_ELEMENT]"),
            "unexpected reason: {}",
            stale.reason
        );
        assert!(stale.reason.contains("stale_element"));

        let missing = host_err_to_napi(HostError::Locator(LocatorError::NotFound(
            "no match".to_string(),
        )));
        assert!(
            missing
                .reason
                .starts_with("[ERR_CHROMIA_ELEMENT_NOT_FOUND]")
        );

        let extract_attr = host_err_to_napi(HostError::Extract(ExtractError::MissingAttribute {
            field: "href".to_string(),
        }));
        assert_eq!(extract_attr.status, Status::InvalidArg);
        assert!(
            extract_attr
                .reason
                .starts_with("[ERR_CHROMIA_INVALID_CONFIG]")
        );
    }
}
