use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tokio::sync::mpsc;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WebhookEventType {
    #[serde(rename = "peer.offline")]
    PeerOffline,
    #[serde(rename = "peer.recovered")]
    PeerRecovered,
    #[serde(rename = "token.issued")]
    TokenIssued,
    #[serde(rename = "token.revoked")]
    TokenRevoked,
    #[serde(rename = "quota.exceeded")]
    QuotaExceeded,
    #[serde(rename = "failover.triggered")]
    FailoverTriggered,
    #[serde(rename = "security.blocked_route")]
    SecurityBlockedRoute,
}

impl WebhookEventType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::PeerOffline => "peer.offline",
            Self::PeerRecovered => "peer.recovered",
            Self::TokenIssued => "token.issued",
            Self::TokenRevoked => "token.revoked",
            Self::QuotaExceeded => "quota.exceeded",
            Self::FailoverTriggered => "failover.triggered",
            Self::SecurityBlockedRoute => "security.blocked_route",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebhookEvent {
    pub id: String,
    pub event_type: WebhookEventType,
    pub timestamp: DateTime<Utc>,
    pub payload: serde_json::Value,
}

impl WebhookEvent {
    pub fn new(event_type: WebhookEventType, payload: serde_json::Value) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            event_type,
            timestamp: Utc::now(),
            payload,
        }
    }
}

#[derive(Debug, Clone)]
pub struct WebhookConfig {
    pub url: String,
    pub secret: String,
    pub max_retries: u32,
    pub base_backoff: Duration,
}

impl WebhookConfig {
    pub fn new(url: impl Into<String>, secret: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            secret: secret.into(),
            max_retries: 3,
            base_backoff: Duration::from_millis(200),
        }
    }
}

/// Computes RFC 2104 HMAC-SHA256 formatted as `sha256=<hex>`.
pub fn sign_webhook_payload(secret: &str, payload: &[u8]) -> String {
    const BLOCK_SIZE: usize = 64;
    let key_bytes = secret.as_bytes();
    let mut key_block = [0u8; BLOCK_SIZE];
    if key_bytes.len() > BLOCK_SIZE {
        let hashed = Sha256::digest(key_bytes);
        key_block[..hashed.len()].copy_from_slice(&hashed);
    } else {
        key_block[..key_bytes.len()].copy_from_slice(key_bytes);
    }

    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(payload);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    let mac = outer.finalize();

    format!("sha256={}", hex::encode(mac))
}

/// Constant-time verification of `X-Vant-Signature-256`.
pub fn verify_webhook_signature(secret: &str, payload: &[u8], header_sig: &str) -> bool {
    let expected = sign_webhook_payload(secret, payload);
    let a = expected.as_bytes();
    let b = header_sig.trim().as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[derive(Clone)]
pub struct WebhookDispatcher {
    tx: Option<mpsc::Sender<WebhookEvent>>,
}

impl WebhookDispatcher {
    pub fn disabled() -> Self {
        Self { tx: None }
    }

    pub fn spawn(cfg: WebhookConfig) -> Self {
        let (tx, mut rx) = mpsc::channel::<WebhookEvent>(256);
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap_or_default();

        tokio::spawn(async move {
            while let Some(event) = rx.recv().await {
                let body = match serde_json::to_vec(&event) {
                    Ok(b) => b,
                    Err(e) => {
                        log::warn!("Failed to serialize webhook event {}: {}", event.id, e);
                        continue;
                    }
                };
                let sig = sign_webhook_payload(&cfg.secret, &body);
                let attempts = cfg.max_retries.max(1);

                for attempt in 0..attempts {
                    let res = client
                        .post(&cfg.url)
                        .header("content-type", "application/json")
                        .header("x-vant-event", event.event_type.as_str())
                        .header("x-vant-delivery-id", &event.id)
                        .header("x-vant-signature-256", &sig)
                        .body(body.clone())
                        .send()
                        .await;

                    match res {
                        Ok(r) if r.status().is_success() => break,
                        Ok(r) => {
                            log::warn!(
                                "Webhook {} attempt {}/{} returned HTTP {}",
                                event.id,
                                attempt + 1,
                                attempts,
                                r.status()
                            );
                        }
                        Err(e) => {
                            log::warn!(
                                "Webhook {} attempt {}/{} failed: {}",
                                event.id,
                                attempt + 1,
                                attempts,
                                e
                            );
                        }
                    }

                    if attempt + 1 < attempts {
                        let backoff = cfg.base_backoff.saturating_mul(1u32 << attempt);
                        tokio::time::sleep(backoff).await;
                    }
                }
            }
        });

        Self { tx: Some(tx) }
    }

    pub fn emit(&self, event: WebhookEvent) -> bool {
        let Some(tx) = &self.tx else {
            return false;
        };
        tx.try_send(event).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Bytes, http::HeaderMap, http::StatusCode, routing::post, Router};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;
    use tokio::sync::Notify;

    #[test]
    fn hmac_sha256_sign_and_verify() {
        let secret = "vant-webhook-secret-2026";
        let payload = br#"{"event":"token.revoked"}"#;
        let sig = sign_webhook_payload(secret, payload);
        assert!(sig.starts_with("sha256="));
        assert!(verify_webhook_signature(secret, payload, &sig));
        assert!(!verify_webhook_signature("wrong-secret", payload, &sig));
        assert!(!verify_webhook_signature(secret, b"tampered", &sig));
    }

    #[tokio::test]
    async fn webhook_dispatcher_retries_and_signs_requests() {
        let attempts = Arc::new(AtomicU32::new(0));
        let verified_ok = Arc::new(AtomicU32::new(0));
        let done = Arc::new(Notify::new());
        let secret = "test-secret-xyz";

        let att_c = attempts.clone();
        let ver_c = verified_ok.clone();
        let done_c = done.clone();

        let app = Router::new().route(
            "/hook",
            post(move |headers: HeaderMap, body: Bytes| {
                let att = att_c.clone();
                let ver = ver_c.clone();
                let notify = done_c.clone();
                async move {
                    let count = att.fetch_add(1, Ordering::SeqCst) + 1;
                    let sig = headers
                        .get("x-vant-signature-256")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    let ev = headers
                        .get("x-vant-event")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if verify_webhook_signature(secret, &body, sig)
                        && ev == "security.blocked_route"
                    {
                        ver.fetch_add(1, Ordering::SeqCst);
                    }
                    if count < 3 {
                        return StatusCode::INTERNAL_SERVER_ERROR;
                    }
                    notify.notify_one();
                    StatusCode::OK
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dispatcher = WebhookDispatcher::spawn(WebhookConfig {
            url: format!("http://{}/hook", addr),
            secret: secret.to_string(),
            max_retries: 3,
            base_backoff: Duration::from_millis(10),
        });

        assert!(dispatcher.emit(WebhookEvent::new(
            WebhookEventType::SecurityBlockedRoute,
            serde_json::json!({"path": "/api/create"}),
        )));

        tokio::time::timeout(Duration::from_secs(3), done.notified())
            .await
            .expect("webhook did not succeed after retries");

        assert_eq!(attempts.load(Ordering::SeqCst), 3);
        assert_eq!(verified_ok.load(Ordering::SeqCst), 3);
        server.abort();
    }
}
