use crate::{ProxyError, UpstreamClient, UpstreamResponse};
use async_trait::async_trait;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;
use vant_core::{NodeTelemetry, PeerState};

pub struct PooledPeer {
    pub endpoint_id: String,
    pub alias: Option<String>,
    pub state: PeerState,
    pub degraded_until: Option<Instant>,
    pub allowed_models: Vec<String>,
    pub telemetry: NodeTelemetry,
    pub is_direct_p2p: bool,
    pub weight: u32,
    pub client: Arc<dyn UpstreamClient>,
}

impl PooledPeer {
    pub fn permits_model(&self, model: Option<&str>) -> bool {
        let Some(req_model) = model else {
            return true;
        };
        let token_allows = self.allowed_models.is_empty()
            || self
                .allowed_models
                .iter()
                .any(|m| m == "*" || m == req_model);
        if !token_allows {
            return false;
        }
        self.telemetry.available_models.is_empty()
            || self
                .telemetry
                .available_models
                .iter()
                .any(|m| m == "*" || m == req_model)
    }

    pub fn is_warm(&self, model: Option<&str>) -> bool {
        match model {
            Some(m) => self.telemetry.loaded_models.iter().any(|lm| lm == m),
            None => false,
        }
    }

    pub fn has_headroom(&self) -> bool {
        let max_c = self.telemetry.max_concurrent.max(1);
        self.telemetry.active_requests < max_c
    }
}

#[derive(Clone)]
pub struct PoolScheduler {
    peers: Arc<RwLock<Vec<PooledPeer>>>,
    circuit_breaker_cooldown: Duration,
}

impl PoolScheduler {
    pub fn new(peers: Vec<PooledPeer>) -> Self {
        Self {
            peers: Arc::new(RwLock::new(peers)),
            circuit_breaker_cooldown: Duration::from_secs(15),
        }
    }

    pub fn with_cooldown(mut self, cooldown: Duration) -> Self {
        self.circuit_breaker_cooldown = cooldown;
        self
    }

    pub fn peers_handle(&self) -> Arc<RwLock<Vec<PooledPeer>>> {
        self.peers.clone()
    }

    pub async fn set_peer_state(&self, endpoint_id: &str, state: PeerState) -> bool {
        let mut guard = self.peers.write().await;
        if let Some(peer) = guard.iter_mut().find(|p| p.endpoint_id == endpoint_id) {
            peer.state = state;
            if state == PeerState::Online {
                peer.degraded_until = None;
            }
            true
        } else {
            false
        }
    }

    pub async fn update_telemetry(&self, endpoint_id: &str, telemetry: NodeTelemetry) {
        let mut guard = self.peers.write().await;
        if let Some(peer) = guard.iter_mut().find(|p| p.endpoint_id == endpoint_id) {
            peer.telemetry = telemetry;
        }
    }

    async fn ranked_candidates(
        &self,
        model: Option<&str>,
    ) -> Vec<(String, Arc<dyn UpstreamClient>)> {
        let now = Instant::now();
        let mut guard = self.peers.write().await;

        // Recover any peer whose circuit-breaker cooldown has elapsed.
        for peer in guard.iter_mut() {
            if peer.state == PeerState::Degraded {
                if let Some(until) = peer.degraded_until {
                    if now >= until {
                        peer.state = PeerState::Online;
                        peer.degraded_until = None;
                    }
                }
            }
        }

        let mut eligible: Vec<&PooledPeer> = guard
            .iter()
            .filter(|p| p.state == PeerState::Online && p.permits_model(model) && p.has_headroom())
            .collect();

        eligible.sort_by(|a, b| {
            // 1. Warm VRAM locality (warm before cold).
            let warm_cmp = b.is_warm(model).cmp(&a.is_warm(model));
            if warm_cmp != std::cmp::Ordering::Equal {
                return warm_cmp;
            }

            // 2. Queue headroom: lowest utilization ratio (active / max_concurrent).
            let a_max = u64::from(a.telemetry.max_concurrent.max(1));
            let b_max = u64::from(b.telemetry.max_concurrent.max(1));
            let util_cmp = (u64::from(a.telemetry.active_requests) * b_max)
                .cmp(&(u64::from(b.telemetry.active_requests) * a_max));
            if util_cmp != std::cmp::Ordering::Equal {
                return util_cmp;
            }

            // 3. Network latency (lowest RTT, Direct P2P preferred, then higher weight).
            let rtt_cmp = a.telemetry.rtt_ms.cmp(&b.telemetry.rtt_ms);
            if rtt_cmp != std::cmp::Ordering::Equal {
                return rtt_cmp;
            }
            let p2p_cmp = b.is_direct_p2p.cmp(&a.is_direct_p2p);
            if p2p_cmp != std::cmp::Ordering::Equal {
                return p2p_cmp;
            }
            b.weight.cmp(&a.weight)
        });

        eligible
            .into_iter()
            .map(|p| (p.endpoint_id.clone(), p.client.clone()))
            .collect()
    }

    async fn mark_degraded(&self, endpoint_id: &str) {
        let mut guard = self.peers.write().await;
        if let Some(peer) = guard.iter_mut().find(|p| p.endpoint_id == endpoint_id) {
            peer.state = PeerState::Degraded;
            peer.degraded_until = Some(Instant::now() + self.circuit_breaker_cooldown);
        }
    }

    async fn adjust_active(&self, endpoint_id: &str, delta: i32) {
        let mut guard = self.peers.write().await;
        if let Some(peer) = guard.iter_mut().find(|p| p.endpoint_id == endpoint_id) {
            if delta > 0 {
                peer.telemetry.active_requests =
                    peer.telemetry.active_requests.saturating_add(delta as u32);
            } else {
                peer.telemetry.active_requests = peer
                    .telemetry
                    .active_requests
                    .saturating_sub((-delta) as u32);
            }
        }
    }
}

fn extract_requested_model(body: &[u8]) -> Option<String> {
    let val: serde_json::Value = serde_json::from_slice(body).ok()?;
    val.get("model")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

#[async_trait]
impl UpstreamClient for PoolScheduler {
    async fn forward(
        &self,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<UpstreamResponse, ProxyError> {
        let model = extract_requested_model(&body);
        let candidates = self.ranked_candidates(model.as_deref()).await;

        if candidates.is_empty() {
            return Ok(UpstreamResponse {
                status: 503,
                headers: vec![("content-type".to_string(), "text/plain".to_string())],
                body: b"No healthy peers available in pool for requested model".to_vec(),
            });
        }

        let mut failover_count: u32 = 0;
        let mut last_error: Option<ProxyError> = None;

        for (peer_id, client) in candidates {
            self.adjust_active(&peer_id, 1).await;
            let res = client.forward(method, path, headers, body.clone()).await;
            self.adjust_active(&peer_id, -1).await;

            match res {
                Ok(mut resp) if !matches!(resp.status, 429 | 502 | 503) => {
                    resp.headers.push(("x-vant-peer-id".to_string(), peer_id));
                    resp.headers.push((
                        "x-vant-failover-count".to_string(),
                        failover_count.to_string(),
                    ));
                    return Ok(resp);
                }
                Ok(resp) => {
                    log::warn!(
                        "Pre-first-token failover from peer {} (HTTP {})",
                        peer_id,
                        resp.status
                    );
                    self.mark_degraded(&peer_id).await;
                    failover_count += 1;
                    last_error = Some(ProxyError::Upstream(format!(
                        "peer {} returned HTTP {}",
                        peer_id, resp.status
                    )));
                }
                Err(e) => {
                    log::warn!("Pre-first-token failover from peer {}: {}", peer_id, e);
                    self.mark_degraded(&peer_id).await;
                    failover_count += 1;
                    last_error = Some(e);
                }
            }
        }

        Err(last_error.unwrap_or_else(|| {
            ProxyError::Upstream("All peers in pool failed before first token".to_string())
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_filter::HostFilterConfig;
    use crate::iroh_tunnel::{handle_iroh_proxy_stream, IrohProxyUpstream};
    use crate::{GatewayServer, GatewayState, HttpUpstreamClient};
    use axum::{routing::post, Json, Router};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use vant_core::{AccessPolicy, AccessToken, NodeIdentity};
    use vant_net::iroh_transport::{read_frame, write_frame, ControlFrame};
    use vant_net::{IrohConfig, IrohTransport, RelayConfig};

    struct StubUpstream {
        peer_label: String,
        status: u16,
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl UpstreamClient for StubUpstream {
        async fn forward(
            &self,
            _method: &str,
            _path: &str,
            _headers: &[(String, String)],
            _body: Vec<u8>,
        ) -> Result<UpstreamResponse, ProxyError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(UpstreamResponse {
                status: self.status,
                headers: vec![("content-type".to_string(), "application/json".to_string())],
                body: format!(r#"{{"peer":"{}"}}"#, self.peer_label).into_bytes(),
            })
        }
    }

    #[tokio::test]
    async fn scheduler_prefers_warm_vram_over_cold_peer() {
        let cold_calls = Arc::new(AtomicUsize::new(0));
        let warm_calls = Arc::new(AtomicUsize::new(0));

        let scheduler = PoolScheduler::new(vec![
            PooledPeer {
                endpoint_id: "peer-cold".to_string(),
                alias: None,
                state: PeerState::Online,
                degraded_until: None,
                allowed_models: vec!["qwen3.8-27b".to_string()],
                telemetry: NodeTelemetry {
                    loaded_models: vec![],
                    available_models: vec!["qwen3.8-27b".to_string()],
                    active_requests: 0,
                    max_concurrent: 4,
                    vram_free_mb: Some(12000),
                    rtt_ms: 1,
                },
                is_direct_p2p: true,
                weight: 100,
                client: Arc::new(StubUpstream {
                    peer_label: "peer-cold".to_string(),
                    status: 200,
                    calls: cold_calls.clone(),
                }),
            },
            PooledPeer {
                endpoint_id: "peer-warm".to_string(),
                alias: None,
                state: PeerState::Online,
                degraded_until: None,
                allowed_models: vec!["qwen3.8-27b".to_string()],
                telemetry: NodeTelemetry {
                    loaded_models: vec!["qwen3.8-27b".to_string()],
                    available_models: vec!["qwen3.8-27b".to_string()],
                    active_requests: 1,
                    max_concurrent: 4,
                    vram_free_mb: Some(8000),
                    rtt_ms: 8,
                },
                is_direct_p2p: true,
                weight: 100,
                client: Arc::new(StubUpstream {
                    peer_label: "peer-warm".to_string(),
                    status: 200,
                    calls: warm_calls.clone(),
                }),
            },
        ]);

        let resp = scheduler
            .forward(
                "POST",
                "/v1/chat/completions",
                &[],
                br#"{"model":"qwen3.8-27b","messages":[]}"#.to_vec(),
            )
            .await
            .unwrap();

        assert_eq!(resp.status, 200);
        assert_eq!(warm_calls.load(Ordering::SeqCst), 1);
        assert_eq!(cold_calls.load(Ordering::SeqCst), 0);
        assert!(resp
            .headers
            .iter()
            .any(|(k, v)| k == "x-vant-peer-id" && v == "peer-warm"));
    }

    #[tokio::test]
    async fn scheduler_balances_load_by_queue_headroom() {
        let busy_calls = Arc::new(AtomicUsize::new(0));
        let idle_calls = Arc::new(AtomicUsize::new(0));

        let scheduler = PoolScheduler::new(vec![
            PooledPeer {
                endpoint_id: "peer-busy".to_string(),
                alias: None,
                state: PeerState::Online,
                degraded_until: None,
                allowed_models: vec!["llama3.3-70b".to_string()],
                telemetry: NodeTelemetry {
                    loaded_models: vec!["llama3.3-70b".to_string()],
                    available_models: vec!["llama3.3-70b".to_string()],
                    active_requests: 3,
                    max_concurrent: 4,
                    vram_free_mb: Some(4000),
                    rtt_ms: 2,
                },
                is_direct_p2p: true,
                weight: 100,
                client: Arc::new(StubUpstream {
                    peer_label: "peer-busy".to_string(),
                    status: 200,
                    calls: busy_calls.clone(),
                }),
            },
            PooledPeer {
                endpoint_id: "peer-idle".to_string(),
                alias: None,
                state: PeerState::Online,
                degraded_until: None,
                allowed_models: vec!["llama3.3-70b".to_string()],
                telemetry: NodeTelemetry {
                    loaded_models: vec!["llama3.3-70b".to_string()],
                    available_models: vec!["llama3.3-70b".to_string()],
                    active_requests: 0,
                    max_concurrent: 4,
                    vram_free_mb: Some(16000),
                    rtt_ms: 5,
                },
                is_direct_p2p: true,
                weight: 100,
                client: Arc::new(StubUpstream {
                    peer_label: "peer-idle".to_string(),
                    status: 200,
                    calls: idle_calls.clone(),
                }),
            },
        ]);

        let resp = scheduler
            .forward(
                "POST",
                "/v1/chat/completions",
                &[],
                br#"{"model":"llama3.3-70b","messages":[]}"#.to_vec(),
            )
            .await
            .unwrap();

        assert_eq!(resp.status, 200);
        assert_eq!(idle_calls.load(Ordering::SeqCst), 1);
        assert_eq!(busy_calls.load(Ordering::SeqCst), 0);
    }

    async fn spawn_mock_host_upstream(tag: &'static str) -> String {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || async move {
                Json(serde_json::json!({
                    "id": "chatcmpl-pool",
                    "object": "chat.completion",
                    "choices": [{"index": 0, "message": {"role": "assistant", "content": tag}, "finish_reason": "stop"}]
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{}", addr)
    }

    #[tokio::test]
    async fn iroh_pool_transparent_failover_e2e() {
        let upstream_a = spawn_mock_host_upstream("from-host-a").await;
        let upstream_b = spawn_mock_host_upstream("from-host-b").await;

        let dir_a = std::env::temp_dir().join(format!("vant-pool-a-{}", uuid::Uuid::new_v4()));
        let dir_b = std::env::temp_dir().join(format!("vant-pool-b-{}", uuid::Uuid::new_v4()));
        let dir_c = std::env::temp_dir().join(format!("vant-pool-c-{}", uuid::Uuid::new_v4()));

        let id_a = NodeIdentity::load_or_create(Some(&dir_a)).unwrap();
        let id_b = NodeIdentity::load_or_create(Some(&dir_b)).unwrap();
        let id_c = NodeIdentity::load_or_create(Some(&dir_c)).unwrap();

        let cfg = IrohConfig {
            relay: RelayConfig::Disabled,
            lan_discovery: false,
            keep_alive_secs: 5,
            max_idle_secs: 30,
        };

        let host_a = IrohTransport::bind(&id_a, cfg.clone()).await.unwrap();
        let host_b = IrohTransport::bind(&id_b, cfg.clone()).await.unwrap();
        let client_ep = IrohTransport::bind(&id_c, cfg).await.unwrap();

        let token_a = AccessToken::issue(
            &id_a.signing_key,
            vec!["qwen3.8-27b".to_string()],
            chrono::Duration::minutes(10),
            4,
            60,
            false,
        );
        let token_b = AccessToken::issue(
            &id_b.signing_key,
            vec!["qwen3.8-27b".to_string()],
            chrono::Duration::minutes(10),
            4,
            60,
            false,
        );

        let invite_a = host_a.build_invite(token_a.encoded.clone());
        let invite_b = host_b.build_invite(token_b.encoded.clone());

        let filter_a = HostFilterConfig {
            allow_cloud_fallback: false,
            is_ollama_backend: false,
        };
        let filter_b = filter_a.clone();

        let host_a_ep = host_a.endpoint().clone();
        let host_b_ep = host_b.endpoint().clone();
        let peer_a_id = host_a.endpoint_id().to_string();
        let peer_b_id = host_b.endpoint_id().to_string();

        let handle_a = tokio::spawn(async move {
            let http_a = Arc::new(HttpUpstreamClient::new(upstream_a, Duration::from_secs(5)));
            if let Some(inc) = host_a_ep.accept().await {
                if let Ok(connecting) = inc.accept() {
                    if let Ok(conn) = connecting.await {
                        if let Ok((mut send, mut recv)) = conn.accept_bi().await {
                            if let Ok(ControlFrame::AuthRequest { .. }) =
                                read_frame(&mut recv).await
                            {
                                let _ = write_frame(
                                    &mut send,
                                    &ControlFrame::AuthResponse {
                                        ok: true,
                                        session_id: Some("sess-a".into()),
                                        error: None,
                                        server_peer_id: id_a.peer_id(),
                                    },
                                )
                                .await;
                            }
                            tokio::spawn(async move {
                                while let Ok(frame) = read_frame(&mut recv).await {
                                    if let ControlFrame::Ping { ts_nanos } = frame {
                                        if write_frame(&mut send, &ControlFrame::Pong { ts_nanos })
                                            .await
                                            .is_err()
                                        {
                                            break;
                                        }
                                    }
                                }
                            });
                            while let Ok((s, r)) = conn.accept_bi().await {
                                let _ = handle_iroh_proxy_stream(
                                    s,
                                    r,
                                    &token_a.claims,
                                    &filter_a,
                                    http_a.as_ref(),
                                )
                                .await;
                            }
                        }
                    }
                }
            }
        });

        let handle_b = tokio::spawn(async move {
            let http_b = Arc::new(HttpUpstreamClient::new(upstream_b, Duration::from_secs(5)));
            while let Some(inc) = host_b_ep.accept().await {
                if let Ok(connecting) = inc.accept() {
                    if let Ok(conn) = connecting.await {
                        let hb = http_b.clone();
                        let fb = filter_b.clone();
                        let claims_b = token_b.claims.clone();
                        let peer_id_b = id_b.peer_id();
                        tokio::spawn(async move {
                            if let Ok((mut send, mut recv)) = conn.accept_bi().await {
                                if let Ok(ControlFrame::AuthRequest { .. }) =
                                    read_frame(&mut recv).await
                                {
                                    let _ = write_frame(
                                        &mut send,
                                        &ControlFrame::AuthResponse {
                                            ok: true,
                                            session_id: Some("sess-b".into()),
                                            error: None,
                                            server_peer_id: peer_id_b,
                                        },
                                    )
                                    .await;
                                }
                                tokio::spawn(async move {
                                    while let Ok(frame) = read_frame(&mut recv).await {
                                        if let ControlFrame::Ping { ts_nanos } = frame {
                                            if write_frame(
                                                &mut send,
                                                &ControlFrame::Pong { ts_nanos },
                                            )
                                            .await
                                            .is_err()
                                            {
                                                break;
                                            }
                                        }
                                    }
                                });
                                while let Ok((s, r)) = conn.accept_bi().await {
                                    let _ =
                                        handle_iroh_proxy_stream(s, r, &claims_b, &fb, hb.as_ref())
                                            .await;
                                }
                            }
                        });
                    }
                }
            }
        });

        let conn_a = client_ep.connect_with_invite(&invite_a).await.unwrap();
        let conn_b = client_ep.connect_with_invite(&invite_b).await.unwrap();

        let scheduler = PoolScheduler::new(vec![
            PooledPeer {
                endpoint_id: peer_a_id.clone(),
                alias: Some("host-a".to_string()),
                state: PeerState::Online,
                degraded_until: None,
                allowed_models: vec!["qwen3.8-27b".to_string()],
                telemetry: NodeTelemetry {
                    loaded_models: vec!["qwen3.8-27b".to_string()],
                    available_models: vec!["qwen3.8-27b".to_string()],
                    active_requests: 0,
                    max_concurrent: 4,
                    vram_free_mb: Some(16000),
                    rtt_ms: 1,
                },
                is_direct_p2p: true,
                weight: 100,
                client: Arc::new(IrohProxyUpstream::new(
                    conn_a.conn.clone(),
                    Duration::from_secs(5),
                )),
            },
            PooledPeer {
                endpoint_id: peer_b_id.clone(),
                alias: Some("host-b".to_string()),
                state: PeerState::Online,
                degraded_until: None,
                allowed_models: vec!["qwen3.8-27b".to_string()],
                telemetry: NodeTelemetry {
                    loaded_models: vec!["qwen3.8-27b".to_string()],
                    available_models: vec!["qwen3.8-27b".to_string()],
                    active_requests: 0,
                    max_concurrent: 4,
                    vram_free_mb: Some(16000),
                    rtt_ms: 5,
                },
                is_direct_p2p: true,
                weight: 100,
                client: Arc::new(IrohProxyUpstream::new(
                    conn_b.conn.clone(),
                    Duration::from_secs(5),
                )),
            },
        ]);

        // Shut down Host A right before sending the request.
        handle_a.abort();
        conn_a.conn.close(0u32.into(), b"shutdown");
        drop(conn_a);
        let _ = tokio::time::timeout(Duration::from_secs(1), host_a.close()).await;

        let tmp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = tmp.local_addr().unwrap().port();
        drop(tmp);

        let api_key = "vant_sk_pool_failover_test".to_string();
        let state = Arc::new(GatewayState {
            policy: AccessPolicy::default(),
            listen_port: port,
            local_api_key: api_key.clone(),
            inference_timeout: Duration::from_secs(5),
            keepalive_interval: Duration::from_secs(15),
            upstream: Arc::new(scheduler),
        });
        let mut server = GatewayServer::new();
        let port = server.start(port, state).await.unwrap();

        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let res = http
            .post(format!("http://127.0.0.1:{}/v1/chat/completions", port))
            .header("Host", format!("127.0.0.1:{}", port))
            .header("Authorization", format!("Bearer {}", api_key))
            .json(&serde_json::json!({
                "model": "qwen3.8-27b",
                "messages": [{"role": "user", "content": "hello"}]
            }))
            .send()
            .await
            .unwrap();

        if res.status() != 200 {
            let st = res.status();
            let txt = res.text().await.unwrap_or_default();
            panic!("expected 200, got {} body={}", st, txt);
        }
        assert_eq!(
            res.headers()
                .get("x-vant-failover-count")
                .and_then(|v| v.to_str().ok()),
            Some("1")
        );
        assert_eq!(
            res.headers()
                .get("x-vant-peer-id")
                .and_then(|v| v.to_str().ok()),
            Some(peer_b_id.as_str())
        );

        let body: serde_json::Value = res.json().await.unwrap();
        assert_eq!(body["choices"][0]["message"]["content"], "from-host-b");

        handle_b.abort();
        drop(conn_b);
        host_b.close().await;
        client_ep.close().await;
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
        let _ = std::fs::remove_dir_all(&dir_c);
    }
}
