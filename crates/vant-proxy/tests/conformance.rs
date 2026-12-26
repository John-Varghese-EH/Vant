use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use vant_core::{AccessPolicy, AccessTokenClaims};
use vant_proxy::host_filter::{validate_remote_request, HostFilterConfig, HostFilterError};
use vant_proxy::security::generate_local_api_key;
use vant_proxy::{GatewayServer, GatewayState, ProxyError, UpstreamClient, UpstreamResponse};
use vant_runtime::{QuotaError, QuotaManager};

struct DeterministicUpstream;

#[async_trait]
impl UpstreamClient for DeterministicUpstream {
    async fn forward(
        &self,
        _method: &str,
        path: &str,
        _headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<UpstreamResponse, ProxyError> {
        let req_json: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        let is_stream = req_json
            .get("stream")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        if path == "/v1/chat/completions" {
            if is_stream {
                let has_tool_result = req_json
                    .get("messages")
                    .and_then(|m| m.as_array())
                    .is_some_and(|arr| {
                        arr.iter()
                            .any(|item| item.get("role").and_then(|r| r.as_str()) == Some("tool"))
                    });

                let sse = if has_tool_result {
                    "data: {\"choices\":[{\"delta\":{\"content\":\"Cargo.toml read successfully.\"}}]}\n\ndata: [DONE]\n\n"
                } else {
                    "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_42\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"Cargo.toml\\\"}\"}}]}}]}\n\ndata: [DONE]\n\n"
                };
                return Ok(UpstreamResponse {
                    status: 200,
                    headers: vec![("content-type".to_string(), "text/event-stream".to_string())],
                    body: sse.as_bytes().to_vec(),
                });
            }

            return Ok(UpstreamResponse {
                status: 200,
                headers: vec![("content-type".to_string(), "application/json".to_string())],
                body: json!({
                    "id": "chatcmpl-1",
                    "choices": [{
                        "message": { "role": "assistant", "content": "Hello from Vant upstream" }
                    }],
                    "usage": { "prompt_tokens": 12, "completion_tokens": 5 }
                })
                .to_string()
                .into_bytes(),
            });
        }

        if path == "/api/chat" {
            return Ok(UpstreamResponse {
                status: 200,
                headers: vec![("content-type".to_string(), "application/json".to_string())],
                body: json!({
                    "model": "qwen2.5-coder:32b",
                    "message": { "role": "assistant", "content": "Ollama chat ok" },
                    "done": true
                })
                .to_string()
                .into_bytes(),
            });
        }

        Ok(UpstreamResponse {
            status: 200,
            headers: vec![("content-type".to_string(), "application/json".to_string())],
            body: json!({ "object": "list", "data": [{ "id": "qwen2.5-coder:32b" }] })
                .to_string()
                .into_bytes(),
        })
    }
}

async fn start_test_gateway() -> (GatewayServer, u16, String) {
    let key = generate_local_api_key();
    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);

    let state = Arc::new(GatewayState {
        policy: AccessPolicy::default(),
        listen_port: port,
        local_api_key: key.clone(),
        inference_timeout: Duration::from_secs(30),
        keepalive_interval: Duration::from_secs(5),
        upstream: Arc::new(DeterministicUpstream),
    });

    let mut srv = GatewayServer::new();
    let bound = srv.start(port, state).await.unwrap();
    (srv, bound, key)
}

#[tokio::test]
async fn conformance_anthropic_openai_ollama_and_security() {
    let (mut srv, port, key) = start_test_gateway().await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let base = format!("http://127.0.0.1:{}", port);

    // 1. Anthropic /v1/messages non-streaming
    let non_stream = client
        .post(format!("{}/v1/messages", base))
        .bearer_auth(&key)
        .json(&json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 128,
            "stream": false,
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(non_stream.status(), 200);
    let non_stream_json: serde_json::Value = non_stream.json().await.unwrap();
    assert_eq!(non_stream_json["type"], "message");
    assert_eq!(non_stream_json["stop_reason"], "end_turn");

    // 2. Anthropic /v1/messages SSE streaming + multi-turn tool_use / tool_result
    let turn1 = client
        .post(format!("{}/v1/messages", base))
        .bearer_auth(&key)
        .json(&json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 256,
            "stream": true,
            "tools": [{ "name": "read_file", "input_schema": { "type": "object" } }],
            "messages": [{ "role": "user", "content": "Read Cargo.toml" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(turn1.status(), 200);
    let turn1_text = turn1.text().await.unwrap();
    assert!(turn1_text.contains("event: message_start"));
    assert!(turn1_text.contains("event: content_block_start"));
    assert!(turn1_text.contains("\"type\":\"tool_use\""));
    assert!(turn1_text.contains("\"type\":\"input_json_delta\""));
    assert!(turn1_text.contains("event: message_stop"));

    let turn2 = client
        .post(format!("{}/v1/messages", base))
        .bearer_auth(&key)
        .json(&json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 256,
            "stream": true,
            "messages": [
                { "role": "user", "content": "Read Cargo.toml" },
                { "role": "assistant", "content": [{ "type": "tool_use", "id": "call_42", "name": "read_file", "input": { "path": "Cargo.toml" } }] },
                { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "call_42", "content": "[workspace]" }] }
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(turn2.status(), 200);
    let turn2_text = turn2.text().await.unwrap();
    assert!(turn2_text.contains("Cargo.toml read successfully."));

    // 3. OpenAI /v1/chat/completions & Ollama /api/chat
    let oa_res = client
        .post(format!("{}/v1/chat/completions", base))
        .bearer_auth(&key)
        .json(&json!({ "model": "qwen2.5-coder:32b", "messages": [{ "role": "user", "content": "hi" }] }))
        .send()
        .await
        .unwrap();
    assert_eq!(oa_res.status(), 200);

    let ol_res = client
        .post(format!("{}/api/chat", base))
        .bearer_auth(&key)
        .json(&json!({ "model": "qwen2.5-coder:32b", "messages": [{ "role": "user", "content": "hi" }], "stream": false }))
        .send()
        .await
        .unwrap();
    assert_eq!(ol_res.status(), 200);

    // 4. Security regressions: DNS rebinding, CSRF Origin, Unauthorized, Blocked admin routes
    let csrf = client
        .get(format!("{}/v1/models", base))
        .header("Origin", "https://evil.com")
        .bearer_auth(&key)
        .send()
        .await
        .unwrap();
    assert_eq!(csrf.status(), 403);

    let unauth = client
        .get(format!("{}/v1/models", base))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), 401);

    let admin_create = client
        .post(format!("{}/api/create", base))
        .bearer_auth(&key)
        .json(&json!({ "name": "evil" }))
        .send()
        .await
        .unwrap();
    assert_eq!(admin_create.status(), 403);

    // Host filter & Quota regressions
    let claims = AccessTokenClaims {
        token_id: "tok-conf".to_string(),
        allowed_models: vec!["qwen2.5-coder:32b".to_string()],
        issued_at: Utc::now(),
        expires_at: Utc::now() + ChronoDuration::hours(1),
        max_concurrent: 1,
        rpm_limit: 60,
        renewable: false,
    };
    let host_err = validate_remote_request(
        "POST",
        "/v1/chat/completions",
        br#"{"model":"unauthorized-model"}"#,
        &claims,
        &HostFilterConfig::default(),
    );
    assert!(matches!(host_err, Err(HostFilterError::ModelForbidden(_))));

    let quota = QuotaManager::new();
    let _p1 = quota.acquire("tok-conf", 1, 60).unwrap();
    assert!(matches!(
        quota.acquire("tok-conf", 1, 60),
        Err(QuotaError::TooManyRequests { .. })
    ));

    srv.stop();
}
