use crate::config::SsoConfig;
use crate::logs::now_ms;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::fmt::Write;
use std::sync::Arc;

use super::sso_client::SsoClient;
use super::AuthError;

const STATE_TTL_MS: u64 = 5 * 60 * 1_000;
const MAX_PENDING_STATES: usize = 4_096;
const AUTH_ATTEMPT_WINDOW_MS: u64 = 60_000;
const MAX_AUTH_ATTEMPTS_PER_WINDOW: u32 = 20;

#[derive(Debug, Clone)]
pub struct AuthSession {
    pub subject: String,
    #[allow(dead_code)]
    pub display_name: Option<String>,
    pub expires_at: u64,
    pub csrf: String,
}

#[derive(Default)]
pub struct AuthState {
    sessions: RwLock<HashMap<String, AuthSession>>,
    pending_states: RwLock<HashMap<String, u64>>,
    auth_attempts: RwLock<HashMap<String, (u64, u32)>>,
    sso_client: RwLock<Option<(String, Arc<SsoClient>)>>,
}

impl AuthState {
    pub fn create_state(&self) -> Result<String, AuthError> {
        let now = now_ms();
        let mut states = self.pending_states.write();
        states.retain(|_, expiry| *expiry > now);
        if states.len() >= MAX_PENDING_STATES {
            return Err(AuthError::Internal(
                "待处理登录过多，请稍后重试".to_string(),
            ));
        }
        let state = random_hex(24)?;
        states.insert(state.clone(), now.saturating_add(STATE_TTL_MS));
        Ok(state)
    }

    pub fn consume_state(&self, state: &str) -> bool {
        let now = now_ms();
        let mut states = self.pending_states.write();
        states.retain(|_, expiry| *expiry > now);
        match states.remove(state) {
            Some(expiry) => expiry > now,
            None => false,
        }
    }

    pub fn create_session(
        &self,
        subject: String,
        display_name: Option<String>,
        ttl_seconds: u64,
    ) -> Result<(String, String), AuthError> {
        let id = random_hex(32)?;
        let csrf = random_hex(24)?;
        let expires_at = now_ms().saturating_add(ttl_seconds.max(60).saturating_mul(1_000));
        self.sessions.write().insert(
            id.clone(),
            AuthSession {
                subject,
                display_name,
                expires_at,
                csrf: csrf.clone(),
            },
        );
        Ok((id, csrf))
    }

    pub fn session(&self, id: &str) -> Option<AuthSession> {
        let now = now_ms();
        let session = self.sessions.read().get(id).cloned()?;
        if session.expires_at <= now {
            self.sessions.write().remove(id);
            return None;
        }
        Some(session)
    }

    pub fn remove_session(&self, id: &str) {
        self.sessions.write().remove(id);
    }

    pub fn allow_auth_attempt(&self, key: &str) -> bool {
        let now = now_ms();
        let mut attempts = self.auth_attempts.write();
        attempts.retain(|_, (start, _)| now.saturating_sub(*start) < AUTH_ATTEMPT_WINDOW_MS);
        let entry = attempts.entry(key.to_string()).or_insert((now, 0));
        if now.saturating_sub(entry.0) >= AUTH_ATTEMPT_WINDOW_MS {
            *entry = (now, 0);
        }
        if entry.1 >= MAX_AUTH_ATTEMPTS_PER_WINDOW {
            return false;
        }
        entry.1 = entry.1.saturating_add(1);
        true
    }

    pub(crate) fn sso_client(&self, config: &SsoConfig) -> Result<Arc<SsoClient>, AuthError> {
        let fingerprint = format!(
            "{}|{}|{}|{}",
            config.token_url, config.userinfo_url, config.client_id, config.client_secret
        );
        let mut cache = self.sso_client.write();
        if let Some((cached, client)) = cache.as_ref() {
            if cached == &fingerprint {
                return Ok(Arc::clone(client));
            }
        }
        let client = Arc::new(SsoClient::new(config.clone())?);
        *cache = Some((fingerprint, Arc::clone(&client)));
        Ok(client)
    }
}

fn random_hex(bytes: usize) -> Result<String, AuthError> {
    let mut buffer = vec![0_u8; bytes];
    getrandom::getrandom(&mut buffer)
        .map_err(|error| AuthError::Internal(format!("无法生成安全随机数: {error}")))?;
    let mut output = String::with_capacity(bytes.saturating_mul(2));
    for byte in buffer {
        let _ = write!(output, "{byte:02x}");
    }
    Ok(output)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_attempts_are_rate_limited() {
        let auth = AuthState::default();
        for _ in 0..MAX_AUTH_ATTEMPTS_PER_WINDOW {
            assert!(auth.allow_auth_attempt("127.0.0.1"));
        }
        assert!(!auth.allow_auth_attempt("127.0.0.1"));
    }
}
