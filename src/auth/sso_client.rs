use crate::config::SsoConfig;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::{Client, Url};
use serde_json::Value;
use std::time::Duration;

use super::AuthError;

#[derive(Debug, Clone)]
pub struct SsoUser {
    pub subject: String,
    pub display_name: Option<String>,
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

    pub fn authorization_url(&self, state: &str) -> Result<Url, AuthError> {
        let mut url = Url::parse(&self.config.authorize_url)
            .map_err(|error| AuthError::Config(format!("authorize_url 无效: {error}")))?;
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair("response_type", "code")
                .append_pair("client_id", &self.config.client_id)
                .append_pair("redirect_uri", &self.config.redirect_uri)
                .append_pair("scope", &self.config.scope)
                .append_pair("state", state);
        }
        Ok(url)
    }

    pub async fn complete_login(&self, code: &str) -> Result<SsoUser, AuthError> {
        let token = self.exchange_code(code).await?;
        self.userinfo(&token).await
    }

    async fn exchange_code(&self, code: &str) -> Result<String, AuthError> {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "authorization_code")
            .append_pair("code", code)
            .append_pair("redirect_uri", &self.config.redirect_uri)
            .append_pair("client_id", &self.config.client_id)
            .append_pair("client_secret", &self.config.client_secret)
            .finish();
        let response = self
            .http
            .post(&self.config.token_url)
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
            return Err(AuthError::Provider(format!(
                "Token 端点返回 HTTP {}: {}",
                status.as_u16(),
                provider_error(&text)
            )));
        }
        let value: Value = serde_json::from_str(&text)
            .map_err(|error| AuthError::Provider(format!("Token 响应不是 JSON: {error}")))?;
        if let Some(token_type) = value.get("token_type").and_then(Value::as_str) {
            if !token_type.eq_ignore_ascii_case("bearer") {
                return Err(AuthError::Provider("Token 类型不是 Bearer".to_string()));
            }
        }
        value
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|token| !token.trim().is_empty())
            .map(str::to_string)
            .ok_or_else(|| AuthError::Provider("Token 响应缺少 access_token".to_string()))
    }

    async fn userinfo(&self, token: &str) -> Result<SsoUser, AuthError> {
        let response = self
            .http
            .get(&self.config.userinfo_url)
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
            return Err(AuthError::Provider(format!(
                "UserInfo 端点返回 HTTP {}: {}",
                status.as_u16(),
                provider_error(&text)
            )));
        }
        let value: Value = serde_json::from_str(&text)
            .map_err(|error| AuthError::Provider(format!("UserInfo 响应不是 JSON: {error}")))?;
        let subject = value
            .get("sub")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| AuthError::Provider("UserInfo 响应缺少 sub".to_string()))?
            .to_string();
        let display_name = ["name", "preferred_username", "email"]
            .iter()
            .find_map(|key| value.get(*key).and_then(Value::as_str))
            .filter(|value| !value.trim().is_empty())
            .map(str::to_string);
        Ok(SsoUser {
            subject,
            display_name,
        })
    }
}

fn provider_error(text: &str) -> String {
    if let Ok(value) = serde_json::from_str::<Value>(text) {
        if let Some(message) = value.get("error").and_then(Value::as_str) {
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
