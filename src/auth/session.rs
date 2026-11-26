use crate::logs::now_ms;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::fmt::Write;

use super::AuthError;

const STATE_TTL_MS: u64 = 5 * 60 * 1_000;

#[derive(Debug, Clone)]
pub struct AuthSession {
    #[allow(dead_code)]
    pub subject: String,
    #[allow(dead_code)]
    pub display_name: Option<String>,
    pub expires_at: u64,
}

#[derive(Default)]
pub struct AuthState {
    sessions: RwLock<HashMap<String, AuthSession>>,
    pending_states: RwLock<HashMap<String, u64>>,
}

impl AuthState {
    pub fn create_state(&self) -> Result<String, AuthError> {
        let state = random_hex(24)?;
        self.pending_states
            .write()
            .insert(state.clone(), now_ms().saturating_add(STATE_TTL_MS));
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
    ) -> Result<String, AuthError> {
        let id = random_hex(32)?;
        let expires_at = now_ms().saturating_add(ttl_seconds.max(60).saturating_mul(1_000));
        self.sessions.write().insert(
            id.clone(),
            AuthSession {
                subject,
                display_name,
                expires_at,
            },
        );
        Ok(id)
    }

    pub fn session(&self, id: &str) -> Option<AuthSession> {
        let now = now_ms();
        let mut sessions = self.sessions.write();
        sessions.retain(|_, session| session.expires_at > now);
        sessions.get(id).cloned()
    }

    pub fn remove_session(&self, id: &str) {
        self.sessions.write().remove(id);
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
