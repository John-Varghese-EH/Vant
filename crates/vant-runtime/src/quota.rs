use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::AbortHandle;

#[derive(Debug, Error)]
pub enum QuotaError {
    #[error("429 Too Many Requests: {reason}")]
    TooManyRequests {
        retry_after_secs: u64,
        reason: String,
    },
}

struct TokenQuotaState {
    max_concurrent: u32,
    semaphore: Arc<Semaphore>,
    timestamps: VecDeque<Instant>,
    active_aborts: Vec<AbortHandle>,
}

pub struct QuotaPermit {
    _permit: OwnedSemaphorePermit,
}

/// Enforces per-token concurrency limits, sliding-window RPM limits, and instant abort on disconnect/revocation.
#[derive(Clone)]
pub struct QuotaManager {
    inner: Arc<Mutex<HashMap<String, TokenQuotaState>>>,
}

impl QuotaManager {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn acquire(
        &self,
        token_id: &str,
        max_concurrent: u32,
        rpm_limit: u32,
    ) -> Result<QuotaPermit, QuotaError> {
        let now = Instant::now();
        let window = Duration::from_secs(60);

        let sem = {
            let mut map = self.inner.lock().expect("quota mutex poisoned");
            let state = map
                .entry(token_id.to_string())
                .or_insert_with(|| TokenQuotaState {
                    max_concurrent: max_concurrent.max(1),
                    semaphore: Arc::new(Semaphore::new(max_concurrent.max(1) as usize)),
                    timestamps: VecDeque::new(),
                    active_aborts: Vec::new(),
                });

            if state.max_concurrent != max_concurrent.max(1) {
                state.max_concurrent = max_concurrent.max(1);
                state.semaphore = Arc::new(Semaphore::new(state.max_concurrent as usize));
            }

            while let Some(&front) = state.timestamps.front() {
                if now.duration_since(front) >= window {
                    state.timestamps.pop_front();
                } else {
                    break;
                }
            }

            if rpm_limit > 0 && state.timestamps.len() >= rpm_limit as usize {
                let oldest = *state.timestamps.front().unwrap();
                let wait = window.saturating_sub(now.duration_since(oldest));
                return Err(QuotaError::TooManyRequests {
                    retry_after_secs: wait.as_secs().max(1),
                    reason: format!("RPM limit ({}) exceeded for token {}", rpm_limit, token_id),
                });
            }

            state.timestamps.push_back(now);
            state.semaphore.clone()
        };

        let permit = sem
            .try_acquire_owned()
            .map_err(|_| QuotaError::TooManyRequests {
                retry_after_secs: 1,
                reason: format!(
                    "max_concurrent limit ({}) exceeded for token {}",
                    max_concurrent, token_id
                ),
            })?;

        Ok(QuotaPermit { _permit: permit })
    }

    pub fn register_upstream_task(&self, token_id: &str, handle: AbortHandle) {
        let mut map = self.inner.lock().expect("quota mutex poisoned");
        let state = map
            .entry(token_id.to_string())
            .or_insert_with(|| TokenQuotaState {
                max_concurrent: 1,
                semaphore: Arc::new(Semaphore::new(1)),
                timestamps: VecDeque::new(),
                active_aborts: Vec::new(),
            });
        state.active_aborts.retain(|h| !h.is_finished());
        state.active_aborts.push(handle);
    }

    /// Aborts all active upstream HTTP inference tasks belonging to `token_id`.
    pub fn cancel_token_tasks(&self, token_id: &str) -> usize {
        let mut map = self.inner.lock().expect("quota mutex poisoned");
        let Some(state) = map.get_mut(token_id) else {
            return 0;
        };
        let mut aborted = 0usize;
        for handle in state.active_aborts.drain(..) {
            handle.abort();
            aborted += 1;
        }
        aborted
    }
}

impl Default for QuotaManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_max_concurrent_and_rpm_with_429() {
        let mgr = QuotaManager::new();

        // Concurrency limit = 1
        let p1 = mgr.acquire("tok-c", 1, 60).unwrap();
        let err = mgr.acquire("tok-c", 1, 60);
        assert!(matches!(
            err,
            Err(QuotaError::TooManyRequests {
                retry_after_secs: 1,
                ..
            })
        ));
        drop(p1);

        // RPM limit = 2
        let _a = mgr.acquire("tok-r", 4, 2).unwrap();
        let _b = mgr.acquire("tok-r", 4, 2).unwrap();
        let rpm_err = mgr.acquire("tok-r", 4, 2);
        assert!(matches!(rpm_err, Err(QuotaError::TooManyRequests { .. })));
    }

    #[tokio::test]
    async fn cancels_active_upstream_tasks_on_revoke() {
        let mgr = QuotaManager::new();
        let task = tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
        mgr.register_upstream_task("tok-x", task.abort_handle());
        assert_eq!(mgr.cancel_token_tasks("tok-x"), 1);
        let res = task.await;
        assert!(res.unwrap_err().is_cancelled());
    }
}
