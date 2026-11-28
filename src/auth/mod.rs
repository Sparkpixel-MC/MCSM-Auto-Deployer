//! Single sign-on integration.
//!
//! The application deliberately has no local account table and no password
//! form. Authentication is delegated to the configured OAuth 2.0/OIDC
//! authorization-code provider. Sessions live in memory and are addressed only
//! by an HttpOnly cookie.

mod authz;
mod middleware;
mod pages;
mod session;
mod sso_client;

use crate::state::AppState;
pub use authz::authuser_path;
pub use middleware::require_sso;
pub use pages::{
    forbidden_page, not_configured_page, operation_denied_page, permission_denied_page,
    transition_page,
};
pub use session::AuthState;

use axum::extract::{ConnectInfo, Form, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::Router;
use serde::Deserialize;
use std::net::SocketAddr;
use std::sync::Arc;
use thiserror::Error;

const SESSION_COOKIE: &str = "mcsm_sso_session";
const STATE_COOKIE: &str = "mcsm_sso_state";
const CSRF_COOKIE: &str = "mcsm_csrf";

#[derive(Debug, Error)]
pub enum AuthError {
    #[error("SSO 配置错误: {0}")]
    Config(String),
    #[error("SSO 网络请求失败: {0}")]
    Network(reqwest::Error),
    #[error("SSO 提供方返回错误: {0}")]
    Provider(String),
    #[error("SSO 内部错误: {0}")]
    Internal(String),
}

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/", get(entry))
        .route("/auth/login", get(login))
        .route("/auth/callback", get(callback))
        .route("/auth/logout", post(logout))
}

pub fn is_public_path(path: &str) -> bool {
    matches!(
        path,
        "/" | "/app.js" | "/api/health" | "/auth/login" | "/auth/callback" | "/auth/logout"
    )
}

async fn entry(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let config = state.config_snapshot();
    if !config.sso.is_configured() {
        return page_response(
            StatusCode::OK,
            not_configured_page(&config.sso.missing_fields()),
        );
    }
    if let Some(session) = session_from_headers(&state, &headers) {
        if is_allowed(&state, &session).await {
            return crate::web::static_handler(Uri::from_static("/")).await;
        }
        return page_response(
            StatusCode::FORBIDDEN,
            pages::permission_denied_page(&session.csrf),
        );
    }
    page_response(StatusCode::OK, transition_page())
}

async fn login(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let config = state.config_snapshot();
    if !config.sso.is_configured() {
        return page_response(
            StatusCode::OK,
            not_configured_page(&config.sso.missing_fields()),
        );
    }
    if let Some(session) = session_from_headers(&state, &headers) {
        if is_allowed(&state, &session).await {
            return Redirect::to("/").into_response();
        }
        return page_response(
            StatusCode::FORBIDDEN,
            pages::permission_denied_page(&session.csrf),
        );
    }
    if !state.auth.allow_auth_attempt(&peer.ip().to_string()) {
        return rate_limit_response();
    }
    let pending_state = match state.auth.create_state() {
        Ok(state_id) => state_id,
        Err(error) => {
            tracing::warn!(error = %error, "无法创建 SSO state");
            return failure_response("无法创建登录状态，请稍后重试");
        }
    };
    let client = match state.auth.sso_client(&config.sso) {
        Ok(client) => client,
        Err(error) => {
            tracing::warn!(error = %error, "无法创建 SSO 客户端");
            return failure_response("SSO 客户端初始化失败");
        }
    };
    match client.authorization_url(&pending_state) {
        Ok(url) => {
            let cookie = state_cookie(&pending_state, request_is_secure(&headers, &config.sso));
            redirect_with_cookies(url.as_str(), &[cookie])
        }
        Err(error) => {
            tracing::warn!(error = %error, "无法构造 SSO 授权地址");
            failure_response("SSO 授权地址无效，请检查配置")
        }
    }
}

#[derive(Debug, Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

async fn callback(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(query): Query<CallbackQuery>,
) -> Response {
    let config = state.config_snapshot();
    if !config.sso.is_configured() {
        return page_response(
            StatusCode::OK,
            not_configured_page(&config.sso.missing_fields()),
        );
    }
    if !state.auth.allow_auth_attempt(&peer.ip().to_string()) {
        return rate_limit_response();
    }
    if let Some(error) = query.error.as_deref() {
        let detail = query
            .error_description
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(error);
        return failure_response(&format!("提供方返回错误: {}", sanitize(detail)));
    }
    let Some(code) = query
        .code
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    else {
        return failure_response("回调缺少授权码");
    };
    let Some(state_id) = query.state.as_deref() else {
        return failure_response("回调缺少 state，可能是过期的登录请求");
    };
    if cookie_value(&headers, STATE_COOKIE).as_deref() != Some(state_id) {
        return failure_response("登录 state 与当前浏览器不匹配，请重新登录");
    }
    if !state.auth.consume_state(state_id) {
        return failure_response("登录状态已失效或 state 不匹配，请重新登录");
    }
    let client = match state.auth.sso_client(&config.sso) {
        Ok(client) => client,
        Err(error) => {
            tracing::warn!(error = %error, "无法创建 SSO 客户端");
            return failure_response("SSO 客户端初始化失败");
        }
    };
    let user = match client.complete_login(code).await {
        Ok(user) => user,
        Err(error) => {
            tracing::warn!(error = %error, "SSO 登录失败");
            return failure_response(&format!("身份认证失败: {error}"));
        }
    };
    let (session, csrf) = match state.auth.create_session(
        user.subject,
        user.display_name,
        config.sso.session_ttl_seconds,
    ) {
        Ok(session) => session,
        Err(error) => {
            tracing::warn!(error = %error, "无法创建本地 SSO 会话");
            return failure_response("无法创建本地会话");
        }
    };
    let secure = request_is_secure(&headers, &config.sso);
    let session_cookie = session_cookie(&session, config.sso.session_ttl_seconds, secure);
    let csrf_cookie = csrf_cookie(&csrf, config.sso.session_ttl_seconds, secure);
    redirect_with_cookies("/", &[session_cookie, csrf_cookie])
}

#[derive(Debug, Deserialize)]
struct LogoutForm {
    csrf_token: Option<String>,
}

async fn logout(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<LogoutForm>,
) -> Response {
    let Some(session_id) = session_id_from_headers(&headers) else {
        return page_response(StatusCode::FORBIDDEN, pages::forbidden_page());
    };
    let Some(session) = state.auth.session(&session_id) else {
        return page_response(StatusCode::FORBIDDEN, pages::forbidden_page());
    };
    if form.csrf_token.as_deref() != Some(session.csrf.as_str()) {
        return page_response(StatusCode::FORBIDDEN, pages::forbidden_page());
    }
    state.auth.remove_session(&session_id);
    let config = state.config_snapshot();
    let location = if config.sso.is_configured() && !config.sso.logout_url.trim().is_empty() {
        config.sso.logout_url.as_str()
    } else {
        "/"
    };
    let cookie = clear_session_cookie();
    let csrf = clear_cookie(CSRF_COOKIE);
    redirect_with_cookies(location, &[cookie, csrf])
}

fn session_from_headers(state: &AppState, headers: &HeaderMap) -> Option<session::AuthSession> {
    let session_id = session_id_from_headers(headers)?;
    state.auth.session(&session_id)
}

async fn is_allowed(state: &AppState, session: &session::AuthSession) -> bool {
    match authz::is_allowed(&state.config_path, &session.subject).await {
        Ok(allowed) => allowed,
        Err(error) => {
            tracing::warn!(
                path = %authz::authuser_path(&state.config_path).display(),
                error = %error,
                "无法读取 authuser.json，拒绝访问"
            );
            false
        }
    }
}

pub fn session_id_from_headers(headers: &HeaderMap) -> Option<String> {
    cookie_value(headers, SESSION_COOKIE)
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let cookie = headers.get(header::COOKIE)?.to_str().ok()?;
    cookie.split(';').find_map(|part| {
        let (cookie_name, value) = part.trim().split_once('=')?;
        if cookie_name == name && !value.is_empty() {
            Some(value.to_string())
        } else {
            None
        }
    })
}

fn session_cookie(session: &str, ttl_seconds: u64, secure: bool) -> String {
    let max_age = ttl_seconds.clamp(60, 604_800);
    let mut cookie =
        format!("{SESSION_COOKIE}={session}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}");
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

fn csrf_cookie(csrf: &str, ttl_seconds: u64, secure: bool) -> String {
    let max_age = ttl_seconds.clamp(60, 604_800);
    let mut cookie = format!("{CSRF_COOKIE}={csrf}; Path=/; SameSite=Lax; Max-Age={max_age}");
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

fn state_cookie(state: &str, secure: bool) -> String {
    let mut cookie =
        format!("{STATE_COOKIE}={state}; Path=/auth; HttpOnly; SameSite=Lax; Max-Age=300");
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

fn clear_session_cookie() -> String {
    clear_cookie(SESSION_COOKIE)
}

fn clear_cookie(name: &str) -> String {
    format!("{name}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0")
}

fn request_is_secure(headers: &HeaderMap, sso: &crate::config::SsoConfig) -> bool {
    if let Some(proto) = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
    {
        if proto.trim().eq_ignore_ascii_case("https") {
            return true;
        }
    }
    sso.redirect_uri
        .trim()
        .to_ascii_lowercase()
        .starts_with("https://")
}

fn redirect_with_cookies(location: &str, cookies: &[String]) -> Response {
    let mut response = Redirect::to(location).into_response();
    for cookie in cookies {
        match HeaderValue::from_str(cookie) {
            Ok(value) => {
                response.headers_mut().append(header::SET_COOKIE, value);
            }
            Err(error) => {
                tracing::error!(error = %error, "无法构造 SSO 会话 Cookie");
                return failure_response("无法保存登录会话");
            }
        }
    }
    response
}

fn page_response(status: StatusCode, body: String) -> Response {
    let mut response = (status, Html(body)).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn failure_response(reason: &str) -> Response {
    page_response(StatusCode::BAD_GATEWAY, pages::failure_page(reason))
}

fn rate_limit_response() -> Response {
    page_response(
        StatusCode::TOO_MANY_REQUESTS,
        pages::failure_page("登录请求过于频繁，请稍后重试"),
    )
}

fn sanitize(value: &str) -> String {
    let compact = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = compact.chars();
    let shortened: String = chars.by_ref().take(300).collect();
    if chars.next().is_some() {
        format!("{shortened}…")
    } else {
        shortened
    }
}
