use async_trait::async_trait;
use axum::{
    body::Body,
    extract::{Path, Request, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::IntoResponse,
    routing::any,
    Router,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use thiserror::Error;
use tokio::sync::oneshot;
use tower_http::cors::{Any, CorsLayer};
use vant_core::AccessPolicy;

#[derive(Debug, Error)]
pub enum ProxyError {
    #[error("Failed to bind gateway listener: {0}")]
    Bind(String),
    #[error("Upstream request failed: {0}")]
    Upstream(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GatewayConfig {
    pub listen_port: u16,
    pub upstream_base_url: String,
    pub api_key: Option<String>,
    pub policy: AccessPolicy,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            listen_port: 11434,
            upstream_base_url: "http://127.0.0.1:11435".to_string(),
            api_key: None,
            policy: AccessPolicy::default(),
        }
    }
}

pub struct UpstreamResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[async_trait]
pub trait UpstreamClient: Send + Sync {
    async fn forward(
        &self,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<UpstreamResponse, ProxyError>;
}

pub struct HttpUpstreamClient {
    base_url: String,
    client: reqwest::Client,
}

impl HttpUpstreamClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            client: reqwest::Client::new(),
        }
    }
}

#[async_trait]
impl UpstreamClient for HttpUpstreamClient {
    async fn forward(
        &self,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<UpstreamResponse, ProxyError> {
        let url = format!("{}{}", self.base_url, path);
        let req_method = reqwest::Method::from_bytes(method.as_bytes())
            .map_err(|e| ProxyError::Upstream(e.to_string()))?;
        let mut builder = self.client.request(req_method, &url);
        for (k, v) in headers {
            let kl = k.to_lowercase();
            if kl != "host" && kl != "content-length" && kl != "connection" {
                builder = builder.header(k, v);
            }
        }
        if !body.is_empty() {
            builder = builder.body(body);
        }
        let res = builder
            .send()
            .await
            .map_err(|e| ProxyError::Upstream(e.to_string()))?;
        let status = res.status().as_u16();
        let mut resp_headers = Vec::new();
        for (k, v) in res.headers() {
            if let Ok(vs) = v.to_str() {
                resp_headers.push((k.to_string(), vs.to_string()));
            }
        }
        let resp_body = res
            .bytes()
            .await
            .map_err(|e| ProxyError::Upstream(e.to_string()))?
            .to_vec();
        Ok(UpstreamResponse {
            status,
            headers: resp_headers,
            body: resp_body,
        })
    }
}

#[derive(Clone)]
pub struct GatewayState {
    pub policy: AccessPolicy,
    pub api_key: Option<String>,
    pub upstream: Arc<dyn UpstreamClient>,
}

/// Validates Host headers to block DNS rebinding attacks against 127.0.0.1.
pub fn is_allowed_localhost_host(host_header: &str) -> bool {
    let trimmed = host_header.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return false;
    }

    let hostname = if trimmed.starts_with('[') {
        match trimmed.split(']').next() {
            Some(bracketed) => format!("{}]", bracketed),
            None => return false,
        }
    } else {
        trimmed.split(':').next().unwrap_or("").to_string()
    };

    hostname == "localhost"
        || hostname == "127.0.0.1"
        || hostname == "[::1]"
        || hostname.ends_with(".localhost")
}

async fn localhost_hardening_middleware(
    State(state): State<Arc<GatewayState>>,
    req: Request,
    next: Next,
) -> impl IntoResponse {
    // 1. DNS Rebinding Guard: reject non-loopback Host headers
    if let Some(host_val) = req.headers().get(header::HOST).and_then(|v| v.to_str().ok()) {
        if !is_allowed_localhost_host(host_val) {
            return (
                StatusCode::FORBIDDEN,
                "Rejected non-localhost Host header (DNS rebinding protection)",
            )
                .into_response();
        }
    }

    // 2. Strict Inference-Route Allowlisting (no implicit admin trust on loopback)
    let path = req.uri().path();
    if state.policy.check_route_allowed(path).is_err() {
        return (
            StatusCode::NOT_FOUND,
            "Route is not in the Vant inference allowlist",
        )
            .into_response();
    }

    // 3. Optional API key validation
    if let Some(expected) = &state.api_key {
        if !expected.is_empty() {
            let auth = req
                .headers()
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            let x_api_key = req
                .headers()
                .get("x-api-key")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            let provided = auth
                .strip_prefix("Bearer ")
                .or_else(|| auth.strip_prefix("bearer "))
                .unwrap_or(x_api_key)
                .trim();

            if provided != expected {
                return (StatusCode::UNAUTHORIZED, "Invalid API key").into_response();
            }
        }
    }

    next.run(req).await
}

pub fn build_router(state: Arc<GatewayState>) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    Router::new()
        .route("/", any(root_handler))
        .route("/{*path}", any(wildcard_handler))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            localhost_hardening_middleware,
        ))
        .layer(cors)
        .with_state(state)
}

async fn root_handler(State(_state): State<Arc<GatewayState>>) -> impl IntoResponse {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/plain")],
        "Vant Local Gateway",
    )
}

async fn wildcard_handler(
    Path(path): Path<String>,
    State(state): State<Arc<GatewayState>>,
    req: Request,
) -> impl IntoResponse {
    let full_path = format!("/{}", path);
    let method = req.method().to_string();

    if full_path == "/api/version" && method == "GET" {
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            r#"{"version":"2.0.0"}"#,
        )
            .into_response();
    }

    let mut headers_vec = Vec::new();
    for (k, v) in req.headers() {
        if let Ok(vs) = v.to_str() {
            headers_vec.push((k.to_string(), vs.to_string()));
        }
    }

    let body_bytes = match axum::body::to_bytes(req.into_body(), state.policy.max_payload_bytes).await
    {
        Ok(b) => b.to_vec(),
        Err(e) => {
            return (
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("Payload rejected: {}", e),
            )
                .into_response();
        }
    };

    match state
        .upstream
        .forward(&method, &full_path, &headers_vec, body_bytes)
        .await
    {
        Ok(resp) => {
            let status = StatusCode::from_u16(resp.status).unwrap_or(StatusCode::OK);
            let mut out_headers = HeaderMap::new();
            for (k, v) in resp.headers {
                if let (Ok(name), Ok(val)) = (
                    HeaderName::from_bytes(k.as_bytes()),
                    HeaderValue::from_bytes(v.as_bytes()),
                ) {
                    out_headers.insert(name, val);
                }
            }
            (status, out_headers, Body::from(resp.body)).into_response()
        }
        Err(e) => (StatusCode::BAD_GATEWAY, e.to_string()).into_response(),
    }
}

pub struct GatewayServer {
    shutdown_tx: Option<oneshot::Sender<()>>,
    bound_port: u16,
}

impl GatewayServer {
    pub fn new() -> Self {
        Self {
            shutdown_tx: None,
            bound_port: 0,
        }
    }

    pub fn bound_port(&self) -> u16 {
        self.bound_port
    }

    pub async fn start(
        &mut self,
        port: u16,
        state: Arc<GatewayState>,
    ) -> Result<u16, ProxyError> {
        let listener = tokio::net::TcpListener::bind(format!("127.0.0.1:{}", port))
            .await
            .map_err(|e| ProxyError::Bind(e.to_string()))?;
        let bound_port = listener
            .local_addr()
            .map_err(|e| ProxyError::Bind(e.to_string()))?
            .port();
        let (tx, rx) = oneshot::channel();
        let router = build_router(state);

        tokio::spawn(async move {
            let _ = axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    let _ = rx.await;
                })
                .await;
        });

        self.shutdown_tx = Some(tx);
        self.bound_port = bound_port;
        Ok(bound_port)
    }

    pub fn stop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        self.bound_port = 0;
    }
}

impl Default for GatewayServer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower::ServiceExt;

    struct EchoUpstream;

    #[async_trait]
    impl UpstreamClient for EchoUpstream {
        async fn forward(
            &self,
            _method: &str,
            path: &str,
            _headers: &[(String, String)],
            _body: Vec<u8>,
        ) -> Result<UpstreamResponse, ProxyError> {
            Ok(UpstreamResponse {
                status: 200,
                headers: vec![("content-type".to_string(), "application/json".to_string())],
                body: serde_json::json!({ "object": "list", "path": path })
                    .to_string()
                    .into_bytes(),
            })
        }
    }

    fn test_app(api_key: Option<String>) -> Router {
        let state = Arc::new(GatewayState {
            policy: AccessPolicy::default(),
            api_key,
            upstream: Arc::new(EchoUpstream),
        });
        build_router(state)
    }

    #[test]
    fn localhost_host_header_validation() {
        assert!(is_allowed_localhost_host("127.0.0.1:11434"));
        assert!(is_allowed_localhost_host("localhost:11434"));
        assert!(is_allowed_localhost_host("[::1]:11434"));
        assert!(is_allowed_localhost_host("app.localhost"));
        assert!(!is_allowed_localhost_host("evil.attacker.com:11434"));
        assert!(!is_allowed_localhost_host("127.0.0.1.evil.com"));
        assert!(!is_allowed_localhost_host(""));
    }

    #[tokio::test]
    async fn blocks_dns_rebinding_and_unlisted_routes() {
        let app = test_app(None);

        let rebind_req = Request::builder()
            .uri("/v1/models")
            .header("host", "attacker.example:11434")
            .body(Body::empty())
            .unwrap();
        let res = app.clone().oneshot(rebind_req).await.unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);

        let admin_req = Request::builder()
            .uri("/admin/shutdown")
            .header("host", "127.0.0.1:11434")
            .body(Body::empty())
            .unwrap();
        let res = app.clone().oneshot(admin_req).await.unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND);

        let ok_req = Request::builder()
            .uri("/v1/models")
            .header("host", "127.0.0.1:11434")
            .body(Body::empty())
            .unwrap();
        let res = app.oneshot(ok_req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
    }
}
