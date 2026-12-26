use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::tokens::{ScopedToken, TokenScope};

#[derive(Debug, Error)]
pub enum PolicyError {
    #[error("Route '{0}' is not in the inference allowlist")]
    RouteNotAllowed(String),
    #[error("Payload size {size} exceeds limit {limit}")]
    PayloadTooLarge { size: usize, limit: usize },
    #[error("Scope denied: {0:?}")]
    ScopeDenied(TokenScope),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustTier {
    Personal,
    EnterpriseInternal,
    RegulatedTee,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccessPolicy {
    pub trust_tier: TrustTier,
    pub max_payload_bytes: usize,
    pub max_concurrent_requests: usize,
    pub allowed_routes: Vec<String>,
}

impl Default for AccessPolicy {
    fn default() -> Self {
        Self {
            trust_tier: TrustTier::Personal,
            max_payload_bytes: 16 * 1024 * 1024,
            max_concurrent_requests: 8,
            allowed_routes: vec![
                "/".to_string(),
                "/api/version".to_string(),
                "/api/tags".to_string(),
                "/api/show".to_string(),
                "/api/ps".to_string(),
                "/api/chat".to_string(),
                "/api/generate".to_string(),
                "/v1/models".to_string(),
                "/v1/chat/completions".to_string(),
                "/v1/responses".to_string(),
                "/v1/messages".to_string(),
                "/v1/messages/count_tokens".to_string(),
                "/v1/images/generations".to_string(),
            ],
        }
    }
}

impl AccessPolicy {
    pub fn check_route_allowed(&self, path: &str) -> Result<(), PolicyError> {
        let normalized = path.split('?').next().unwrap_or(path);
        if self
            .allowed_routes
            .iter()
            .any(|allowed| allowed == normalized)
        {
            Ok(())
        } else {
            Err(PolicyError::RouteNotAllowed(normalized.to_string()))
        }
    }

    pub fn check_payload_size(&self, size: usize) -> Result<(), PolicyError> {
        if size > self.max_payload_bytes {
            Err(PolicyError::PayloadTooLarge {
                size,
                limit: self.max_payload_bytes,
            })
        } else {
            Ok(())
        }
    }

    pub fn check_token_scope(&self, token: &ScopedToken, required: TokenScope) -> Result<(), PolicyError> {
        if token.has_scope(required) {
            Ok(())
        } else {
            Err(PolicyError::ScopeDenied(required))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_allowlist_blocks_admin_paths() {
        let policy = AccessPolicy::default();
        assert!(policy.check_route_allowed("/v1/chat/completions").is_ok());
        assert!(policy.check_route_allowed("/v1/messages?beta=true").is_ok());
        assert!(matches!(
            policy.check_route_allowed("/admin/shutdown"),
            Err(PolicyError::RouteNotAllowed(_))
        ));
    }

    #[test]
    fn payload_limit_enforced() {
        let policy = AccessPolicy {
            max_payload_bytes: 1024,
            ..Default::default()
        };
        assert!(policy.check_payload_size(512).is_ok());
        assert!(matches!(
            policy.check_payload_size(2048),
            Err(PolicyError::PayloadTooLarge { .. })
        ));
    }
}
