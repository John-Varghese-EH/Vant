use axum::{
    extract::{Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::Next,
    response::IntoResponse,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use rand::rngs::OsRng;
use rand::RngCore;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use vant_core::AccessPolicy;

const LOCAL_KEY_PREFIX: &str = "vant_sk_";

/// Generates a 256-bit cryptographically random local API key (`vant_sk_<base64url>`).
pub fn generate_local_api_key() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    format!("{}{}", LOCAL_KEY_PREFIX, URL_SAFE_NO_PAD.encode(bytes))
}

pub fn default_config_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        return PathBuf::from(xdg).join("vant");
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".config").join("vant")
}

/// Loads or creates the per-install local bearer token (`0600` on Unix).
pub fn load_or_create_local_api_key(config_dir: Option<&Path>) -> Result<String, std::io::Error> {
    let dir = config_dir
        .map(|p| p.to_path_buf())
        .unwrap_or_else(default_config_dir);
    std::fs::create_dir_all(&dir)?;
    let key_path = dir.join("local_api_key");

    if key_path.exists() {
        let existing = std::fs::read_to_string(&key_path)?.trim().to_string();
        if existing.starts_with(LOCAL_KEY_PREFIX) && existing.len() > LOCAL_KEY_PREFIX.len() + 16 {
            return Ok(existing);
        }
    }

    let key = generate_local_api_key();
    std::fs::write(&key_path, format!("{}\n", key))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600))?;
    }

    Ok(key)
}

/// Constant-time byte comparison to avoid timing side channels on bearer tokens.
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Strictly validates Host headers (`127.0.0.1:<port>`, `localhost:<port>`, `[::1]:<port>`).
pub fn is_allowed_host_for_port(host_header: &str, listen_port: u16) -> bool {
    let trimmed = host_header.trim().to_ascii_lowercase();
    let expected_v4 = format!("127.0.0.1:{}", listen_port);
    let expected_localhost = format!("localhost:{}", listen_port);
    let expected_v6 = format!("[::1]:{}", listen_port);
    trimmed == expected_v4 || trimmed == expected_localhost || trimmed == expected_v6
}

/// Strictly validates Origin headers against explicit localhost origins.
pub fn is_allowed_localhost_origin(origin: &str, listen_port: u16) -> bool {
    let trimmed = origin.trim().to_ascii_lowercase();
    let allowed_with_port = [
        format!("http://127.0.0.1:{}", listen_port),
        format!("http://localhost:{}", listen_port),
        format!("http://[::1]:{}", listen_port),
    ];
    allowed_with_port.iter().any(|a| a == &trimmed)
        || trimmed == "http://127.0.0.1"
        || trimmed == "http://localhost"
        || trimmed == "http://[::1]"
}

/// Strips spoofable forwarding headers so loopback trust can never be abused.
pub fn strip_untrusted_proxy_headers(headers: &mut HeaderMap) {
    for name in [
        "x-forwarded-for",
        "x-real-ip",
        "forwarded",
        "cf-connecting-ip",
        "true-client-ip",
        "x-forwarded-host",
        "x-forwarded-proto",
    ] {
        headers.remove(name);
    }
}

#[derive(Clone)]
pub struct SecurityConfig {
    pub listen_port: u16,
    pub local_api_key: String,
    pub policy: AccessPolicy,
}

pub async fn localhost_security_middleware(
    State(sec): State<Arc<SecurityConfig>>,
    mut req: Request,
    next: Next,
) -> impl IntoResponse {
    // 1. DNS Rebinding Defense (CVE-2024-28224 class)
    let host_ok = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|h| is_allowed_host_for_port(h, sec.listen_port));

    if !host_ok {
        log::warn!("Rejected request with invalid or missing Host header");
        return (
            StatusCode::FORBIDDEN,
            "Forbidden: invalid Host header (DNS rebinding protection)",
        )
            .into_response();
    }

    // 2. Cross-Origin Browser / CSRF Defense
    let validated_origin = if let Some(origin_val) = req.headers().get(header::ORIGIN) {
        let Ok(origin_str) = origin_val.to_str() else {
            return (StatusCode::FORBIDDEN, "Forbidden: invalid Origin header").into_response();
        };
        if !is_allowed_localhost_origin(origin_str, sec.listen_port) {
            log::warn!(
                "Rejected cross-origin browser request from '{}'",
                origin_str
            );
            return (
                StatusCode::FORBIDDEN,
                "Forbidden: cross-origin browser request rejected",
            )
                .into_response();
        }
        Some(origin_str.to_string())
    } else {
        None
    };

    // 3. Per-install Cryptographic Bearer Token (no static placeholder keys)
    let auth_header = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let x_api_key = req
        .headers()
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    let provided = auth_header
        .strip_prefix("Bearer ")
        .or_else(|| auth_header.strip_prefix("bearer "))
        .unwrap_or(x_api_key)
        .trim();

    if provided.is_empty() || !constant_time_eq(provided, &sec.local_api_key) {
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            "Unauthorized: valid Vant local API key required",
        )
            .into_response();
    }

    // 4. Zero Loopback-IP Admin Trust: strip forwarding headers and enforce route allowlist
    strip_untrusted_proxy_headers(req.headers_mut());

    let path = req.uri().path();
    if sec.policy.check_route_allowed(path).is_err() {
        return (
            StatusCode::FORBIDDEN,
            "Forbidden: route is not in the inference allowlist",
        )
            .into_response();
    }

    let mut response = next.run(req).await;
    if let Some(origin) = validated_origin {
        if let Ok(val) = HeaderValue::from_str(&origin) {
            response
                .headers_mut()
                .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, val);
            response
                .headers_mut()
                .insert(header::VARY, HeaderValue::from_static("Origin"));
        }
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_header_requires_exact_localhost_and_port() {
        assert!(is_allowed_host_for_port("127.0.0.1:11434", 11434));
        assert!(is_allowed_host_for_port("localhost:11434", 11434));
        assert!(is_allowed_host_for_port("[::1]:11434", 11434));
        assert!(!is_allowed_host_for_port("evil.com", 11434));
        assert!(!is_allowed_host_for_port("evil.com:11434", 11434));
        assert!(!is_allowed_host_for_port("127.0.0.1:9999", 11434));
    }

    #[test]
    fn generated_local_api_key_is_high_entropy_and_persisted() {
        let dir = std::env::temp_dir().join(format!("vant-sec-{}", uuid::Uuid::new_v4()));
        let k1 = load_or_create_local_api_key(Some(&dir)).unwrap();
        let k2 = load_or_create_local_api_key(Some(&dir)).unwrap();
        assert!(k1.starts_with("vant_sk_"));
        assert_eq!(k1, k2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
