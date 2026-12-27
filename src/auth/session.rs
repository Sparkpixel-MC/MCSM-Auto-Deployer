use crate::config::{Role, SsoConfig};
use crate::logs::now_ms;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::fmt::Write;
use std::sync::Arc;

use super::sso_client::{new_code_verifier, SsoClient};
use super::AuthError;
use crate::i18n::Text;

const STATE_TTL_MS: u64 = 5 * 60 * 1_000;
const MAX_PENDING_STATES: usize = 4_096;
const AUTH_ATTEMPT_WINDOW_MS: u64 = 60_000;
const MAX_AUTH_ATTEMPTS_PER_WINDOW: u32 = 20;
/// How long an ended session keeps reporting *why* it ended. Several requests
/// of the dashboard can be in flight when a session times out; all of them
/// must learn the same reason so the client takes the right action.
const ENDED_SESSION_MEMORY_MS: u64 = 10 * 60 * 1_000;
const MAX_REMEMBERED_ENDS: usize = 8_192;

#[derive(Debug, Clone)]
pub struct AuthSession {
    pub subject: String,
    pub display_name: Option<String>,
    /// Dashboard role resolved from the user's CasDoor roles at sign-in time.
    pub role: Role,
    pub expires_at: u64,
    /// Last request that represented real user activity. The dashboard's
    /// automatic polling does not update it, see `is_background_request`.
    pub last_active_at: u64,
    pub csrf: String,
}

/// Outcome of looking up a session cookie. Expired and idle sessions are
/// removed on lookup so they cannot be used again.
#[derive(Debug)]
pub enum SessionLookup {
    Active(AuthSession),
    Idle,
    Expired,
    Missing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EndReason {
    Idle,
    Expired,
}

impl EndReason {
    fn lookup(self) -> SessionLookup {
        match self {
            Self::Idle => SessionLookup::Idle,
            Self::Expired => SessionLookup::Expired,
        }
    }
}

#[derive(Clone)]
struct PendingLogin {
    expires_at: u64,
    /// PKCE verifier bound to this authorization request.
    code_verifier: String,
}

#[derive(Default)]
pub struct AuthState {
    sessions: RwLock<HashMap<String, AuthSession>>,
    ended_sessions: RwLock<HashMap<String, (EndReason, u64)>>,
    pending_states: RwLock<HashMap<String, PendingLogin>>,
    auth_attempts: RwLock<HashMap<String, (u64, u32)>>,
    sso_client: RwLock<Option<(String, Arc<SsoClient>)>>,
}

impl AuthState {
    /// Start an authorization request: returns the random `state` and the PKCE
    /// verifier that must be presented when the callback arrives.
    pub fn begin_login(&self) -> Result<(String, String), AuthError> {
        let now = now_ms();
        let mut states = self.pending_states.write();
        states.retain(|_, login| login.expires_at > now);
        if states.len() >= MAX_PENDING_STATES {
            return Err(AuthError::Internal(Text::new(
                "auth.error.tooManyPending",
                &[],
            )));
        }
        let state = random_hex(24)?;
        let code_verifier = new_code_verifier()?;
        states.insert(
            state.clone(),
            PendingLogin {
                expires_at: now.saturating_add(STATE_TTL_MS),
                code_verifier: code_verifier.clone(),
            },
        );
        Ok((state, code_verifier))
    }

    /// Consume a pending authorization request, returning its PKCE verifier.
    pub fn consume_state(&self, state: &str) -> Option<String> {
        let now = now_ms();
        let mut states = self.pending_states.write();
        states.retain(|_, login| login.expires_at > now);
        states
            .remove(state)
            .filter(|login| login.expires_at > now)
            .map(|login| login.code_verifier)
    }

    pub fn create_session(
        &self,
        subject: String,
        display_name: Option<String>,
        role: Role,
        ttl_seconds: u64,
    ) -> Result<(String, String), AuthError> {
        let id = random_hex(32)?;
        let csrf = random_hex(24)?;
        let now = now_ms();
        // Sessions whose cookie was discarded (browser closed, cookies
        // cleared) are never looked up again; drop them here so the map only
        // ever holds sessions that can still be used.
        let mut sessions = self.sessions.write();
        sessions.retain(|_, session| session.expires_at > now);
        sessions.insert(
            id.clone(),
            AuthSession {
                subject,
                display_name,
                role,
                expires_at: now.saturating_add(ttl_seconds.max(60).saturating_mul(1_000)),
                last_active_at: now,
                csrf: csrf.clone(),
            },
        );
        Ok((id, csrf))
    }

    /// Resolve a session id against its absolute lifetime and the idle timeout.
    pub fn lookup(&self, id: &str, idle_timeout_seconds: u64) -> SessionLookup {
        let now = now_ms();
        let Some(session) = self.sessions.read().get(id).cloned() else {
            return self.remembered_end(id, now);
        };
        let ended = if session.expires_at <= now {
            Some(EndReason::Expired)
        } else if idle_timed_out(&session, now, idle_timeout_seconds) {
            Some(EndReason::Idle)
        } else {
            None
        };
        match ended {
            Some(reason) => {
                self.sessions.write().remove(id);
                self.remember_end(id, reason, now);
                reason.lookup()
            }
            None => SessionLookup::Active(session),
        }
    }

    /// Record user activity on a live session.
    pub fn touch(&self, id: &str) {
        let now = now_ms();
        if let Some(session) = self.sessions.write().get_mut(id) {
            session.last_active_at = now;
        }
    }

    /// Explicit sign-out. Unlike a timeout this forgets the session at once.
    pub fn remove_session(&self, id: &str) {
        self.sessions.write().remove(id);
        self.ended_sessions.write().remove(id);
    }

    fn remember_end(&self, id: &str, reason: EndReason, now: u64) {
        let mut ended = self.ended_sessions.write();
        ended.retain(|_, (_, expiry)| *expiry > now);
        if ended.len() >= MAX_REMEMBERED_ENDS {
            ended.clear();
        }
        ended.insert(
            id.to_string(),
            (reason, now.saturating_add(ENDED_SESSION_MEMORY_MS)),
        );
    }

    fn remembered_end(&self, id: &str, now: u64) -> SessionLookup {
        self.ended_sessions
            .read()
            .get(id)
            .filter(|(_, expiry)| *expiry > now)
            .map(|(reason, _)| reason.lookup())
            .unwrap_or(SessionLookup::Missing)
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
        // Any field may change how requests to CasDoor are built, so the whole
        // config is the cache key. It is only ever compared, never logged.
        let fingerprint = format!("{config:?}");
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

fn idle_timed_out(session: &AuthSession, now: u64, idle_timeout_seconds: u64) -> bool {
    idle_timeout_seconds != 0
        && now.saturating_sub(session.last_active_at) >= idle_timeout_seconds.saturating_mul(1_000)
}

pub(super) fn random_bytes(count: usize) -> Result<Vec<u8>, AuthError> {
    let mut buffer = vec![0_u8; count];
    getrandom::getrandom(&mut buffer).map_err(|error| {
        AuthError::Internal(Text::new(
            "auth.error.randomFailed",
            &[("error", error.to_string().into())],
        ))
    })?;
    Ok(buffer)
}

fn random_hex(bytes: usize) -> Result<String, AuthError> {
    let buffer = random_bytes(bytes)?;
    let mut output = String::with_capacity(bytes.saturating_mul(2));
    for byte in buffer {
        let _ = write!(output, "{byte:02x}");
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sign_in(auth: &AuthState) -> String {
        auth.create_session("user-1".to_string(), None, Role::Admin, 3_600)
            .expect("session")
            .0
    }

    #[test]
    fn auth_attempts_are_rate_limited() {
        let auth = AuthState::default();
        for _ in 0..MAX_AUTH_ATTEMPTS_PER_WINDOW {
            assert!(auth.allow_auth_attempt("127.0.0.1"));
        }
        assert!(!auth.allow_auth_attempt("127.0.0.1"));
    }

    #[test]
    fn idle_sessions_are_removed_on_lookup() {
        let auth = AuthState::default();
        let id = sign_in(&auth);
        assert!(matches!(auth.lookup(&id, 1_800), SessionLookup::Active(_)));

        auth.sessions.write().get_mut(&id).unwrap().last_active_at = now_ms() - 1_800_000;
        assert!(matches!(auth.lookup(&id, 1_800), SessionLookup::Idle));
        // The session is gone, but the stale cookie keeps reporting the same
        // reason so concurrent requests agree on what to do.
        assert!(!auth.sessions.read().contains_key(&id));
        assert!(matches!(auth.lookup(&id, 1_800), SessionLookup::Idle));
        auth.remove_session(&id);
        assert!(matches!(auth.lookup(&id, 1_800), SessionLookup::Missing));

        // Activity keeps the session alive past the idle timeout, and a zero
        // idle timeout disables the check entirely.
        let id = sign_in(&auth);
        auth.sessions.write().get_mut(&id).unwrap().last_active_at = now_ms() - 1_000_000;
        auth.touch(&id);
        assert!(matches!(auth.lookup(&id, 1_800), SessionLookup::Active(_)));
        auth.sessions.write().get_mut(&id).unwrap().last_active_at = now_ms() - 1_800_000;
        assert!(matches!(auth.lookup(&id, 0), SessionLookup::Active(_)));
    }

    #[test]
    fn expired_sessions_are_removed_on_lookup() {
        let auth = AuthState::default();
        let id = sign_in(&auth);
        auth.sessions.write().get_mut(&id).unwrap().expires_at = now_ms();
        assert!(matches!(auth.lookup(&id, 1_800), SessionLookup::Expired));
        assert!(matches!(auth.lookup(&id, 1_800), SessionLookup::Expired));
        assert!(matches!(
            auth.lookup("never-issued", 1_800),
            SessionLookup::Missing
        ));
    }

    #[test]
    fn pending_login_state_is_single_use_and_bound_to_its_verifier() {
        let auth = AuthState::default();
        let (state, verifier) = auth.begin_login().expect("login");
        assert_ne!(state, verifier);
        assert_eq!(
            auth.consume_state(&state).as_deref(),
            Some(verifier.as_str())
        );
        assert_eq!(auth.consume_state(&state), None);
        assert_eq!(auth.consume_state("unknown"), None);

        let (state, _) = auth.begin_login().expect("login");
        auth.pending_states
            .write()
            .get_mut(&state)
            .unwrap()
            .expires_at = now_ms();
        assert_eq!(auth.consume_state(&state), None);
    }
}
