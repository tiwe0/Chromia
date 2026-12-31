//! Uniform API error types, JSON extractors, and proxy credential redaction.

use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{FromRequest, FromRequestParts, Json, Query, Request};
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chromia::host::HostError;
use chromia::profile_store::ProfileStoreError;
use chromia::stealth::generator::GeneratorError;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// Standardized error detail payload returned by both REST and WebSocket APIs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorDetail {
    pub code: String,
    pub message: String,
}

/// Uniform REST error response envelope: `{ "error": { "code": "...", "message": "..." } }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorEnvelope {
    pub error: ErrorDetail,
}

/// Application error mapped onto HTTP status codes and uniform JSON error bodies.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("{message}")]
    Custom {
        status: StatusCode,
        code: &'static str,
        message: String,
    },
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self::Custom {
            status,
            code,
            message: message.into(),
        }
    }

    pub fn bad_request(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, message)
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized", message)
    }

    pub fn not_found(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, code, message)
    }

    pub fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code, message)
    }

    pub fn unprocessable(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNPROCESSABLE_ENTITY, code, message)
    }

    pub fn too_many_requests(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, code, message)
    }

    pub fn bad_gateway(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_GATEWAY, code, message)
    }

    pub fn gateway_timeout(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::GATEWAY_TIMEOUT, code, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", message)
    }

    pub fn status(&self) -> StatusCode {
        match self {
            Self::Custom { status, .. } => *status,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::Custom { code, .. } => code,
        }
    }

    pub fn detail(&self) -> ErrorDetail {
        match self {
            Self::Custom { code, message, .. } => ErrorDetail {
                code: (*code).to_string(),
                message: message.clone(),
            },
        }
    }
}

impl From<ProfileStoreError> for ApiError {
    fn from(err: ProfileStoreError) -> Self {
        match err {
            ProfileStoreError::InvalidProfileId(msg) => {
                Self::bad_request("invalid_profile_id", redact_proxy_urls_in_text(&msg))
            }
            ProfileStoreError::InvalidConfig(msg) => {
                Self::bad_request("invalid_config", redact_proxy_urls_in_text(&msg))
            }
            ProfileStoreError::InvalidFingerprint(errs) => Self::unprocessable(
                "invalid_fingerprint",
                format!(
                    "fingerprint validation failed: {}",
                    redact_proxy_urls_in_text(&errs.join("; "))
                ),
            ),
            ProfileStoreError::AlreadyExists(id) => {
                Self::conflict("already_exists", format!("profile '{id}' already exists"))
            }
            ProfileStoreError::NotFound(id) => {
                Self::not_found("not_found", format!("profile '{id}' not found"))
            }
            ProfileStoreError::Io(e) => Self::internal(format!("profile storage I/O error: {e}")),
            ProfileStoreError::Serde(e) => {
                Self::internal(format!("profile serialization error: {e}"))
            }
        }
    }
}

impl From<GeneratorError> for ApiError {
    fn from(err: GeneratorError) -> Self {
        Self::bad_request("fingerprint_generation_failed", err.to_string())
    }
}

impl From<HostError> for ApiError {
    fn from(err: HostError) -> Self {
        match err {
            HostError::Disconnected => Self::internal("browser engine thread disconnected"),
            HostError::NoPage => {
                Self::conflict("no_page", "no active page loaded; call navigate first")
            }
            HostError::Engine(msg) => {
                Self::bad_gateway("engine_error", redact_proxy_urls_in_text(&msg))
            }
            HostError::InstanceNotFound(id) => {
                Self::not_found("not_found", format!("instance '{id}' not found"))
            }
            HostError::InstanceAlreadyExists(id) => {
                Self::conflict("already_exists", format!("instance '{id}' already exists"))
            }
            HostError::MaxInstancesReached(limit) => Self::too_many_requests(
                "capacity_exceeded",
                format!("maximum concurrent instances limit ({limit}) reached"),
            ),
            HostError::TabNotFound(id) => {
                Self::not_found("not_found", format!("tab '{id}' not found"))
            }
            HostError::TooManyTabs(limit) => Self::too_many_requests(
                "too_many_tabs",
                format!("maximum open tabs limit ({limit}) reached"),
            ),
            HostError::InvalidConfig(msg) => {
                Self::bad_request("invalid_config", redact_proxy_urls_in_text(&msg))
            }
            HostError::Proxy(msg) => {
                Self::bad_request("invalid_proxy", redact_proxy_urls_in_text(&msg))
            }
            HostError::GeoProbe(msg) => {
                Self::bad_gateway("geo_probe_failed", redact_proxy_urls_in_text(&msg))
            }
            HostError::ProfileNotFound(id) => {
                Self::not_found("not_found", format!("profile '{id}' not found"))
            }
            HostError::ProfileInUse(id) => Self::conflict(
                "profile_in_use",
                format!("profile '{id}' is already in use by an active or launching instance"),
            ),
            HostError::ProfileStore(msg) => Self::internal(format!(
                "profile store error: {}",
                redact_proxy_urls_in_text(&msg)
            )),
            HostError::NoProfileBound => Self::bad_request(
                "no_profile_bound",
                "instance is not bound to a persistent profile",
            ),
            HostError::Timeout(msg) => {
                Self::gateway_timeout("navigation_timeout", redact_proxy_urls_in_text(&msg))
            }
            HostError::EvaluateTimeout(msg) => {
                Self::gateway_timeout("evaluate_timeout", redact_proxy_urls_in_text(&msg))
            }
            HostError::ElementNotFound(msg) => {
                Self::not_found("element_not_found", redact_proxy_urls_in_text(&msg))
            }
            HostError::FrameNotFound(msg) => {
                Self::not_found("frame_not_found", redact_proxy_urls_in_text(&msg))
            }
            HostError::WaitTimeout(msg) => {
                Self::gateway_timeout("wait_timeout", redact_proxy_urls_in_text(&msg))
            }
            HostError::Cancelled => Self::conflict(
                "navigation_cancelled",
                "navigation cancelled because the instance was destroyed or the request was aborted",
            ),
            HostError::Locator(err) => match err {
                chromia::LocatorError::InvalidQuery(msg)
                | chromia::LocatorError::InvalidOptions(msg) => {
                    Self::bad_request("invalid_config", redact_proxy_urls_in_text(&msg))
                }
                chromia::LocatorError::NotFound(msg) => {
                    Self::not_found("element_not_found", redact_proxy_urls_in_text(&msg))
                }
                chromia::LocatorError::StrictModeViolation { .. } => Self::conflict(
                    "strict_mode_violation",
                    redact_proxy_urls_in_text(&err.to_string()),
                ),
                chromia::LocatorError::StaleElement(msg) => {
                    Self::conflict("stale_element", redact_proxy_urls_in_text(&msg))
                }
                chromia::LocatorError::WaitTimeout(msg) => {
                    Self::gateway_timeout("wait_timeout", redact_proxy_urls_in_text(&msg))
                }
                chromia::LocatorError::Frame(fe) => Self::from(HostError::from(fe)),
                chromia::LocatorError::Engine(msg) => {
                    Self::bad_gateway("engine_error", redact_proxy_urls_in_text(&msg))
                }
            },
            HostError::Extract(err) => match err {
                chromia::ExtractError::InvalidSelector(msg)
                | chromia::ExtractError::InvalidSpec(msg)
                | chromia::ExtractError::LimitExceeded(msg) => {
                    Self::bad_request("invalid_config", redact_proxy_urls_in_text(&msg))
                }
                chromia::ExtractError::MissingAttribute { .. } => Self::bad_request(
                    "invalid_config",
                    redact_proxy_urls_in_text(&err.to_string()),
                ),
                chromia::ExtractError::Frame(fe) => Self::from(HostError::from(fe)),
                chromia::ExtractError::Engine(msg) => {
                    Self::bad_gateway("engine_error", redact_proxy_urls_in_text(&msg))
                }
            },
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = self.status();
        let body = ErrorEnvelope {
            error: self.detail(),
        };
        let mut resp = (status, Json(body)).into_response();
        if status == StatusCode::UNAUTHORIZED {
            resp.headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        resp
    }
}

/// Custom JSON extractor that returns uniform [`ErrorEnvelope`] JSON on parse/type errors
/// instead of axum's default plain-text rejection responses.
#[derive(Debug, Clone, Copy, Default)]
pub struct ApiJson<T>(pub T);

impl<S, T> FromRequest<S> for ApiJson<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(value)) => Ok(Self(value)),
            Err(err) => Err(map_json_rejection(err)),
        }
    }
}

fn map_json_rejection(err: JsonRejection) -> ApiError {
    match err {
        JsonRejection::JsonDataError(e) => {
            ApiError::unprocessable("invalid_json_data", e.body_text())
        }
        JsonRejection::JsonSyntaxError(e) => ApiError::bad_request("invalid_json", e.body_text()),
        JsonRejection::MissingJsonContentType(e) => {
            ApiError::bad_request("missing_content_type", e.body_text())
        }
        JsonRejection::BytesRejection(e) => ApiError::bad_request("invalid_body", e.body_text()),
        other => ApiError::bad_request("invalid_json", other.body_text()),
    }
}

/// Custom query extractor that returns uniform [`ErrorEnvelope`] JSON on malformed query strings.
#[derive(Debug, Clone, Copy, Default)]
pub struct ApiQuery<T>(pub T);

impl<S, T> FromRequestParts<S> for ApiQuery<T>
where
    T: DeserializeOwned + Send,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        match Query::<T>::from_request_parts(parts, state).await {
            Ok(Query(value)) => Ok(Self(value)),
            Err(err) => Err(map_query_rejection(err)),
        }
    }
}

fn map_query_rejection(err: QueryRejection) -> ApiError {
    ApiError::bad_request("invalid_query", err.body_text())
}

/// Redacts embedded credentials from a proxy URL (`scheme://user:pass@host:port` ->
/// `scheme://***@host:port`) without panicking on arbitrary input.
pub fn redact_proxy_url(raw: &str) -> String {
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

/// Redacts an optional proxy URL.
pub fn redact_optional_proxy(raw: Option<&str>) -> Option<String> {
    raw.map(redact_proxy_url)
}

/// Defense-in-depth redaction for free-form error strings: locates any embedded
/// `scheme://user[:pass]@host` URLs and replaces their credentials with `***@`.
pub fn redact_proxy_urls_in_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;

    while let Some(rel) = text[cursor..].find("://") {
        let sep = cursor + rel;
        let scheme_start = text[cursor..sep]
            .rfind(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
            .map(|idx| cursor + idx + 1)
            .unwrap_or(cursor);

        // Preserve any text preceding this URL candidate.
        out.push_str(&text[cursor..scheme_start]);

        // Walk forward until a delimiter that cannot belong to a URL token.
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
    fn redact_proxy_strips_user_and_password() {
        assert_eq!(
            redact_proxy_url("http://alice:s3cr3t@proxy.example.com:8080"),
            "http://***@proxy.example.com:8080"
        );
        assert_eq!(
            redact_proxy_url("socks5://user:p@ss:word@127.0.0.1:1080"),
            "socks5://***@127.0.0.1:1080"
        );
        assert_eq!(
            redact_proxy_url("socks5h://onlyuser@[::1]:1080"),
            "socks5h://***@[::1]:1080"
        );
    }

    #[test]
    fn redact_proxy_preserves_credential_free_urls() {
        assert_eq!(
            redact_proxy_url("http://127.0.0.1:8080"),
            "http://127.0.0.1:8080"
        );
        assert_eq!(
            redact_proxy_url("socks5://127.0.0.1:1080"),
            "socks5://127.0.0.1:1080"
        );
    }

    #[test]
    fn redact_proxy_handles_path_at_sign_safely() {
        assert_eq!(
            redact_proxy_url("http://proxy.local:8080/path@foo"),
            "http://proxy.local:8080/path@foo"
        );
        assert_eq!(
            redact_proxy_url("user:pass@proxy.local:8080"),
            "***@proxy.local:8080"
        );
    }

    #[test]
    fn redact_proxy_urls_in_text_scrubs_embedded_credentials() {
        let msg = r#"unsupported proxy scheme in "ftp://alice:SuperSecret@127.0.0.1:21" (fallback http://bob:p@ss@[::1]:8080)"#;
        let scrubbed = redact_proxy_urls_in_text(msg);
        assert_eq!(
            scrubbed,
            r#"unsupported proxy scheme in "ftp://***@127.0.0.1:21" (fallback http://***@[::1]:8080)"#
        );
        assert!(!scrubbed.contains("SuperSecret"));
        assert!(!scrubbed.contains("alice"));
        assert!(!scrubbed.contains("bob"));
    }

    #[test]
    fn host_timeout_variants_map_to_distinct_504_codes() {
        let nav_err = ApiError::from(HostError::Timeout(
            "navigation to http://127.0.0.1/ timed out after 500ms".to_string(),
        ));
        assert_eq!(nav_err.status(), StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(nav_err.code(), "navigation_timeout");

        let eval_err = ApiError::from(HostError::EvaluateTimeout(
            "evaluate timed out after 250ms".to_string(),
        ));
        assert_eq!(eval_err.status(), StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(eval_err.code(), "evaluate_timeout");

        let not_found_err = ApiError::from(HostError::ElementNotFound(
            "element '#missing' not found".to_string(),
        ));
        assert_eq!(not_found_err.status(), StatusCode::NOT_FOUND);
        assert_eq!(not_found_err.code(), "element_not_found");

        let frame_not_found = ApiError::from(HostError::FrameNotFound(
            "frame not found matching name='missing'".to_string(),
        ));
        assert_eq!(frame_not_found.status(), StatusCode::NOT_FOUND);
        assert_eq!(frame_not_found.code(), "frame_not_found");

        let wait_err = ApiError::from(HostError::WaitTimeout(
            "wait_for timed out after 500ms".to_string(),
        ));
        assert_eq!(wait_err.status(), StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(wait_err.code(), "wait_timeout");

        let strict_err = ApiError::from(HostError::Locator(
            chromia::LocatorError::StrictModeViolation {
                count: 3,
                selector: ".item".to_string(),
            },
        ));
        assert_eq!(strict_err.status(), StatusCode::CONFLICT);
        assert_eq!(strict_err.code(), "strict_mode_violation");

        let stale_err = ApiError::from(HostError::Locator(chromia::LocatorError::StaleElement(
            "document navigated".to_string(),
        )));
        assert_eq!(stale_err.status(), StatusCode::CONFLICT);
        assert_eq!(stale_err.code(), "stale_element");

        let extract_err = ApiError::from(HostError::Extract(chromia::ExtractError::InvalidSpec(
            "empty fields".to_string(),
        )));
        assert_eq!(extract_err.status(), StatusCode::BAD_REQUEST);
        assert_eq!(extract_err.code(), "invalid_config");
    }
}
