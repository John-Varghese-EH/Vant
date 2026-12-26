use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::{DateTime, Duration, Utc};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum TokenError {
    #[error("Invalid token encoding")]
    InvalidEncoding,
    #[error("Invalid signature")]
    InvalidSignature,
    #[error("Token expired")]
    Expired,
    #[error("Token has been revoked")]
    Revoked,
    #[error("Token is not renewable")]
    NotRenewable,
    #[error("Invalid invite ticket: {0}")]
    InvalidInvite(String),
    #[error("Insufficient scope: required {0:?}")]
    InsufficientScope(TokenScope),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenScope {
    Inference,
    ModelsRead,
    TelemetryRead,
    Admin,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenClaims {
    pub jti: String,
    pub subject_peer_id: String,
    pub scopes: Vec<TokenScope>,
    pub issued_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct ScopedToken {
    pub claims: TokenClaims,
    pub encoded: String,
}

impl ScopedToken {
    pub fn issue(
        signing_key: &SigningKey,
        subject_peer_id: impl Into<String>,
        scopes: Vec<TokenScope>,
        ttl: Duration,
    ) -> Self {
        let now = Utc::now();
        let claims = TokenClaims {
            jti: uuid::Uuid::new_v4().to_string(),
            subject_peer_id: subject_peer_id.into(),
            scopes,
            issued_at: now,
            expires_at: now + ttl,
        };
        let payload = serde_json::to_vec(&claims).expect("TokenClaims serialization is infallible");
        let payload_b64 = URL_SAFE_NO_PAD.encode(&payload);
        let signature: Signature = signing_key.sign(payload_b64.as_bytes());
        let sig_b64 = URL_SAFE_NO_PAD.encode(signature.to_bytes());
        let encoded = format!("vant1.{}.{}", payload_b64, sig_b64);
        Self { claims, encoded }
    }

    pub fn verify(token_str: &str, verifying_key: &VerifyingKey) -> Result<Self, TokenError> {
        let mut parts = token_str.split('.');
        let version = parts.next().ok_or(TokenError::InvalidEncoding)?;
        let payload_b64 = parts.next().ok_or(TokenError::InvalidEncoding)?;
        let sig_b64 = parts.next().ok_or(TokenError::InvalidEncoding)?;
        if version != "vant1" || parts.next().is_some() {
            return Err(TokenError::InvalidEncoding);
        }

        let sig_bytes = URL_SAFE_NO_PAD
            .decode(sig_b64)
            .map_err(|_| TokenError::InvalidEncoding)?;
        let signature =
            Signature::from_slice(&sig_bytes).map_err(|_| TokenError::InvalidSignature)?;
        verifying_key
            .verify(payload_b64.as_bytes(), &signature)
            .map_err(|_| TokenError::InvalidSignature)?;

        let payload_bytes = URL_SAFE_NO_PAD
            .decode(payload_b64)
            .map_err(|_| TokenError::InvalidEncoding)?;
        let claims: TokenClaims =
            serde_json::from_slice(&payload_bytes).map_err(|_| TokenError::InvalidEncoding)?;

        if Utc::now() > claims.expires_at {
            return Err(TokenError::Expired);
        }

        Ok(Self {
            claims,
            encoded: token_str.to_string(),
        })
    }

    pub fn has_scope(&self, required: TokenScope) -> bool {
        self.claims.scopes.contains(&TokenScope::Admin) || self.claims.scopes.contains(&required)
    }

    pub fn require_scope(&self, required: TokenScope) -> Result<(), TokenError> {
        if self.has_scope(required) {
            Ok(())
        } else {
            Err(TokenError::InsufficientScope(required))
        }
    }
}

/// Capability-scoped, rotatable access token signed by the host's Ed25519 identity key.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccessTokenClaims {
    pub token_id: String,
    pub allowed_models: Vec<String>,
    pub issued_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub max_concurrent: u32,
    pub rpm_limit: u32,
    pub renewable: bool,
}

#[derive(Debug, Clone)]
pub struct AccessToken {
    pub claims: AccessTokenClaims,
    pub encoded: String,
}

impl AccessToken {
    pub fn issue(
        signing_key: &SigningKey,
        allowed_models: Vec<String>,
        ttl: Duration,
        max_concurrent: u32,
        rpm_limit: u32,
        renewable: bool,
    ) -> Self {
        let now = Utc::now();
        let claims = AccessTokenClaims {
            token_id: uuid::Uuid::new_v4().to_string(),
            allowed_models,
            issued_at: now,
            expires_at: now + ttl,
            max_concurrent,
            rpm_limit,
            renewable,
        };
        Self::sign_claims(signing_key, claims)
    }

    pub fn rotate(&self, signing_key: &SigningKey, ttl: Duration) -> Result<Self, TokenError> {
        if !self.claims.renewable {
            return Err(TokenError::NotRenewable);
        }
        let now = Utc::now();
        let mut next_claims = self.claims.clone();
        next_claims.issued_at = now;
        next_claims.expires_at = now + ttl;
        Ok(Self::sign_claims(signing_key, next_claims))
    }

    fn sign_claims(signing_key: &SigningKey, claims: AccessTokenClaims) -> Self {
        let payload =
            serde_json::to_vec(&claims).expect("AccessTokenClaims serialization is infallible");
        let payload_b64 = URL_SAFE_NO_PAD.encode(&payload);
        let signature: Signature = signing_key.sign(payload_b64.as_bytes());
        let sig_b64 = URL_SAFE_NO_PAD.encode(signature.to_bytes());
        let encoded = format!("vant2.{}.{}", payload_b64, sig_b64);
        Self { claims, encoded }
    }

    pub fn verify(
        token_str: &str,
        verifying_key: &VerifyingKey,
        revocations: Option<&RevocationStore>,
    ) -> Result<Self, TokenError> {
        let mut parts = token_str.split('.');
        let version = parts.next().ok_or(TokenError::InvalidEncoding)?;
        let payload_b64 = parts.next().ok_or(TokenError::InvalidEncoding)?;
        let sig_b64 = parts.next().ok_or(TokenError::InvalidEncoding)?;
        if version != "vant2" || parts.next().is_some() {
            return Err(TokenError::InvalidEncoding);
        }

        let sig_bytes = URL_SAFE_NO_PAD
            .decode(sig_b64)
            .map_err(|_| TokenError::InvalidEncoding)?;
        let signature =
            Signature::from_slice(&sig_bytes).map_err(|_| TokenError::InvalidSignature)?;
        verifying_key
            .verify(payload_b64.as_bytes(), &signature)
            .map_err(|_| TokenError::InvalidSignature)?;

        let payload_bytes = URL_SAFE_NO_PAD
            .decode(payload_b64)
            .map_err(|_| TokenError::InvalidEncoding)?;
        let claims: AccessTokenClaims =
            serde_json::from_slice(&payload_bytes).map_err(|_| TokenError::InvalidEncoding)?;

        if Utc::now() > claims.expires_at {
            return Err(TokenError::Expired);
        }

        if let Some(store) = revocations {
            if store.is_revoked(&claims.token_id) {
                return Err(TokenError::Revoked);
            }
        }

        Ok(Self {
            claims,
            encoded: token_str.to_string(),
        })
    }
}

/// Compact URL-safe invite ticket (`vant://<base64url>`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VantInvite {
    pub endpoint_id: String,
    pub relay_urls: Vec<String>,
    pub direct_addrs: Vec<String>,
    pub token: String,
}

impl VantInvite {
    pub fn encode(&self) -> String {
        let raw = serde_json::to_vec(self).expect("VantInvite serialization is infallible");
        format!("vant://{}", URL_SAFE_NO_PAD.encode(&raw))
    }

    pub fn decode(ticket: &str) -> Result<Self, TokenError> {
        let trimmed = ticket.trim();
        let b64 = trimmed
            .strip_prefix("vant://")
            .ok_or_else(|| TokenError::InvalidInvite("missing vant:// prefix".to_string()))?;
        let bytes = URL_SAFE_NO_PAD
            .decode(b64)
            .map_err(|e| TokenError::InvalidInvite(e.to_string()))?;
        serde_json::from_slice(&bytes).map_err(|e| TokenError::InvalidInvite(e.to_string()))
    }
}

/// In-memory + disk-persisted token revocation store.
#[derive(Debug, Clone)]
pub struct RevocationStore {
    revoked: HashSet<String>,
    path: Option<PathBuf>,
}

impl RevocationStore {
    pub fn in_memory() -> Self {
        Self {
            revoked: HashSet::new(),
            path: None,
        }
    }

    pub fn load_or_create(path: impl AsRef<Path>) -> Result<Self, std::io::Error> {
        let path_buf = path.as_ref().to_path_buf();
        if path_buf.exists() {
            let raw = std::fs::read_to_string(&path_buf)?;
            let ids: Vec<String> = serde_json::from_str(&raw).unwrap_or_default();
            Ok(Self {
                revoked: ids.into_iter().collect(),
                path: Some(path_buf),
            })
        } else {
            Ok(Self {
                revoked: HashSet::new(),
                path: Some(path_buf),
            })
        }
    }

    pub fn revoke(&mut self, token_id: impl Into<String>) -> Result<(), std::io::Error> {
        self.revoked.insert(token_id.into());
        if let Some(ref p) = self.path {
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut list: Vec<&String> = self.revoked.iter().collect();
            list.sort();
            let serialized = serde_json::to_string_pretty(&list).unwrap_or_else(|_| "[]".into());
            std::fs::write(p, serialized)?;
        }
        Ok(())
    }

    pub fn is_revoked(&self, token_id: &str) -> bool {
        self.revoked.contains(token_id)
    }

    pub fn list(&self) -> Vec<String> {
        let mut out: Vec<String> = self.revoked.iter().cloned().collect();
        out.sort();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::NodeIdentity;

    #[test]
    fn issue_verify_and_scope_check() {
        let id = NodeIdentity::generate().unwrap();
        let vk = id.signing_key.verifying_key();
        let tok = ScopedToken::issue(
            &id.signing_key,
            "peer-abc",
            vec![TokenScope::Inference, TokenScope::ModelsRead],
            Duration::hours(1),
        );

        let verified = ScopedToken::verify(&tok.encoded, &vk).unwrap();
        assert_eq!(verified.claims.subject_peer_id, "peer-abc");
        assert!(verified.require_scope(TokenScope::Inference).is_ok());
        assert!(matches!(
            verified.require_scope(TokenScope::Admin),
            Err(TokenError::InsufficientScope(TokenScope::Admin))
        ));
    }

    #[test]
    fn access_token_invite_and_revocation() {
        let id = NodeIdentity::generate().unwrap();
        let vk = id.signing_key.verifying_key();

        let tok = AccessToken::issue(
            &id.signing_key,
            vec!["qwen2.5-coder:32b".to_string()],
            Duration::hours(2),
            4,
            60,
            true,
        );

        let invite = VantInvite {
            endpoint_id: "endpoint-123".to_string(),
            relay_urls: vec!["https://relay.example.com".to_string()],
            direct_addrs: vec!["127.0.0.1:9000".to_string()],
            token: tok.encoded.clone(),
        };
        let encoded_invite = invite.encode();
        assert!(encoded_invite.starts_with("vant://"));
        let decoded_invite = VantInvite::decode(&encoded_invite).unwrap();
        assert_eq!(decoded_invite, invite);

        let mut store = RevocationStore::in_memory();
        let verified = AccessToken::verify(&decoded_invite.token, &vk, Some(&store)).unwrap();
        assert_eq!(verified.claims.max_concurrent, 4);

        let rotated = verified
            .rotate(&id.signing_key, Duration::hours(1))
            .unwrap();
        assert_eq!(rotated.claims.token_id, verified.claims.token_id);

        store.revoke(&verified.claims.token_id).unwrap();
        assert!(matches!(
            AccessToken::verify(&rotated.encoded, &vk, Some(&store)),
            Err(TokenError::Revoked)
        ));
    }
}
