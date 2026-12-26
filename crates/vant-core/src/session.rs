use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use thiserror::Error;
use tokio::sync::watch;

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("Concurrent session limit ({limit}) reached for token {token_id}")]
    ConcurrencyLimitReached { token_id: String, limit: u32 },
    #[error("Token {0} is revoked")]
    TokenRevoked(String),
}

struct SessionEntry {
    token_id: String,
    #[allow(dead_code)]
    peer_id: String,
    cancel_tx: watch::Sender<bool>,
}

pub struct ActiveSessionGuard {
    session_id: String,
    cancel_rx: watch::Receiver<bool>,
    manager: Arc<SessionManagerInner>,
}

impl ActiveSessionGuard {
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn is_cancelled(&self) -> bool {
        *self.cancel_rx.borrow()
    }

    pub async fn cancelled(&mut self) {
        if *self.cancel_rx.borrow() {
            return;
        }
        while self.cancel_rx.changed().await.is_ok() {
            if *self.cancel_rx.borrow() {
                return;
            }
        }
    }
}

impl Drop for ActiveSessionGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.manager.sessions.lock() {
            guard.remove(&self.session_id);
        }
    }
}

struct SessionManagerInner {
    sessions: Mutex<HashMap<String, SessionEntry>>,
}

#[derive(Clone)]
pub struct SessionManager {
    inner: Arc<SessionManagerInner>,
}

impl SessionManager {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(SessionManagerInner {
                sessions: Mutex::new(HashMap::new()),
            }),
        }
    }

    pub fn register_session(
        &self,
        token_id: &str,
        peer_id: &str,
        max_concurrent: u32,
    ) -> Result<ActiveSessionGuard, SessionError> {
        let mut guard = self
            .inner
            .sessions
            .lock()
            .expect("session mutex poisoned");

        let active_for_token = guard
            .values()
            .filter(|entry| entry.token_id == token_id)
            .count() as u32;

        if max_concurrent > 0 && active_for_token >= max_concurrent {
            return Err(SessionError::ConcurrencyLimitReached {
                token_id: token_id.to_string(),
                limit: max_concurrent,
            });
        }

        let session_id = uuid::Uuid::new_v4().to_string();
        let (cancel_tx, cancel_rx) = watch::channel(false);
        guard.insert(
            session_id.clone(),
            SessionEntry {
                token_id: token_id.to_string(),
                peer_id: peer_id.to_string(),
                cancel_tx,
            },
        );

        Ok(ActiveSessionGuard {
            session_id,
            cancel_rx,
            manager: self.inner.clone(),
        })
    }

    pub fn revoke_token(&self, token_id: &str) -> usize {
        let guard = self
            .inner
            .sessions
            .lock()
            .expect("session mutex poisoned");
        let mut terminated = 0usize;
        for entry in guard.values() {
            if entry.token_id == token_id {
                let _ = entry.cancel_tx.send(true);
                terminated += 1;
            }
        }
        terminated
    }

    pub fn active_count_for_token(&self, token_id: &str) -> usize {
        self.inner
            .sessions
            .lock()
            .expect("session mutex poisoned")
            .values()
            .filter(|e| e.token_id == token_id)
            .count()
    }

    pub fn total_active(&self) -> usize {
        self.inner
            .sessions
            .lock()
            .expect("session mutex poisoned")
            .len()
    }
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn concurrency_limit_and_instant_revocation() {
        let mgr = SessionManager::new();
        let mut g1 = mgr.register_session("tok-1", "peer-a", 1).unwrap();
        assert!(matches!(
            mgr.register_session("tok-1", "peer-b", 1),
            Err(SessionError::ConcurrencyLimitReached { limit: 1, .. })
        ));

        let terminated = mgr.revoke_token("tok-1");
        assert_eq!(terminated, 1);
        g1.cancelled().await;
        assert!(g1.is_cancelled());

        drop(g1);
        assert_eq!(mgr.active_count_for_token("tok-1"), 0);
    }
}
