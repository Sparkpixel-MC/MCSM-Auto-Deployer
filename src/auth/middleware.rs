use crate::state::AppState;
use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Response};
use axum::Json;
use serde_json::json;
use std::sync::Arc;

use super::authz;
use super::is_public_path;
use super::permission_denied_page;
use super::session_id_from_headers;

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
    match authz::is_allowed(&state.config_path, &session.subject).await {
        Ok(true) => next.run(request).await,
        Ok(false) => reject_permission(&path),
        Err(error) => {
            tracing::warn!(
                path = %authz::authuser_path(&state.config_path).display(),
                error = %error,
                "无法读取 authuser.json，拒绝访问"
            );
            reject_permission(&path)
        }
    }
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

fn reject_permission(path: &str) -> Response {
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
    let mut response = (StatusCode::FORBIDDEN, Html(permission_denied_page())).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}
