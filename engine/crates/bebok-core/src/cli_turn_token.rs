//! Short-lived, turn-scoped tokens for CLI hook callbacks.
//!
//! A CLI provider (Claude Code) is told to run `bebok-server cli-hook <event>`
//! before/after every tool call and at the end of the turn. That child process
//! has to talk back to *this* engine process over loopback HTTP, and it must not
//! be able to do anything else: the engine's own capability token
//! (`auth::token()`) is far too broad to hand to a hook command line.
//!
//! So the CLI provider gets a separate credential per turn:
//!
//! - **issued** when the turn starts (the provider's env carries
//!   `BEBOK_HOOK_TOKEN`),
//! - **scoped** to `(session, turn)` — a token of one session is refused by
//!   another session's hook route,
//! - **revoked** when the turn ends or is cancelled,
//! - **expired** after [`TURN_TOKEN_TTL`] as a last-resort safety net (a leaked
//!   token from a crashed engine must not stay valid forever).
//!
//! Unlike the PTY connect tickets (`bebok-pty::TicketStore`, single use) a turn
//! token is *reusable*: one turn makes many tool calls, and each one is a hook.
//! The pattern is the same otherwise: an in-memory `HashMap` behind a `Mutex`,
//! opportunistic cleanup on issue, no persistence anywhere.
//!
//! # Activation and persistent CLIs
//!
//! A token is issued **inactive**; the turn runner activates it at turn start
//! and revokes it at turn end, and the hook route denies `pre` for an inactive
//! token (fail-closed). With `extra.persistent = true` the CLI process outlives
//! the turn, but the token still does not: the session pool keeps the current
//! turn's token in a 0600 file (`BEBOK_HOOK_TOKEN_FILE`) that it rewrites at
//! every turn start and empties at the turn end. Session deletion revokes
//! the session's tokens (`revoke_session`), engine shutdown clears them all.
//! [`TurnTokenStore::issue_persistent`] / [`TurnTokenStore::set_turn_active`]
//! (process-lifetime tokens) are not used by the pool.
//!
//! Tokens are never written to disk by the store itself.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How long a turn token stays valid before it is rejected (hard ceiling; the
/// normal path revokes it at the end of the turn).
pub const TURN_TOKEN_TTL: Duration = Duration::from_secs(12 * 60 * 60);

/// The engine's own listening URL, e.g. `http://127.0.0.1:8787`. Set once by
/// `server::serve` after binding (the desktop sidecar binds a random port).
static ENGINE_BASE_URL: OnceLock<String> = OnceLock::new();

/// Remember the bound address so CLI turns can hand their hooks a URL.
pub fn set_engine_base_url(url: impl Into<String>) {
    let _ = ENGINE_BASE_URL.set(url.into());
}

/// The engine's base URL, when it is known (not in unit tests / MCP mode).
pub fn engine_base_url() -> Option<&'static str> {
    ENGINE_BASE_URL.get().map(String::as_str)
}

/// Issue the per-turn hook environment for a CLI session.
///
/// Returns `(token, env)`: the token so the caller can revoke it when the turn
/// ends, and the environment (`BEBOK_HOOK_URL`, `BEBOK_HOOK_TOKEN`) the CLI
/// child must see. `None` when the engine does not know its own address — then
/// no hooks are wired at all, which is safer than a URL pointing nowhere.
///
/// Lives in core (not the server route) because *every* path that builds a CLI
/// provider must issue it: a delegated child (`task` / `fleet`) runs in-process
/// here, and a child whose CLI has the managed profile's hooks but no
/// `BEBOK_HOOK_TOKEN` has every tool call denied fail-closed by `cli-hook`.
/// The token is scoped to the session it is issued for, so a child gets its own.
pub fn issue_hook_env(session: &str) -> Option<(String, Vec<(String, String)>)> {
    Some(issue_hook_env_at(engine_base_url()?, session))
}

/// The pure part of [`issue_hook_env`]: build the credential for one session
/// against a known engine `base` URL. Kept separate so tests can cover both the
/// "engine knows its address" and the "no address" cases without racing on the
/// process-wide [`ENGINE_BASE_URL`].
pub fn issue_hook_env_at(base: &str, session: &str) -> (String, Vec<(String, String)>) {
    let (token, _scope) = TurnTokenStore::global().issue(session);
    let env = vec![
        (
            "BEBOK_HOOK_URL".to_string(),
            format!("{}/cli-hook/{session}", base.trim_end_matches('/')),
        ),
        ("BEBOK_HOOK_TOKEN".to_string(), token.clone()),
    ];
    (token, env)
}

/// Revoke a turn token issued by [`issue_hook_env`].
pub fn revoke_hook_token(token: &str) {
    TurnTokenStore::global().revoke(token);
}

/// What a token is bound to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnScope {
    /// Bebok session id (the hook route's `{session}` path segment).
    pub session: String,
    /// Turn id, for diagnostics: one token per started turn.
    pub turn: String,
}

struct Token {
    scope: TurnScope,
    expires_at: Instant,
    /// Whether a turn is currently active for this token. `pre` hooks are
    /// denied when `false` (fail-closed).
    active: bool,
    /// Persistent tokens live as long as the CLI process (no TTL expiry).
    persistent: bool,
}

/// In-memory store of outstanding turn tokens.
#[derive(Default)]
pub struct TurnTokenStore {
    inner: Mutex<HashMap<String, Token>>,
}

impl TurnTokenStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// The process-wide store. The hook route and the turn runner must agree on
    /// exactly one instance, so it lives here rather than in `AppState` (the CLI
    /// child cannot be handed an `Arc`).
    pub fn global() -> &'static Self {
        static GLOBAL: OnceLock<TurnTokenStore> = OnceLock::new();
        GLOBAL.get_or_init(TurnTokenStore::new)
    }

    /// Issue a fresh token bound to `session`, using the default TTL.
    /// Token starts **inactive** — caller must `set_active(token,true)` at turn
    /// start (or use `issue_active` for tests / legacy callers).
    pub fn issue(&self, session: &str) -> (String, TurnScope) {
        self.issue_with_ttl(session, TURN_TOKEN_TTL)
    }

    /// Issue a token that is immediately active (convenience for tests and
    /// legacy one-shot callers that have not yet adopted explicit activation).
    pub fn issue_active(&self, session: &str) -> (String, TurnScope) {
        let (token, scope) = self.issue(session);
        self.set_active(&token, true);
        (token, scope)
    }

    /// Issue a persistent token (lives until explicitly revoked, no TTL).
    /// Starts inactive; caller must `set_active` / `set_turn_active` around
    /// each turn.
    pub fn issue_persistent(&self, session: &str) -> (String, TurnScope) {
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let scope = TurnScope {
            session: session.to_string(),
            turn: uuid::Uuid::new_v4().to_string(),
        };
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        inner.retain(|_, t| t.persistent || t.expires_at > now);
        inner.insert(
            token.clone(),
            Token {
                scope: scope.clone(),
                expires_at: now + TURN_TOKEN_TTL,
                active: false,
                persistent: true,
            },
        );
        (token, scope)
    }

    fn issue_with_ttl(&self, session: &str, ttl: Duration) -> (String, TurnScope) {
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let scope = TurnScope {
            session: session.to_string(),
            turn: uuid::Uuid::new_v4().to_string(),
        };
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        inner.retain(|_, t| t.persistent || t.expires_at > now);
        inner.insert(
            token.clone(),
            Token {
                scope: scope.clone(),
                expires_at: now + ttl,
                active: false,
                persistent: false,
            },
        );
        (token, scope)
    }

    /// Resolve a token to its scope. `None` when unknown or expired (persistent
    /// tokens never expire via TTL).
    pub fn validate(&self, token: &str) -> Option<TurnScope> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let t = inner.get(token)?;
        if !t.persistent && t.expires_at <= Instant::now() {
            return None;
        }
        Some(t.scope.clone())
    }

    /// Whether the token's turn is currently active.
    pub fn is_active(&self, token: &str) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.get(token).is_some_and(|t| t.active)
    }

    /// Set the active flag for one token. Returns whether the token existed.
    pub fn set_active(&self, token: &str, active: bool) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(t) = inner.get_mut(token) {
            t.active = active;
            true
        } else {
            false
        }
    }

    /// Set the active flag for all tokens of a session.
    /// Returns number of tokens updated.
    pub fn set_turn_active(&self, session: &str, active: bool) -> usize {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut n = 0;
        for t in inner.values_mut().filter(|t| t.scope.session == session) {
            t.active = active;
            n += 1;
        }
        n
    }

    /// Drop one token (turn finished / cancelled). Returns whether it existed.
    pub fn revoke(&self, token: &str) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(token)
            .is_some()
    }

    /// Drop every token of one session (session deleted, engine-side cleanup).
    pub fn revoke_session(&self, session: &str) -> usize {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let before = inner.len();
        inner.retain(|_, t| t.scope.session != session);
        before - inner.len()
    }

    /// Drop all tokens (engine shutdown).
    pub fn clear_all(&self) -> usize {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let n = inner.len();
        inner.clear();
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_validates_to_its_scope() {
        let store = TurnTokenStore::new();
        let (token, scope) = store.issue("sess-1");
        assert_eq!(store.validate(&token), Some(scope));
    }

    #[test]
    fn revoked_token_is_rejected() {
        let store = TurnTokenStore::new();
        let (token, _) = store.issue("sess-1");
        assert!(store.revoke(&token));
        assert!(store.validate(&token).is_none());
        assert!(!store.revoke(&token), "second revoke is a no-op");
    }

    #[test]
    fn expired_token_is_rejected() {
        let store = TurnTokenStore::new();
        let (token, _) = store.issue_with_ttl("sess-1", Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(5));
        assert!(store.validate(&token).is_none());
    }

    #[test]
    fn revoking_a_session_leaves_other_sessions_alone() {
        let store = TurnTokenStore::new();
        let (a, _) = store.issue("sess-a");
        let (b, _) = store.issue("sess-b");
        assert_eq!(store.revoke_session("sess-a"), 1);
        assert!(store.validate(&a).is_none());
        assert!(store.validate(&b).is_some());
    }

    #[test]
    fn hook_env_points_at_the_session_and_carries_a_valid_token() {
        let (token, env) = issue_hook_env_at("http://127.0.0.1:8787", "child-1");
        let get = |key: &str| env.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        assert_eq!(
            get("BEBOK_HOOK_URL"),
            Some("http://127.0.0.1:8787/cli-hook/child-1")
        );
        assert_eq!(get("BEBOK_HOOK_TOKEN"), Some(token.as_str()));
        assert_eq!(env.len(), 2);

        let scope = TurnTokenStore::global()
            .validate(&token)
            .expect("issued token validates");
        assert_eq!(scope.session, "child-1", "scoped to the child session");

        revoke_hook_token(&token);
        assert!(TurnTokenStore::global().validate(&token).is_none());
    }

    #[test]
    fn persistent_token_does_not_expire_via_ttl() {
        let store = TurnTokenStore::new();
        let (token, scope) = store.issue_persistent("sess-p");
        // Even with a short sleep, persistent token still validates.
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(store.validate(&token), Some(scope));
        assert!(!store.is_active(&token), "starts inactive");
        store.set_active(&token, true);
        assert!(store.is_active(&token));
        store.set_active(&token, false);
        assert!(!store.is_active(&token));
    }

    #[test]
    fn issuing_a_persistent_token_keeps_the_others() {
        let store = TurnTokenStore::new();
        let (a, _) = store.issue_persistent("sess-a");
        let (b, _) = store.issue_persistent("sess-b");
        let (c, _) = store.issue("sess-c");
        let (d, _) = store.issue_persistent("sess-d");
        assert!(store.validate(&a).is_some());
        assert!(store.validate(&b).is_some());
        assert!(store.validate(&c).is_some());
        assert!(store.validate(&d).is_some());
    }

    #[test]
    fn set_turn_active_toggles_all_session_tokens() {
        let store = TurnTokenStore::new();
        let (a, _) = store.issue("sess-x");
        let (b, _) = store.issue("sess-x");
        let (c, _) = store.issue("sess-y");
        assert_eq!(store.set_turn_active("sess-x", true), 2);
        assert!(store.is_active(&a));
        assert!(store.is_active(&b));
        assert!(!store.is_active(&c));
        assert_eq!(store.set_turn_active("sess-x", false), 2);
        assert!(!store.is_active(&a));
    }

    #[test]
    fn clear_all_removes_everything() {
        let store = TurnTokenStore::new();
        let (a, _) = store.issue("sess-1");
        let (b, _) = store.issue_persistent("sess-2");
        assert_eq!(store.clear_all(), 2);
        assert!(store.validate(&a).is_none());
        assert!(store.validate(&b).is_none());
    }
}
