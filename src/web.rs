//! Embedded single-page dashboard.

use crate::state::AppState;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;
use std::sync::Arc;

#[derive(RustEmbed)]
#[folder = "src/web"]
struct WebAssets;

const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; font-src 'self' data:; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

/// `form-action` with the CasDoor origin appended. Chromium checks the
/// directive against redirect targets too, and the sign-out form posts here
/// only to be redirected to CasDoor's logout endpoint.
fn content_security_policy(casdoor_origin: Option<&str>) -> HeaderValue {
    match casdoor_origin {
        Some(origin) if !origin.is_empty() => {
            HeaderValue::from_str(&format!("{CONTENT_SECURITY_POLICY} {origin}"))
        }
        _ => Ok(HeaderValue::from_static(CONTENT_SECURITY_POLICY)),
    }
    .unwrap_or_else(|_| HeaderValue::from_static(CONTENT_SECURITY_POLICY))
}

fn casdoor_origin(sso: &crate::config::SsoConfig) -> Option<String> {
    sso.is_configured()
        .then(|| reqwest::Url::parse(&sso.endpoint).ok())
        .flatten()
        .map(|url| url.origin().ascii_serialization())
}

pub async fn security_headers(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path().to_string();
    let casdoor_origin = casdoor_origin(&state.config.read().sso);
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        content_security_policy(casdoor_origin.as_deref()),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        "permissions-policy",
        HeaderValue::from_static("camera=(), microphone=(), geolocation=()"),
    );
    headers.insert(
        header::STRICT_TRANSPORT_SECURITY,
        HeaderValue::from_static("max-age=31536000"),
    );
    if path.starts_with("/api/") {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

/// The `<html>` tag baked into `index.html`; replaced by the negotiated
/// language and text direction on every request. `i18n-pending` keeps the
/// page hidden until the dashboard has applied its translations.
const HTML_TAG: &str = r#"<html lang="en" dir="ltr" data-mcsm-lang="en" class="i18n-pending">"#;

/// Serves one embedded dashboard file. Only files that are actually
/// embedded are reachable: anything else (including `..` segments, which
/// debug builds would otherwise resolve on disk) falls back to the shell.
pub async fn static_handler(uri: Uri, headers: axum::http::HeaderMap) -> Response {
    let requested = uri.path().trim_start_matches('/');
    if requested.starts_with("api/") {
        return (StatusCode::NOT_FOUND, "Not Found").into_response();
    }
    let requested = if requested.is_empty() {
        "index.html"
    } else {
        requested
    };
    let embedded = requested.is_ascii()
        && !requested.contains("..")
        && !requested.contains('\\')
        && !requested.contains('%')
        && WebAssets::iter().any(|path| path == requested);
    let (served, content) = match WebAssets::get(requested) {
        Some(content) if embedded => (requested, content),
        _ => match WebAssets::get("index.html") {
            Some(content) => ("index.html", content),
            None => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "index.html is not embedded",
                )
                    .into_response()
            }
        },
    };
    let mime = mime_guess::from_path(served).first_or_octet_stream();
    if served == "index.html" {
        return localized_index(&content.data, &headers);
    }
    let cache = if served.starts_with("locales/") {
        // Catalogues only change with a new binary; the language switch
        // reloads the page, so a short cache is safe.
        "public, max-age=3600"
    } else {
        "no-cache, must-revalidate"
    };
    match Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime.as_ref())
        .header(header::CACHE_CONTROL, cache)
        .header("X-Content-Type-Options", "nosniff")
        .body(Body::from(content.data.into_owned()))
    {
        Ok(response) => response,
        Err(error) => {
            tracing::error!(error = %error, "无法构建静态资源响应");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
        }
    }
}

/// `index.html` with the negotiated language and text direction. The page
/// is never cached because the same URL yields a different language per
/// browser.
fn localized_index(html: &[u8], headers: &axum::http::HeaderMap) -> Response {
    let language = crate::i18n::negotiate_headers(headers);
    let document = String::from_utf8_lossy(html);
    let tag = format!(
        r#"<html lang="{}" dir="{}" data-mcsm-lang="{}" class="i18n-pending">"#,
        language.code,
        if language.rtl { "rtl" } else { "ltr" },
        language.code
    );
    let body = document.replacen(HTML_TAG, &tag, 1);
    match Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))
        .header("X-Content-Type-Options", "nosniff")
        .body(Body::from(body))
    {
        Ok(response) => response,
        Err(error) => {
            tracing::error!(error = %error, "无法构建页面响应");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{language, negotiate_headers};

    #[test]
    fn casdoor_origin_is_added_to_form_action_only_when_configured() {
        assert_eq!(
            content_security_policy(None),
            HeaderValue::from_static(CONTENT_SECURITY_POLICY)
        );
        let with_casdoor = content_security_policy(Some("https://sso.example.org"));
        assert!(with_casdoor
            .to_str()
            .unwrap_or_default()
            .ends_with("form-action 'self' https://sso.example.org"));
        assert_eq!(
            content_security_policy(Some("invalid header\nvalue")),
            HeaderValue::from_static(CONTENT_SECURITY_POLICY)
        );

        let mut sso = crate::config::SsoConfig::default();
        assert_eq!(casdoor_origin(&sso), None);
        sso.endpoint = "http://127.0.0.1:19000/".to_string();
        sso.client_id = "id".to_string();
        sso.client_secret = "secret".to_string();
        sso.redirect_uri = "http://127.0.0.1:18080/auth/callback".to_string();
        sso.viewer_roles = vec!["viewer".to_string()];
        assert_eq!(
            casdoor_origin(&sso).as_deref(),
            Some("http://127.0.0.1:19000")
        );
    }

    #[tokio::test]
    async fn the_shell_carries_the_negotiated_language_and_direction() {
        let html = format!("<!doctype html>{HTML_TAG}<head></head><body></body></html>");
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            header::ACCEPT_LANGUAGE,
            HeaderValue::from_static("ar-EG,fr;q=0.9"),
        );
        let response = localized_index(html.as_bytes(), &headers);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body")
            .to_vec();
        let text = String::from_utf8_lossy(&bytes);
        assert!(
            text.contains(r#"<html lang="ar" dir="rtl" data-mcsm-lang="ar" class="i18n-pending">"#)
        );

        headers.insert(header::COOKIE, HeaderValue::from_static("mcsm_lang=ru"));
        assert_eq!(negotiate_headers(&headers), language("ru").unwrap());
    }

    #[tokio::test]
    async fn only_embedded_files_are_served_and_the_shell_is_localized() {
        let traversal = static_handler(
            Uri::from_static("/..%2FCargo.toml"),
            axum::http::HeaderMap::new(),
        )
        .await;
        assert!(!traversal.status().is_server_error());

        let mut headers = axum::http::HeaderMap::new();
        headers.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static("zh-CN"));
        let index = static_handler(Uri::from_static("/"), headers).await;
        let bytes = axum::body::to_bytes(index.into_body(), usize::MAX)
            .await
            .expect("body")
            .to_vec();
        let text = String::from_utf8_lossy(&bytes);
        assert!(
            text.contains(r#"<html lang="zh" dir="ltr" data-mcsm-lang="zh" class="i18n-pending">"#)
        );
        assert!(!text.contains(HTML_TAG));

        let catalogue = static_handler(
            Uri::from_static("/locales/en.json"),
            axum::http::HeaderMap::new(),
        )
        .await;
        assert_eq!(catalogue.status(), StatusCode::OK);
        assert_eq!(
            catalogue.headers()[header::CONTENT_TYPE],
            HeaderValue::from_static("application/json")
        );
    }
}
