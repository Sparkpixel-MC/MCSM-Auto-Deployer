use crate::state::AppState;
use axum::extract::{Request, State};
use axum::http::{header, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Response};
use axum::Json;
use serde_json::json;
use std::sync::Arc;

use super::session::SessionLookup;
use super::BACKGROUND_MARKER;
use super::{is_public_path, operation_denied_page, session_id_from_headers, short_actor};

/// Requests that merely keep the dashboard's live view going. They must carry
/// a valid session but do not count as user activity for the idle timeout.
/// Header for `fetch`, query parameter for `EventSource`.
fn is_background_request(request: &Request) -> bool {
    let header_marks = request
        .headers()
        .get(BACKGROUND_MARKER)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.trim() == "1");
    header_marks
        || request
            .uri()
            .query()
            .is_some_and(|query| query.split('&').any(|pair| pair == "background=1"))
}

pub async fn require_sso(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path().to_string();
    if is_public_path(&path) {
        return next.run(request).await;
    }
    let l10n = crate::i18n::L10n::new(crate::i18n::negotiate_headers(request.headers()));

    let config = state.config_snapshot();
    if !config.sso.is_configured() {
        return reject(
            &path,
            &l10n,
            StatusCode::FORBIDDEN,
            "sso_not_configured",
            "api.sso_not_configured",
        );
    }

    let Some(session_id) = session_id_from_headers(request.headers()) else {
        return reject(
            &path,
            &l10n,
            StatusCode::UNAUTHORIZED,
            "sso_required",
            "api.sso_required",
        );
    };
    let session = match state
        .auth
        .lookup(&session_id, config.sso.idle_timeout_seconds)
    {
        SessionLookup::Active(session) => session,
        SessionLookup::Idle => {
            state.logs.emit(
                tracing::Level::INFO,
                module_path!(),
                None,
                crate::i18n::Text::new("log.auth.session_idle", &[]),
            );
            return reject(
                &path,
                &l10n,
                StatusCode::UNAUTHORIZED,
                "session_idle",
                "api.session_idle",
            );
        }
        SessionLookup::Expired | SessionLookup::Missing => {
            return reject(
                &path,
                &l10n,
                StatusCode::UNAUTHORIZED,
                "sso_required",
                "api.sso_required",
            )
        }
    };
    let is_write = !matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    );
    // Session bookkeeping only: any signed-in role may report activity.
    let is_session_ping = path == "/api/session";
    if is_write {
        if !is_session_ping {
            if !session.role.can_write() {
                return reject_write(&path, &l10n, &session.csrf, "api.readonly");
            }
            // Tasks and settings (including stored credentials) are admin-only.
            if path == "/api/config" && !session.role.can_configure() {
                return reject_write(&path, &l10n, &session.csrf, "api.admin_required");
            }
        }
        let csrf = request
            .headers()
            .get("x-csrf-token")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        if csrf != session.csrf {
            return reject_csrf(&path, &l10n);
        }
        // Origin is defense-in-depth for browsers. API clients that pass the
        // double-submit CSRF token are still accepted when Origin is absent.
        if let Some(origin) = request
            .headers()
            .get(header::ORIGIN)
            .and_then(|value| value.to_str().ok())
        {
            if !origin_matches(origin, request.headers()) {
                return reject_csrf(&path, &l10n);
            }
        }
        if !is_session_ping {
            state.logs.emit(
                tracing::Level::INFO,
                module_path!(),
                None,
                crate::i18n::Text::new(
                    "log.auth.audit_write",
                    &[
                        ("actor", short_actor(&session.subject).into()),
                        ("method", request.method().to_string().into()),
                        ("path", path.clone().into()),
                    ],
                ),
            );
        }
    }
    if !is_background_request(&request) {
        state.auth.touch(&session_id);
    }
    next.run(request).await
}

fn reject(
    path: &str,
    l10n: &crate::i18n::L10n,
    status: StatusCode,
    code: &str,
    key: &str,
) -> Response {
    if path.starts_with("/api/") {
        return (
            status,
            Json(json!({
                "error": l10n.tr(key),
                "code": code,
            })),
        )
            .into_response();
    }
    html_error(status, super::forbidden_page(l10n))
}

fn reject_csrf(path: &str, l10n: &crate::i18n::L10n) -> Response {
    if path.starts_with("/api/") {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": l10n.tr("api.csrf_invalid"),
                "code": "csrf_invalid",
            })),
        )
            .into_response();
    }
    html_error(StatusCode::FORBIDDEN, super::forbidden_page(l10n))
}

fn html_error(status: StatusCode, body: String) -> Response {
    let mut response = (status, Html(body)).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

fn origin_matches(origin: &str, headers: &axum::http::HeaderMap) -> bool {
    let origin_host = origin
        .split_once("://")
        .and_then(|(_, rest)| rest.split('/').next());
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|value| value.to_str().ok());
    match (origin_host, host) {
        (Some(origin_host), Some(host)) => origin_host.eq_ignore_ascii_case(host),
        _ => false,
    }
}

fn reject_write(path: &str, l10n: &crate::i18n::L10n, csrf: &str, key: &str) -> Response {
    if path.starts_with("/api/") {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": l10n.tr(key),
                "code": "no_permission",
            })),
        )
            .into_response();
    }
    html_error(StatusCode::FORBIDDEN, operation_denied_page(l10n, csrf))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(uri: &str, header: Option<&str>) -> Request {
        let mut builder = Request::builder().uri(uri);
        if let Some(value) = header {
            builder = builder.header(BACKGROUND_MARKER, value);
        }
        builder.body(axum::body::Body::empty()).expect("request")
    }

    #[test]
    fn background_marker_is_read_from_header_or_query() {
        assert!(is_background_request(&request("/api/status", Some("1"))));
        assert!(is_background_request(&request(
            "/api/logs/stream?background=1",
            None
        )));
        assert!(!is_background_request(&request("/api/status", None)));
        assert!(!is_background_request(&request("/api/status", Some("0"))));
        assert!(!is_background_request(&request(
            "/api/logs/stream?xbackground=1&background=0",
            None
        )));
    }
}
