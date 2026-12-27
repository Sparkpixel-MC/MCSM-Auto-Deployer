//! Single sign-on integration with CasDoor.
//!
//! The application deliberately has no local account table and no password
//! form. Authentication and authorization are delegated to CasDoor: the user
//! signs in through the standard OAuth 2.0 / OIDC authorization-code flow and
//! the dashboard role is derived from the CasDoor roles reported for the user.
//! Sessions live in memory and are addressed only by an HttpOnly cookie.

mod authz;
mod middleware;
mod pages;
mod session;
mod sso_client;

use crate::i18n::{self, Locale, Text, COOKIE};
use crate::state::AppState;
use axum::extract::{ConnectInfo, Form, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::Router;
use serde::Deserialize;
use session::AuthSession;
use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;
use tracing::Level;

pub use middleware::require_sso;
pub use pages::{
    forbidden_page, not_configured_page, operation_denied_page, permission_denied_page,
    transition_page,
};
pub use session::{AuthState, SessionLookup};

/// Request header (query parameter for `EventSource`) that marks the
/// dashboard's automatic polling, which must not count as user activity.
const BACKGROUND_MARKER: &str = "x-mcsm-background";
/// `reason` value used when a session was ended by the idle timeout.
const IDLE_REASON: &str = "idle";

const SESSION_COOKIE: &str = "mcsm_sso_session";
const STATE_COOKIE: &str = "mcsm_sso_state";
const CSRF_COOKIE: &str = "mcsm_csrf";

/// Single sign-on failures. Messages built by this crate are Text values
/// so they can be shown in the reader's language.
#[derive(Debug)]
pub enum AuthError {
    Config(Text),
    Network(reqwest::Error),
    Provider(Text),
    Internal(Text),
}

impl AuthError {
    /// The localisable message of this error.
    pub fn to_text(&self) -> Text {
        match self {
            Self::Config(detail) => {
                Text::new("err.auth.config", &[("detail", detail.clone().into())])
            }
            Self::Network(error) => {
                Text::new("err.auth.network", &[("detail", error.to_string().into())])
            }
            Self::Provider(detail) => {
                Text::new("err.auth.provider", &[("detail", detail.clone().into())])
            }
            Self::Internal(detail) => {
                Text::new("err.auth.internal", &[("detail", detail.clone().into())])
            }
        }
    }
}

impl fmt::Display for AuthError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.to_text().text())
    }
}

impl std::error::Error for AuthError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Network(error) => Some(error),
            _ => None,
        }
    }
}

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/", get(entry))
        .route("/auth/login", get(login))
        .route("/auth/callback", get(callback))
        .route("/auth/logout", post(logout))
        .route("/auth/logged-out", get(logged_out))
        .route("/language", get(set_language))
}

pub fn is_public_path(path: &str) -> bool {
    matches!(
        path,
        "/" | "/app.js"
            | "/api/health"
            | "/auth/login"
            | "/auth/callback"
            | "/auth/logout"
            | "/auth/logged-out"
            | "/language"
    )
}

#[derive(Debug, Default, Deserialize)]
struct EntryQuery {
    reason: Option<String>,
}

async fn entry(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Locale(l10n): Locale,
    Query(query): Query<EntryQuery>,
) -> Response {
    let config = state.config_snapshot();
    if !config.sso.is_configured() {
        return page_response(
            StatusCode::OK,
            not_configured_page(&l10n, &config.sso.missing_fields()),
        );
    }
    if session_from_headers(&state, &headers, &config).is_some() {
        return crate::web::static_handler(Uri::from_static("/"), headers).await;
    }
    let notice = (query.reason.as_deref() == Some(IDLE_REASON))
        .then(|| l10n.tr("auth.transition.idleNotice"));
    page_response(StatusCode::OK, transition_page(&l10n, notice))
}

async fn login(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Locale(l10n): Locale,
) -> Response {
    let config = state.config_snapshot();
    if !config.sso.is_configured() {
        return page_response(
            StatusCode::OK,
            not_configured_page(&l10n, &config.sso.missing_fields()),
        );
    }
    if session_from_headers(&state, &headers, &config).is_some() {
        return Redirect::to("/").into_response();
    }
    if !state
        .auth
        .allow_auth_attempt(&rate_limit_key(&peer, &headers))
    {
        return rate_limit_response(&l10n);
    }
    let (pending_state, code_verifier) = match state.auth.begin_login() {
        Ok(started) => started,
        Err(error) => {
            state.logs.emit(
                Level::WARN,
                module_path!(),
                None,
                Text::new(
                    "log.auth.state_create_failed",
                    &[("error", error.to_text().into())],
                ),
            );
            return failure_response(&l10n, &l10n.tr("auth.error.createState"));
        }
    };
    let client = match state.auth.sso_client(&config.sso) {
        Ok(client) => client,
        Err(error) => {
            state.logs.emit(
                Level::WARN,
                module_path!(),
                None,
                Text::new(
                    "log.auth.client_init_failed",
                    &[("error", error.to_text().into())],
                ),
            );
            return failure_response(&l10n, &l10n.tr("auth.error.clientInit"));
        }
    };
    match client.authorization_url(&pending_state, &sso_client::code_challenge(&code_verifier)) {
        Ok(url) => {
            let cookie = state_cookie(&pending_state, request_is_secure(&headers, &config.sso));
            redirect_with_cookies(&state.logs, &l10n, url.as_str(), &[cookie])
        }
        Err(error) => {
            state.logs.emit(
                Level::WARN,
                module_path!(),
                None,
                Text::new(
                    "log.auth.authorize_url_failed",
                    &[("error", error.to_text().into())],
                ),
            );
            failure_response(&l10n, &l10n.tr("auth.error.authorizeUrl"))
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
    Locale(l10n): Locale,
    Query(query): Query<CallbackQuery>,
) -> Response {
    let config = state.config_snapshot();
    if !config.sso.is_configured() {
        return page_response(
            StatusCode::OK,
            not_configured_page(&l10n, &config.sso.missing_fields()),
        );
    }
    if !state
        .auth
        .allow_auth_attempt(&rate_limit_key(&peer, &headers))
    {
        return rate_limit_response(&l10n);
    }
    if let Some(error) = query.error.as_deref() {
        let detail = query
            .error_description
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(error);
        return failure_response(
            &l10n,
            &l10n.trf("auth.error.provider", &[("detail", &sanitize(detail))]),
        );
    }
    let Some(code) = query
        .code
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    else {
        return failure_response(&l10n, &l10n.tr("auth.error.noCode"));
    };
    let Some(state_id) = query.state.as_deref() else {
        return failure_response(&l10n, &l10n.tr("auth.error.noState"));
    };
    if cookie_value(&headers, STATE_COOKIE).as_deref() != Some(state_id) {
        return failure_response(&l10n, &l10n.tr("auth.error.stateMismatch"));
    }
    let Some(code_verifier) = state.auth.consume_state(state_id) else {
        return failure_response(&l10n, &l10n.tr("auth.error.stateExpired"));
    };
    let client = match state.auth.sso_client(&config.sso) {
        Ok(client) => client,
        Err(error) => {
            state.logs.emit(
                Level::WARN,
                module_path!(),
                None,
                Text::new(
                    "log.auth.client_init_failed",
                    &[("error", error.to_text().into())],
                ),
            );
            return failure_response(&l10n, &l10n.tr("auth.error.clientInit"));
        }
    };
    let user = match client.complete_login(code, &code_verifier).await {
        Ok(user) => user,
        Err(error) => {
            state.logs.emit(
                Level::WARN,
                module_path!(),
                None,
                Text::new(
                    "log.auth.login_failed",
                    &[("error", error.to_text().into())],
                ),
            );
            return failure_response(
                &l10n,
                &l10n.trf(
                    "auth.error.authentication",
                    &[("error", &error.to_text().render(&l10n))],
                ),
            );
        }
    };
    let Some(role) = authz::resolve_role(&user.grants, &config.sso) else {
        state.logs.emit(
            Level::WARN,
            module_path!(),
            None,
            Text::new(
                "log.auth.no_role",
                &[("actor", short_actor(&user.subject).into())],
            ),
        );
        return page_response(
            StatusCode::FORBIDDEN,
            permission_denied_page(&l10n, &casdoor_logout_url(&client, &config, false)),
        );
    };
    let actor = short_actor(&user.subject);
    let (session, csrf) = match state.auth.create_session(
        user.subject,
        user.display_name,
        role,
        config.sso.session_ttl_seconds,
    ) {
        Ok(session) => session,
        Err(error) => {
            state.logs.emit(
                Level::WARN,
                module_path!(),
                None,
                Text::new(
                    "log.auth.session_create_failed",
                    &[("error", error.to_text().into())],
                ),
            );
            return failure_response(&l10n, &l10n.tr("auth.error.createSession"));
        }
    };
    state.logs.emit(
        Level::INFO,
        module_path!(),
        None,
        Text::new(
            "log.auth.login_succeeded",
            &[
                ("actor", actor.clone().into()),
                ("role", role.as_str().into()),
            ],
        ),
    );
    let secure = request_is_secure(&headers, &config.sso);
    let session_cookie = session_cookie(&session, config.sso.session_ttl_seconds, secure);
    let csrf_cookie = csrf_cookie(&csrf, config.sso.session_ttl_seconds, secure);
    redirect_with_cookies(&state.logs, &l10n, "/", &[session_cookie, csrf_cookie])
}

#[derive(Debug, Deserialize)]
struct LogoutForm {
    csrf_token: Option<String>,
    /// `idle` when the sign-out is triggered by the idle timeout.
    reason: Option<String>,
}

async fn logout(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Locale(l10n): Locale,
    Form(form): Form<LogoutForm>,
) -> Response {
    let config = state.config_snapshot();
    let idle = form.reason.as_deref() == Some(IDLE_REASON);
    let Some(session_id) = session_id_from_headers(&headers) else {
        return signed_out_without_session(&headers, &state, &config, &l10n, idle, &form);
    };
    match state
        .auth
        .lookup(&session_id, config.sso.idle_timeout_seconds)
    {
        SessionLookup::Active(session) => {
            if form.csrf_token.as_deref() != Some(session.csrf.as_str()) {
                return page_response(StatusCode::FORBIDDEN, forbidden_page(&l10n));
            }
            state.auth.remove_session(&session_id);
            state.logs.emit(
                Level::INFO,
                module_path!(),
                None,
                Text::new(
                    "log.auth.logged_out",
                    &[("actor", short_actor(&session.subject).into())],
                ),
            );
        }
        _ => return signed_out_without_session(&headers, &state, &config, &l10n, idle, &form),
    }
    signed_out_redirect(&state, &config, &l10n, idle)
}

/// Finish a sign-out for a browser whose session is already gone (expired,
/// idle, or ended from another tab). Nothing is left to protect, but the
/// double-submit token is still required so a cross-site page cannot trigger
/// a CasDoor sign-out.
fn signed_out_without_session(
    headers: &HeaderMap,
    state: &AppState,
    config: &crate::config::Config,
    l10n: &crate::i18n::L10n,
    idle: bool,
    form: &LogoutForm,
) -> Response {
    let presented = form.csrf_token.as_deref().filter(|value| !value.is_empty());
    if cookie_value(headers, CSRF_COOKIE).as_deref() != presented {
        return page_response(StatusCode::FORBIDDEN, forbidden_page(l10n));
    }
    signed_out_redirect(state, config, l10n, idle)
}

/// Clear the session cookies and hand the browser to CasDoor's logout when
/// the idle policy asks for it, otherwise back to the entry page.
fn signed_out_redirect(
    state: &AppState,
    config: &crate::config::Config,
    l10n: &crate::i18n::L10n,
    idle: bool,
) -> Response {
    let end_provider_session =
        config.sso.is_configured() && (!idle || config.sso.idle_logout_from_casdoor);
    let location = if end_provider_session {
        state
            .auth
            .sso_client(&config.sso)
            .ok()
            .map(|client| casdoor_logout_url(&client, config, idle))
            .unwrap_or_else(|| "/".to_string())
    } else if idle {
        format!("/?reason={IDLE_REASON}")
    } else {
        "/".to_string()
    };
    redirect_with_cookies(
        &state.logs,
        l10n,
        &location,
        &[clear_cookie(SESSION_COOKIE), clear_cookie(CSRF_COOKIE)],
    )
}

#[derive(Debug, Default, Deserialize)]
struct LoggedOutQuery {
    state: Option<String>,
}

async fn logged_out(Locale(l10n): Locale, Query(query): Query<LoggedOutQuery>) -> Response {
    page_response(
        StatusCode::OK,
        pages::logged_out_page(&l10n, query.state.as_deref() == Some(IDLE_REASON)),
    )
}

#[derive(Debug, Default, Deserialize)]
struct LanguageQuery {
    lang: String,
    next: Option<String>,
}

/// Remembers the chosen language in a cookie and returns to `next`. Every
/// page links here; the dashboard itself reloads.
async fn set_language(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<LanguageQuery>,
) -> Response {
    let config = state.config_snapshot();
    let next = query
        .next
        .as_deref()
        .map(str::trim)
        .filter(|next| is_safe_next(next))
        .unwrap_or("/");
    let mut response = Redirect::to(next).into_response();
    let Some(language) = i18n::language(query.lang.trim()) else {
        return response;
    };
    let mut cookie = format!(
        "{COOKIE}={}; Path=/; Max-Age=31536000; HttpOnly; SameSite=Lax",
        language.code
    );
    if request_is_secure(&headers, &config.sso) {
        cookie.push_str("; Secure");
    }
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

/// Only a path on this origin may be used as a redirect target.
fn is_safe_next(next: &str) -> bool {
    next.starts_with('/')
        && !next.starts_with("//")
        && !next.contains('\\')
        && !next.chars().any(char::is_control)
}

fn casdoor_logout_url(
    client: &sso_client::SsoClient,
    config: &crate::config::Config,
    idle: bool,
) -> String {
    client
        .logout_url(
            &config.sso.effective_post_logout_redirect_uri(),
            if idle { IDLE_REASON } else { "" },
        )
        .map(|url| url.to_string())
        .unwrap_or_else(|_| "/".to_string())
}

fn session_from_headers(
    state: &AppState,
    headers: &HeaderMap,
    config: &crate::config::Config,
) -> Option<AuthSession> {
    let session_id = session_id_from_headers(headers)?;
    match state
        .auth
        .lookup(&session_id, config.sso.idle_timeout_seconds)
    {
        SessionLookup::Active(session) => Some(session),
        _ => None,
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

/// Key of the sign-in rate limiter. Behind a reverse proxy on the same host
/// every connection comes from loopback, so the client address the proxy
/// reported is used instead; a forwarded header sent by anyone else is
/// ignored because it can be forged.
fn rate_limit_key(peer: &SocketAddr, headers: &HeaderMap) -> String {
    if peer.ip().is_loopback() {
        if let Some(client) = headers
            .get("x-forwarded-for")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| {
                value
                    .split(',')
                    .map(str::trim)
                    .filter(|part| !part.is_empty())
                    .next_back()
            })
        {
            return client.chars().take(64).collect();
        }
        if let Some(client) = headers
            .get("x-real-ip")
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|part| !part.is_empty())
        {
            return client.chars().take(64).collect();
        }
    }
    peer.ip().to_string()
}

fn redirect_with_cookies(
    logs: &crate::logs::LogBus,
    l10n: &crate::i18n::L10n,
    location: &str,
    cookies: &[String],
) -> Response {
    let mut response = Redirect::to(location).into_response();
    for cookie in cookies {
        match HeaderValue::from_str(cookie) {
            Ok(value) => {
                response.headers_mut().append(header::SET_COOKIE, value);
            }
            Err(error) => {
                logs.emit(
                    Level::ERROR,
                    module_path!(),
                    None,
                    Text::new(
                        "log.auth.cookie_failed",
                        &[("error", error.to_string().into())],
                    ),
                );
                return failure_response(l10n, &l10n.tr("auth.error.saveSession"));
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

fn failure_response(l10n: &crate::i18n::L10n, reason: &str) -> Response {
    page_response(StatusCode::BAD_GATEWAY, pages::failure_page(l10n, reason))
}

fn rate_limit_response(l10n: &crate::i18n::L10n) -> Response {
    page_response(
        StatusCode::TOO_MANY_REQUESTS,
        pages::failure_page(l10n, &l10n.tr("auth.error.rateLimited")),
    )
}

/// Short stable pseudonym for log lines; the subject itself is never logged.
fn short_actor(subject: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(subject.as_bytes());
    let mut output = String::with_capacity(16);
    for byte in digest.iter().take(8) {
        output.push_str(&format!("{byte:02x}"));
    }
    output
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

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.insert(
                axum::http::HeaderName::from_lowercase(name.as_bytes()).expect("header name"),
                HeaderValue::from_str(value).expect("header value"),
            );
        }
        headers
    }

    #[test]
    fn forwarded_addresses_are_only_trusted_from_loopback() {
        let local: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        let remote: SocketAddr = "203.0.113.9:5000".parse().unwrap();
        let forwarded = headers(&[("x-forwarded-for", "198.51.100.7, 10.0.0.2")]);
        // The last entry was added by the proxy in front of us.
        assert_eq!(rate_limit_key(&local, &forwarded), "10.0.0.2");
        // A client that sends the header itself must not evade the limiter.
        assert_eq!(rate_limit_key(&remote, &forwarded), "203.0.113.9");
        assert_eq!(rate_limit_key(&local, &HeaderMap::new()), "127.0.0.1");
        let real = headers(&[("x-real-ip", " 198.51.100.8 ")]);
        assert_eq!(rate_limit_key(&local, &real), "198.51.100.8");
    }

    #[test]
    fn only_same_origin_paths_are_accepted_as_redirect_targets() {
        assert!(is_safe_next("/"));
        assert!(is_safe_next("/auth/logged-out?state=idle"));
        assert!(!is_safe_next("//evil.example"));
        assert!(!is_safe_next("https://evil.example"));
        assert!(!is_safe_next("/\\evil.example"));
        assert!(!is_safe_next("/a\r\nLocation: x"));
        assert!(!is_safe_next(""));
    }
}
