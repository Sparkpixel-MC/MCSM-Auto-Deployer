use crate::state::AppState;
use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Response};
use axum::Json;
use serde_json::json;
use std::sync::Arc;

use super::is_public_path;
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

    let session = session_id_from_headers(request.headers())
        .and_then(|session_id| state.auth.session(&session_id));
    if session.is_some() {
        return next.run(request).await;
    }
    reject(&path, "sso_required", "未通过单点登录认证")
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
