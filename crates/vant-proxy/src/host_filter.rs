use serde::{Deserialize, Serialize};
use thiserror::Error;
use vant_core::AccessTokenClaims;

#[derive(Debug, Error)]
pub enum HostFilterError {
    #[error("Blocked route '{method} {path}': not in remote inference allowlist")]
    RouteForbidden { method: String, path: String },
    #[error("Model '{0}' is not authorized by the session AccessToken")]
    ModelForbidden(String),
    #[error(
        "Cloud fallback blocked for model '{0}' (set OLLAMA_NO_CLOUD=1 or --allow-cloud-fallback)"
    )]
    CloudFallbackBlocked(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostFilterConfig {
    pub is_ollama_backend: bool,
    pub allow_cloud_fallback: bool,
}

impl Default for HostFilterConfig {
    fn default() -> Self {
        Self {
            is_ollama_backend: true,
            allow_cloud_fallback: false,
        }
    }
}

/// Strict allowlist for remote guest inference routes (CVE-2026-7482 class).
pub fn is_allowed_remote_route(method: &str, path: &str) -> bool {
    let clean_path = path.split('?').next().unwrap_or(path);
    let upper_method = method.trim().to_ascii_uppercase();
    matches!(
        (upper_method.as_str(), clean_path),
        ("POST", "/v1/chat/completions")
            | ("POST", "/v1/messages")
            | ("GET", "/v1/models")
            | ("POST", "/api/generate")
            | ("POST", "/api/chat")
            | ("GET", "/api/tags")
            | ("POST", "/api/show")
    )
}

pub fn is_cloud_routed_model(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    lower.ends_with(":cloud")
        || lower.contains("-cloud")
        || lower.starts_with("cloud/")
        || lower.contains("ollama.com/")
}

pub fn is_model_authorized(model: &str, claims: &AccessTokenClaims) -> bool {
    if claims.allowed_models.iter().any(|m| m == "*") {
        return true;
    }
    claims.allowed_models.iter().any(|m| m == model)
}

/// Validates route, model scope, and cloud-fallback policy before forwarding to the local engine.
pub fn validate_remote_request(
    method: &str,
    path: &str,
    body: &[u8],
    claims: &AccessTokenClaims,
    cfg: &HostFilterConfig,
) -> Result<(), HostFilterError> {
    if !is_allowed_remote_route(method, path) {
        log::warn!(
            "[HostFilter] Blocked unauthorized/mutating remote route: {} {}",
            method,
            path
        );
        return Err(HostFilterError::RouteForbidden {
            method: method.to_string(),
            path: path.to_string(),
        });
    }

    let clean_path = path.split('?').next().unwrap_or(path);
    let requires_model_check = matches!(
        clean_path,
        "/v1/chat/completions" | "/v1/messages" | "/api/generate" | "/api/chat" | "/api/show"
    );

    if requires_model_check {
        let model = serde_json::from_slice::<serde_json::Value>(body)
            .ok()
            .and_then(|v| {
                v.get("model")
                    .and_then(|m| m.as_str())
                    .map(|s| s.to_string())
            })
            .unwrap_or_default();

        if model.is_empty() || !is_model_authorized(&model, claims) {
            return Err(HostFilterError::ModelForbidden(model));
        }

        if cfg.is_ollama_backend && !cfg.allow_cloud_fallback {
            let no_cloud = std::env::var("OLLAMA_NO_CLOUD").unwrap_or_default() == "1";
            if !no_cloud {
                log::warn!(
                    "[HostFilter] SECURITY WARNING: OLLAMA_NO_CLOUD=1 is not set on host environment"
                );
                if is_cloud_routed_model(&model) {
                    return Err(HostFilterError::CloudFallbackBlocked(model));
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, Utc};

    fn test_claims(allowed_models: Vec<&str>) -> AccessTokenClaims {
        let now = Utc::now();
        AccessTokenClaims {
            token_id: "tok-test".to_string(),
            allowed_models: allowed_models.into_iter().map(|s| s.to_string()).collect(),
            issued_at: now,
            expires_at: now + Duration::hours(1),
            max_concurrent: 4,
            rpm_limit: 60,
            renewable: false,
        }
    }

    #[test]
    fn blocks_mutating_ollama_routes() {
        let claims = test_claims(vec!["*"]);
        let cfg = HostFilterConfig::default();

        for blocked in [
            "/api/create",
            "/api/delete",
            "/api/pull",
            "/api/push",
            "/api/copy",
            "/api/blobs/sha256:1234",
        ] {
            let res = validate_remote_request("POST", blocked, b"{}", &claims, &cfg);
            assert!(matches!(res, Err(HostFilterError::RouteForbidden { .. })));
        }
    }

    #[test]
    fn enforces_allowed_models_and_cloud_tag_guard() {
        let claims = test_claims(vec!["qwen2.5-coder:32b"]);
        let cfg = HostFilterConfig::default();

        let ok = validate_remote_request(
            "POST",
            "/v1/chat/completions",
            br#"{"model":"qwen2.5-coder:32b"}"#,
            &claims,
            &cfg,
        );
        assert!(ok.is_ok());

        let denied = validate_remote_request(
            "POST",
            "/v1/chat/completions",
            br#"{"model":"llama3.3:70b"}"#,
            &claims,
            &cfg,
        );
        assert!(matches!(denied, Err(HostFilterError::ModelForbidden(_))));

        let wildcard_claims = test_claims(vec!["*"]);
        let cloud_denied = validate_remote_request(
            "POST",
            "/api/chat",
            br#"{"model":"deepseek-v3:cloud"}"#,
            &wildcard_claims,
            &cfg,
        );
        assert!(matches!(
            cloud_denied,
            Err(HostFilterError::CloudFallbackBlocked(_))
        ));
    }
}
