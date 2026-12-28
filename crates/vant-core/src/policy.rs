use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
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

    pub fn check_token_scope(
        &self,
        token: &ScopedToken,
        required: TokenScope,
    ) -> Result<(), PolicyError> {
        if token.has_scope(required) {
            Ok(())
        } else {
            Err(PolicyError::ScopeDenied(required))
        }
    }
}

/// Optional read-only enterprise MDM policy loaded from `/etc/vant/policy.toml`
/// (Linux/macOS) or `C:\ProgramData\Vant\policy.toml` (Windows).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SystemPolicy {
    pub pinned_relays: Option<Vec<String>>,
    pub disable_public_relays: bool,
    pub block_cloud_fallback: bool,
    pub allowed_model_formats: Vec<String>,
    pub max_token_ttl_seconds: Option<u64>,
    pub disable_self_update: bool,
    pub pinned_version: Option<String>,
}

impl SystemPolicy {
    pub fn default_path() -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(r"C:\ProgramData\Vant\policy.toml")
        } else {
            PathBuf::from("/etc/vant/policy.toml")
        }
    }

    pub fn load_default() -> Self {
        Self::load_from_path(Self::default_path()).unwrap_or_default()
    }

    pub fn load_from_path(path: impl AsRef<Path>) -> Result<Self, String> {
        let p = path.as_ref();
        if !p.exists() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(p).map_err(|e| format!("read policy: {}", e))?;
        toml::from_str(&raw).map_err(|e| format!("parse {}: {}", p.display(), e))
    }

    /// Enforces `max_token_ttl_seconds` over user-supplied CLI `--ttl`.
    pub fn enforce_ttl_seconds(&self, requested_secs: u64) -> u64 {
        if let Some(cap) = self.max_token_ttl_seconds {
            if requested_secs > cap {
                log::warn!(
                    "[Policy] Enterprise MDM policy capped token TTL from {}s to {}s (max_token_ttl_seconds)",
                    requested_secs,
                    cap
                );
                return cap;
            }
        }
        requested_secs
    }

    /// Resolves effective relay URLs and public-relay disablement, overriding CLI flags when set.
    pub fn resolve_relays(
        &self,
        cli_relays: Option<Vec<String>>,
        cli_disabled: bool,
    ) -> (bool, Option<Vec<String>>) {
        if let Some(ref pinned) = self.pinned_relays {
            if !pinned.is_empty() {
                log::warn!(
                    "[Policy] Enterprise MDM policy overrode CLI relay flags with pinned_relays: {:?}",
                    pinned
                );
                return (false, Some(pinned.clone()));
            }
        }
        if self.disable_public_relays && cli_relays.is_none() && !cli_disabled {
            log::warn!(
                "[Policy] Enterprise MDM policy enforced disable_public_relays=true over CLI defaults"
            );
            return (true, None);
        }
        (cli_disabled, cli_relays)
    }

    pub fn is_model_format_allowed(&self, format: &str) -> bool {
        if self.allowed_model_formats.is_empty() {
            return true;
        }
        let lower = format.trim().to_ascii_lowercase();
        self.allowed_model_formats
            .iter()
            .any(|f| f.trim().to_ascii_lowercase() == lower)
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

    #[test]
    fn mdm_policy_overrides_ttl_relays_and_formats() {
        let path = std::env::temp_dir().join(format!("vant-policy-{}.toml", uuid::Uuid::new_v4()));
        std::fs::write(
            &path,
            r#"
pinned_relays = ["https://relay.corp.internal"]
disable_public_relays = true
block_cloud_fallback = true
allowed_model_formats = ["safetensors", "gguf"]
max_token_ttl_seconds = 3600
"#,
        )
        .unwrap();

        let policy = SystemPolicy::load_from_path(&path).unwrap();
        assert_eq!(policy.enforce_ttl_seconds(86400), 3600);
        assert_eq!(policy.enforce_ttl_seconds(1800), 1800);

        let (disabled, pinned) =
            policy.resolve_relays(Some(vec!["https://public.example".into()]), false);
        assert!(!disabled);
        assert_eq!(
            pinned,
            Some(vec!["https://relay.corp.internal".to_string()])
        );

        assert!(policy.is_model_format_allowed("gguf"));
        assert!(!policy.is_model_format_allowed("pickle"));
        let _ = std::fs::remove_file(&path);
    }
}
