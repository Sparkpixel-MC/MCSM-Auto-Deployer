//! CasDoor OAuth 2.0 / OIDC client using the authorization-code flow with
//! PKCE.
//!
//! CasDoor exposes a fixed set of endpoints relative to its origin, so the
//! client only needs `sso.endpoint` and the application credentials.

use crate::auth::session::random_bytes;
use crate::auth::AuthError;
use crate::config::SsoConfig;
use crate::i18n::Text;
use base64::Engine;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::{Client, Url};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::time::Duration;

const AUTHORIZE_PATH: &str = "/login/oauth/authorize";
const TOKEN_PATH: &str = "/api/login/oauth/access_token";
const USERINFO_PATH: &str = "/api/userinfo";
const ACCOUNT_PATH: &str = "/api/get-account";
const LOGOUT_PATH: &str = "/api/logout";

/// Identity and authorization data of a signed-in CasDoor user.
#[derive(Debug, Clone)]
pub struct CasdoorUser {
    /// Stable CasDoor user id (the `sub` claim).
    pub subject: String,
    pub display_name: Option<String>,
    /// CasDoor role and permission names, each as `name` and `owner/name`.
    pub grants: Vec<String>,
}

pub struct SsoClient {
    http: Client,
    config: SsoConfig,
}

impl SsoClient {
    pub fn new(config: SsoConfig) -> Result<Self, AuthError> {
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|error| AuthError::Network(error.without_url()))?;
        Ok(Self { http, config })
    }

    fn url(&self, path: &str) -> Result<Url, AuthError> {
        Url::parse(&format!("{}{path}", self.config.endpoint)).map_err(|error| {
            AuthError::Config(Text::new(
                "auth.error.endpoint",
                &[("error", error.to_string().into())],
            ))
        })
    }

    /// Authorization-code request with a S256 code challenge.
    pub fn authorization_url(&self, state: &str, code_challenge: &str) -> Result<Url, AuthError> {
        let mut url = self.url(AUTHORIZE_PATH)?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &self.config.client_id)
            .append_pair("redirect_uri", &self.config.redirect_uri)
            .append_pair("scope", &self.config.scope)
            .append_pair("state", state)
            .append_pair("code_challenge", code_challenge)
            .append_pair("code_challenge_method", "S256");
        Ok(url)
    }

    /// OIDC RP-initiated logout. CasDoor ends its session and sends the
    /// browser to `post_logout_redirect_uri`, which must be registered as a
    /// Redirect URL on the application, echoing `state`.
    pub fn logout_url(
        &self,
        post_logout_redirect_uri: &str,
        state: &str,
    ) -> Result<Url, AuthError> {
        let mut url = self.url(LOGOUT_PATH)?;
        url.query_pairs_mut()
            .append_pair("client_id", &self.config.client_id)
            .append_pair("post_logout_redirect_uri", post_logout_redirect_uri);
        if !state.is_empty() {
            url.query_pairs_mut().append_pair("state", state);
        }
        Ok(url)
    }

    pub async fn complete_login(
        &self,
        code: &str,
        code_verifier: &str,
    ) -> Result<CasdoorUser, AuthError> {
        let token = self.exchange_code(code, code_verifier).await?;
        let userinfo = self.get_json(USERINFO_PATH, &token).await?;
        let subject = userinfo
            .get("sub")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| AuthError::Provider(Text::new("auth.error.noSubject", &[])))?
            .to_string();
        let display_name = ["name", "displayName", "preferred_username", "email"]
            .iter()
            .find_map(|key| userinfo.get(*key).and_then(Value::as_str))
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string);

        // CasDoor only includes roles when the scope and the application's
        // token-field whitelist allow it; otherwise read the full account.
        let reported = userinfo.get("roles").is_some() || userinfo.get("permissions").is_some();
        let (roles, permissions) = if reported {
            (
                claim_names(userinfo.get("roles")),
                claim_names(userinfo.get("permissions")),
            )
        } else {
            let account = self.get_json(ACCOUNT_PATH, &token).await?;
            (
                claim_names(account.get("roles")),
                claim_names(account.get("permissions")),
            )
        };
        Ok(CasdoorUser {
            subject,
            display_name,
            grants: merge_grants(roles, permissions),
        })
    }

    async fn exchange_code(&self, code: &str, code_verifier: &str) -> Result<String, AuthError> {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "authorization_code")
            .append_pair("code", code)
            .append_pair("redirect_uri", &self.config.redirect_uri)
            .append_pair("client_id", &self.config.client_id)
            .append_pair("client_secret", &self.config.client_secret)
            .append_pair("code_verifier", code_verifier)
            .finish();
        let response = self
            .http
            .post(self.url(TOKEN_PATH)?)
            .header(ACCEPT, "application/json")
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .map_err(|error| AuthError::Network(error.without_url()))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|error| AuthError::Network(error.without_url()))?;
        if !status.is_success() {
            return Err(AuthError::Provider(Text::new(
                "auth.error.tokenStatus",
                &[
                    ("status", status.as_u16().to_string().into()),
                    ("detail", provider_error(&text).into()),
                ],
            )));
        }
        let value: Value = serde_json::from_str(&text).map_err(|error| {
            AuthError::Provider(Text::new(
                "auth.error.tokenJson",
                &[("error", error.to_string().into())],
            ))
        })?;
        if let Some(token_type) = value.get("token_type").and_then(Value::as_str) {
            if !token_type.eq_ignore_ascii_case("bearer") {
                return Err(AuthError::Provider(Text::new("auth.error.tokenType", &[])));
            }
        }
        value
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|token| !token.trim().is_empty())
            .map(str::to_string)
            .ok_or_else(|| AuthError::Provider(Text::new("auth.error.noAccessToken", &[])))
    }

    async fn get_json(&self, path: &str, token: &str) -> Result<Value, AuthError> {
        let response = self
            .http
            .get(self.url(path)?)
            .bearer_auth(token)
            .header(ACCEPT, "application/json")
            .send()
            .await
            .map_err(|error| AuthError::Network(error.without_url()))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|error| AuthError::Network(error.without_url()))?;
        if !status.is_success() {
            return Err(AuthError::Provider(Text::new(
                "auth.error.endpointStatus",
                &[
                    ("path", path.to_string().into()),
                    ("status", status.as_u16().to_string().into()),
                    ("detail", provider_error(&text).into()),
                ],
            )));
        }
        serde_json::from_str(&text).map_err(|error| {
            AuthError::Provider(Text::new(
                "auth.error.endpointJson",
                &[
                    ("path", path.to_string().into()),
                    ("error", error.to_string().into()),
                ],
            ))
        })
    }
}

/// Random PKCE code verifier (RFC 7636: 43-128 unreserved characters).
pub(super) fn new_code_verifier() -> Result<String, AuthError> {
    let bytes = random_bytes(32)?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

/// S256 code challenge of a verifier.
pub(super) fn code_challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// CasDoor reports roles and permissions either as plain names (UserInfo) or
/// as objects with `owner` and `name` (GetAccount). Keep both the bare name and
/// the qualified `owner/name` so either form can be configured.
fn claim_names(value: Option<&Value>) -> Vec<String> {
    fn push_name(output: &mut Vec<String>, owner: Option<&str>, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        output.push(name.to_string());
        if let Some(owner) = owner.map(str::trim).filter(|owner| !owner.is_empty()) {
            output.push(format!("{owner}/{name}"));
        }
    }
    let mut output = Vec::new();
    match value {
        Some(Value::String(name)) => push_name(&mut output, None, name),
        Some(Value::Array(items)) => {
            for item in items {
                match item {
                    Value::String(name) => push_name(&mut output, None, name),
                    Value::Object(map) => {
                        if let Some(name) = map.get("name").and_then(Value::as_str) {
                            push_name(&mut output, map.get("owner").and_then(Value::as_str), name);
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    output
}

fn merge_grants(roles: Vec<String>, permissions: Vec<String>) -> Vec<String> {
    let mut grants = roles;
    for permission in permissions {
        if !grants.contains(&permission) {
            grants.push(permission);
        }
    }
    grants
}

fn provider_error(text: &str) -> String {
    if let Ok(value) = serde_json::from_str::<Value>(text) {
        if let Some(message) = value
            .get("error")
            .and_then(Value::as_str)
            .or_else(|| value.get("message").and_then(Value::as_str))
        {
            return sanitize(message);
        }
    }
    sanitize(text)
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

    fn client() -> SsoClient {
        SsoClient::new(SsoConfig {
            endpoint: "https://sso.example.org".to_string(),
            client_id: "client".to_string(),
            client_secret: "secret".to_string(),
            redirect_uri: "https://app.example.org/auth/callback".to_string(),
            scope: "openid profile email".to_string(),
            ..SsoConfig::default()
        })
        .expect("client")
    }

    fn pairs(url: &Url) -> Vec<(String, String)> {
        url.query_pairs()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn authorization_request_uses_casdoor_endpoints_and_pkce() {
        let url = client()
            .authorization_url("state-123", "challenge")
            .expect("url");
        assert_eq!(url.path(), "/login/oauth/authorize");
        assert_eq!(
            pairs(&url),
            vec![
                ("response_type".to_string(), "code".to_string()),
                ("client_id".to_string(), "client".to_string()),
                (
                    "redirect_uri".to_string(),
                    "https://app.example.org/auth/callback".to_string()
                ),
                ("scope".to_string(), "openid profile email".to_string()),
                ("state".to_string(), "state-123".to_string()),
                ("code_challenge".to_string(), "challenge".to_string()),
                ("code_challenge_method".to_string(), "S256".to_string()),
            ]
        );
    }

    #[test]
    fn logout_url_is_rp_initiated() {
        let url = client()
            .logout_url("https://app.example.org/auth/logged-out", "idle")
            .expect("url");
        assert_eq!(url.path(), "/api/logout");
        assert_eq!(
            pairs(&url),
            vec![
                ("client_id".to_string(), "client".to_string()),
                (
                    "post_logout_redirect_uri".to_string(),
                    "https://app.example.org/auth/logged-out".to_string()
                ),
                ("state".to_string(), "idle".to_string()),
            ]
        );
    }

    #[test]
    fn pkce_challenge_matches_rfc_7636_vector() {
        assert_eq!(
            code_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let verifier = new_code_verifier().expect("verifier");
        assert_eq!(verifier.len(), 43);
        assert!(verifier
            .chars()
            .all(|character| character.is_ascii_alphanumeric()
                || character == '-'
                || character == '_'));
    }

    #[test]
    fn claim_names_accept_strings_and_objects() {
        let roles =
            serde_json::json!(["role-a", {"owner": "casbin", "name": "role-b"}, {"name": " "}, 7]);
        // Objects contribute both the bare name and the qualified form.
        assert_eq!(
            claim_names(Some(&roles)),
            vec![
                "role-a".to_string(),
                "role-b".to_string(),
                "casbin/role-b".to_string()
            ]
        );
        assert_eq!(
            claim_names(Some(&serde_json::json!("single"))),
            vec!["single".to_string()]
        );
        assert!(claim_names(Some(&serde_json::json!(null))).is_empty());
        assert!(claim_names(None).is_empty());
        assert_eq!(
            merge_grants(
                vec!["a".to_string()],
                vec!["a".to_string(), "b".to_string()]
            ),
            vec!["a".to_string(), "b".to_string()]
        );
    }

    #[test]
    fn endpoint_with_a_path_prefix_is_preserved() {
        let mut config = SsoConfig::default();
        config.endpoint = "https://sso.example.org/casdoor".to_string();
        let url = SsoClient::new(config)
            .expect("client")
            .url(USERINFO_PATH)
            .expect("url");
        assert_eq!(url.as_str(), "https://sso.example.org/casdoor/api/userinfo");
    }
}
