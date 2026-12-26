pub mod host_filter;
pub mod iroh_tunnel;
pub mod scheduler;
pub mod security;
pub mod translate;

use async_trait::async_trait;
use axum::{
    body::Body,
    extract::{Path, Request, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode},
    middleware,
    response::IntoResponse,
    routing::any,
    Router,
};
use security::{localhost_security_middleware, SecurityConfig};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use tokio::sync::oneshot;
use translate::{
    anthropic_to_openai_request, openai_to_anthropic_response, AnthropicSseTranslator,
};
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
    pub local_api_key: String,
    pub inference_timeout_secs: u64,
    pub keepalive_interval_secs: u64,
    pub policy: AccessPolicy,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            listen_port: 11434,
            upstream_base_url: "http://127.0.0.1:11435".to_string(),
            local_api_key: security::generate_local_api_key(),
            inference_timeout_secs: 300,
            keepalive_interval_secs: 15,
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
    pub fn new(base_url: impl Into<String>, timeout: Duration) -> Self {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(timeout)
            .build()
            .unwrap_or_default();
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            client,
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
            if kl != "host"
                && kl != "content-length"
                && kl != "connection"
                && kl != "authorization"
                && kl != "x-api-key"
            {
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
    pub listen_port: u16,
    pub local_api_key: String,
    pub inference_timeout: Duration,
    pub keepalive_interval: Duration,
    pub upstream: Arc<dyn UpstreamClient>,
}

pub fn build_router(state: Arc<GatewayState>) -> Router {
    let sec_cfg = Arc::new(SecurityConfig {
        listen_port: state.listen_port,
        local_api_key: state.local_api_key.clone(),
        policy: state.policy.clone(),
    });

    Router::new()
        .route("/", any(root_handler))
        .route("/{*path}", any(wildcard_handler))
        .layer(middleware::from_fn_with_state(
            sec_cfg,
            localhost_security_middleware,
        ))
        .with_state(state)
}

async fn root_handler(State(_state): State<Arc<GatewayState>>) -> impl IntoResponse {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/plain")],
        "Vant Hardened Local Gateway",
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

    let body_bytes =
        match axum::body::to_bytes(req.into_body(), state.policy.max_payload_bytes).await {
            Ok(b) => b.to_vec(),
            Err(e) => {
                return (
                    StatusCode::PAYLOAD_TOO_LARGE,
                    format!("Payload rejected: {}", e),
                )
                    .into_response();
            }
        };

    if full_path == "/v1/messages" && method == "POST" {
        return handle_anthropic_gateway(state, headers_vec, body_bytes).await;
    }

    match tokio::time::timeout(
        state.inference_timeout,
        state
            .upstream
            .forward(&method, &full_path, &headers_vec, body_bytes),
    )
    .await
    {
        Ok(Ok(resp)) => {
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
        Ok(Err(e)) => (StatusCode::BAD_GATEWAY, e.to_string()).into_response(),
        Err(_) => (StatusCode::GATEWAY_TIMEOUT, "Inference request timed out").into_response(),
    }
}

async fn handle_anthropic_gateway(
    state: Arc<GatewayState>,
    headers_vec: Vec<(String, String)>,
    body_bytes: Vec<u8>,
) -> axum::response::Response {
    let Ok(anthropic_req) = serde_json::from_slice::<serde_json::Value>(&body_bytes) else {
        return (StatusCode::BAD_REQUEST, "Invalid Anthropic JSON").into_response();
    };
    let orig_model = anthropic_req
        .get("model")
        .and_then(|m| m.as_str())
        .unwrap_or("unknown")
        .to_string();
    let is_stream = anthropic_req
        .get("stream")
        .and_then(|s| s.as_bool())
        .unwrap_or(false);

    let oa_req = match anthropic_to_openai_request(&anthropic_req, None) {
        Ok(v) => v,
        Err(e) => return (StatusCode::BAD_REQUEST, e).into_response(),
    };
    let oa_bytes = serde_json::to_vec(&oa_req).unwrap_or_default();

    let mut fwd_headers = headers_vec;
    fwd_headers.push(("content-type".to_string(), "application/json".to_string()));

    let resp = match tokio::time::timeout(
        state.inference_timeout,
        state
            .upstream
            .forward("POST", "/v1/chat/completions", &fwd_headers, oa_bytes),
    )
    .await
    {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => return (StatusCode::BAD_GATEWAY, e.to_string()).into_response(),
        Err(_) => return (StatusCode::GATEWAY_TIMEOUT, "Inference timed out").into_response(),
    };

    if !is_stream {
        let oa_json: serde_json::Value = serde_json::from_slice(&resp.body).unwrap_or_default();
        let out = openai_to_anthropic_response(&orig_model, &oa_json);
        let mut out_headers = HeaderMap::new();
        out_headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        for (k, v) in &resp.headers {
            if k.eq_ignore_ascii_case("x-vant-peer-id")
                || k.eq_ignore_ascii_case("x-vant-failover-count")
            {
                if let (Ok(name), Ok(val)) = (
                    HeaderName::from_bytes(k.as_bytes()),
                    HeaderValue::from_bytes(v.as_bytes()),
                ) {
                    out_headers.insert(name, val);
                }
            }
        }
        return (StatusCode::OK, out_headers, out.to_string()).into_response();
    }

    let raw_text = String::from_utf8_lossy(&resp.body).to_string();
    let mut translator = AnthropicSseTranslator::new(orig_model);
    let mut sse_chunks: Vec<String> = Vec::new();
    for line in raw_text.lines() {
        sse_chunks.extend(translator.feed_line(line));
    }
    sse_chunks.extend(translator.finish());
    let sse_body = sse_chunks.join("");

    let mut out_headers = HeaderMap::new();
    out_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    out_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    for (k, v) in &resp.headers {
        if k.eq_ignore_ascii_case("x-vant-peer-id")
            || k.eq_ignore_ascii_case("x-vant-failover-count")
        {
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_bytes(v.as_bytes()),
            ) {
                out_headers.insert(name, val);
            }
        }
    }

    (StatusCode::OK, out_headers, sse_body).into_response()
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

    pub async fn start(&mut self, port: u16, state: Arc<GatewayState>) -> Result<u16, ProxyError> {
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

    struct MockOpenAiUpstream;

    #[async_trait]
    impl UpstreamClient for MockOpenAiUpstream {
        async fn forward(
            &self,
            _method: &str,
            path: &str,
            _headers: &[(String, String)],
            body: Vec<u8>,
        ) -> Result<UpstreamResponse, ProxyError> {
            if path == "/v1/chat/completions" {
                let req: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
                let is_stream = req.get("stream").and_then(|s| s.as_bool()).unwrap_or(false);
                if is_stream {
                    let sse = concat!(
                        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"bash\",\"arguments\":\"{\\\"cmd\\\":\\\"ls\\\"}\"}}]}}]}\n\n",
                        "data: [DONE]\n\n"
                    );
                    return Ok(UpstreamResponse {
                        status: 200,
                        headers: vec![(
                            "content-type".to_string(),
                            "text/event-stream".to_string(),
                        )],
                        body: sse.as_bytes().to_vec(),
                    });
                }
            }
            Ok(UpstreamResponse {
                status: 200,
                headers: vec![("content-type".to_string(), "application/json".to_string())],
                body: serde_json::json!({ "object": "list", "path": path })
                    .to_string()
                    .into_bytes(),
            })
        }
    }

    fn test_gateway() -> (Router, String) {
        let key = security::generate_local_api_key();
        let state = Arc::new(GatewayState {
            policy: AccessPolicy::default(),
            listen_port: 11434,
            local_api_key: key.clone(),
            inference_timeout: Duration::from_secs(30),
            keepalive_interval: Duration::from_secs(15),
            upstream: Arc::new(MockOpenAiUpstream),
        });
        (build_router(state), key)
    }

    #[tokio::test]
    async fn enforces_dns_rebinding_csrf_auth_and_anthropic_sse_translation() {
        let (app, key) = test_gateway();

        // 1. DNS rebinding test: Host: evil.com -> 403 Forbidden
        let rebind = Request::builder()
            .uri("/v1/models")
            .header("host", "evil.com")
            .header("authorization", format!("Bearer {}", key))
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.clone().oneshot(rebind).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );

        // 2. Browser CSRF test: Origin: https://evil.com -> 403 Forbidden
        let csrf = Request::builder()
            .uri("/v1/models")
            .header("host", "127.0.0.1:11434")
            .header("origin", "https://evil.com")
            .header("authorization", format!("Bearer {}", key))
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.clone().oneshot(csrf).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );

        // 3. Auth test: missing or invalid bearer token -> 401 Unauthorized
        let unauth = Request::builder()
            .uri("/v1/models")
            .header("host", "127.0.0.1:11434")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.clone().oneshot(unauth).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );

        // 4. Route allowlist test: /api/create or /api/delete -> 403 Forbidden
        let mutated = Request::builder()
            .method("POST")
            .uri("/api/create")
            .header("host", "127.0.0.1:11434")
            .header("authorization", format!("Bearer {}", key))
            .body(Body::from("{}"))
            .unwrap();
        assert_eq!(
            app.clone().oneshot(mutated).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );

        // 5. Streaming translation test: Anthropic /v1/messages SSE with tool_use
        let msg_req = Request::builder()
            .method("POST")
            .uri("/v1/messages")
            .header("host", "127.0.0.1:11434")
            .header("authorization", format!("Bearer {}", key))
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::json!({
                    "model": "claude-sonnet-4-5",
                    "max_tokens": 512,
                    "stream": true,
                    "tools": [{
                        "name": "bash",
                        "description": "Run command",
                        "input_schema": { "type": "object" }
                    }],
                    "messages": [{ "role": "user", "content": "list files" }]
                })
                .to_string(),
            ))
            .unwrap();
        let res = app.oneshot(msg_req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = axum::body::to_bytes(res.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("event: message_start"));
        assert!(text.contains("\"type\":\"tool_use\""));
        assert!(text.contains("\"type\":\"input_json_delta\""));
        assert!(text.contains("\"stop_reason\":\"tool_use\""));
    }
}
