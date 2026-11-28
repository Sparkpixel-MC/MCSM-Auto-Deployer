use crate::state::AppState;
use axum::extract::{Request, State};
use axum::http::{header, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Response};
use axum::Json;
use serde_json::json;
use std::sync::Arc;

use super::authz;
use super::is_public_path;
use super::session_id_from_headers;
use super::{operation_denied_page, permission_denied_page};

pub async fn require_sso(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path().to_string();
    if is_public_path(&path) {
        return next.run(request).await;
    }

    let config = state.config_snapshot();
    if !config.sso.is_configured() {
        return reject(&path, "sso_not_configured", "单点登录尚未配置");
    }

    let Some(session) = session_id_from_headers(request.headers())
        .and_then(|session_id| state.auth.session(&session_id))
    else {
        return reject(&path, "sso_required", "未通过单点登录认证");
    };
    let role = match authz::role_for(&state.config_path, &session.subject).await {
        Ok(Some(role)) => role,
        Ok(None) => return reject_permission(&path, &session.csrf),
        Err(error) => {
            tracing::warn!(
                path = %authz::authuser_path(&state.config_path).display(),
                error = %error,
                "无法读取 authuser.json，拒绝访问"
            );
            return reject_permission(&path, &session.csrf);
        }
    };
    if !matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    ) {
        if !role.can_write() {
            return reject_write(&path, &session.csrf);
        }
        let csrf = request
            .headers()
            .get("x-csrf-token")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        if csrf != session.csrf {
            return reject_csrf(&path);
        }
        // Origin is defense-in-depth for browsers. API clients that pass the
        // double-submit CSRF token are still accepted when Origin is absent.
        if let Some(origin) = request
            .headers()
            .get(header::ORIGIN)
            .and_then(|value| value.to_str().ok())
        {
            if !origin_matches(origin, request.headers()) {
                return reject_csrf(&path);
            }
        }
        let actor = short_actor(&session.subject);
        tracing::info!(
            actor = %actor,
            method = %request.method(),
            path = %path,
            "审计：已认证写操作"
        );
    }
    next.run(request).await
}

fn reject(path: &str, code: &str, message: &str) -> Response {
    if path.starts_with("/api/") {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": message,
                "code": code,
            })),
        )
            .into_response();
    }
    let mut response = (StatusCode::FORBIDDEN, Html(super::forbidden_page())).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

fn reject_csrf(path: &str) -> Response {
    if path.starts_with("/api/") {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "CSRF 校验失败",
                "code": "csrf_invalid",
            })),
        )
            .into_response();
    }
    let mut response = (StatusCode::FORBIDDEN, Html(super::forbidden_page())).into_response();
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

fn short_actor(subject: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(subject.as_bytes());
    let mut output = String::with_capacity(16);
    for byte in digest.iter().take(8) {
        use std::fmt::Write;
        let _ = write!(output, "{byte:02x}");
    }
    output
}

fn reject_write(path: &str, csrf: &str) -> Response {
    if path.starts_with("/api/") {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "当前账号没有写权限",
                "code": "no_permission",
            })),
        )
            .into_response();
    }
    let mut response = (StatusCode::FORBIDDEN, Html(operation_denied_page(csrf))).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

fn reject_permission(path: &str, csrf: &str) -> Response {
    if path.starts_with("/api/") {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "当前 SSO 用户无权访问后台",
                "code": "no_permission",
            })),
        )
            .into_response();
    }
    let mut response = (StatusCode::FORBIDDEN, Html(permission_denied_page(csrf))).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}
