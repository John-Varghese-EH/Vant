use async_trait::async_trait;
use axum::{routing::post, Json, Router};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Notify, RwLock};
use vant_core::{
    AccessToken, NodeIdentity, NodeTelemetry, PeerState, RevocationStore, SessionManager,
};
use vant_net::iroh_transport::{read_frame, serve_iroh_connections, write_frame, ControlFrame};
use vant_net::{IrohConfig, IrohTransport, NetError, RelayConfig};
use vant_proxy::host_filter::HostFilterConfig;
use vant_proxy::iroh_tunnel::{handle_iroh_proxy_stream, IrohProxyUpstream};
use vant_proxy::scheduler::{PoolScheduler, PooledPeer};
use vant_proxy::{HttpUpstreamClient, ProxyError, UpstreamClient, UpstreamResponse};
use vant_runtime::QuotaManager;

struct FailingUpstream {
    status: Option<u16>,
}

#[async_trait]
impl UpstreamClient for FailingUpstream {
    async fn forward(
        &self,
        _method: &str,
        _path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<UpstreamResponse, ProxyError> {
        match self.status {
            Some(code) => Ok(UpstreamResponse {
                status: code,
                headers: vec![("content-type".to_string(), "text/plain".to_string())],
                body: format!("injected failure {}", code).into_bytes(),
            }),
            None => Err(ProxyError::Upstream("injected connection drop".to_string())),
        }
    }
}

#[tokio::test]
async fn chaos_mid_stream_disconnect_releases_semaphore_and_aborts_upstream() {
    let dir_host = std::env::temp_dir().join(format!("vant-chaos-h-{}", uuid::Uuid::new_v4()));
    let dir_client = std::env::temp_dir().join(format!("vant-chaos-c-{}", uuid::Uuid::new_v4()));
    let id_host = NodeIdentity::load_or_create(Some(&dir_host)).unwrap();
    let id_client = NodeIdentity::load_or_create(Some(&dir_client)).unwrap();

    let cfg = IrohConfig {
        relay: RelayConfig::Disabled,
        lan_discovery: false,
        keep_alive_secs: 5,
        max_idle_secs: 30,
    };
    let host = IrohTransport::bind(&id_host, cfg.clone()).await.unwrap();
    let client_ep = IrohTransport::bind(&id_client, cfg).await.unwrap();

    let token = AccessToken::issue(
        &id_host.signing_key,
        vec!["qwen3.8-27b".to_string()],
        chrono::Duration::minutes(5),
        1,
        60,
        false,
    );
    let invite = host.build_invite(token.encoded.clone());

    let quota = Arc::new(QuotaManager::new());
    let upstream_aborted = Arc::new(AtomicBool::new(false));
    let upstream_started = Arc::new(Notify::new());

    struct DropGuard(Arc<AtomicBool>);
    impl Drop for DropGuard {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    let host_ep = host.endpoint().clone();
    let quota_h = quota.clone();
    let aborted_h = upstream_aborted.clone();
    let started_h = upstream_started.clone();
    let token_id = token.claims.token_id.clone();

    let host_task = tokio::spawn(async move {
        if let Some(inc) = host_ep.accept().await {
            if let Ok(connecting) = inc.accept() {
                if let Ok(conn) = connecting.await {
                    if let Ok((mut send, mut recv)) = conn.accept_bi().await {
                        if let Ok(ControlFrame::AuthRequest { .. }) = read_frame(&mut recv).await {
                            let _ = write_frame(
                                &mut send,
                                &ControlFrame::AuthResponse {
                                    ok: true,
                                    session_id: Some("chaos-sess".into()),
                                    error: None,
                                    server_peer_id: id_host.peer_id(),
                                },
                            )
                            .await;
                        }
                        tokio::spawn(async move {
                            while let Ok(frame) = read_frame(&mut recv).await {
                                if let ControlFrame::Ping { ts_nanos } = frame {
                                    let _ =
                                        write_frame(&mut send, &ControlFrame::Pong { ts_nanos })
                                            .await;
                                }
                            }
                        });
                        if let Ok((_s, _r)) = conn.accept_bi().await {
                            let _permit = quota_h.acquire(&token_id, 1, 60).unwrap();
                            let _guard = DropGuard(aborted_h);
                            started_h.notify_one();
                            tokio::select! {
                                _ = conn.closed() => {}
                                _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                            }
                        }
                    }
                }
            }
        }
    });

    let conn = client_ep.connect_with_invite(&invite).await.unwrap();
    let (mut s, _r) = conn.conn.open_bi().await.unwrap();
    s.write_all(b"partial-stream").await.unwrap();

    upstream_started.notified().await;
    // Abruptly drop client connection mid-generation.
    conn.conn.close(9u32.into(), b"client_crash");
    drop(conn);

    // Host must abort upstream and release the single-slot semaphore within 1 second.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    loop {
        if upstream_aborted.load(Ordering::SeqCst) {
            if let Ok(_permit) = quota.acquire(&token.claims.token_id, 1, 60) {
                break;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "host did not abort upstream and release semaphore within 1s"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    host_task.abort();
    let _ = tokio::time::timeout(Duration::from_secs(1), host.close()).await;
    let _ = tokio::time::timeout(Duration::from_secs(1), client_ep.close()).await;
    let _ = std::fs::remove_dir_all(&dir_host);
    let _ = std::fs::remove_dir_all(&dir_client);
}

#[tokio::test]
async fn chaos_revocation_storm_terminates_10_concurrent_streams() {
    let host_id = Arc::new(NodeIdentity::generate().unwrap());
    let client_id = NodeIdentity::generate().unwrap();

    let cfg = IrohConfig {
        relay: RelayConfig::Disabled,
        lan_discovery: false,
        keep_alive_secs: 5,
        max_idle_secs: 30,
    };
    let host = IrohTransport::bind(&host_id, cfg.clone()).await.unwrap();
    let client = IrohTransport::bind(&client_id, cfg).await.unwrap();

    let revocations = Arc::new(RwLock::new(RevocationStore::in_memory()));
    let sessions = Arc::new(SessionManager::new());

    let server_task = tokio::spawn(serve_iroh_connections(
        host.endpoint().clone(),
        host_id.clone(),
        revocations.clone(),
        sessions.clone(),
    ));

    let token = AccessToken::issue(
        &host_id.signing_key,
        vec!["qwen3.8-27b".to_string()],
        chrono::Duration::minutes(10),
        10,
        120,
        false,
    );
    let invite = host.build_invite(token.encoded.clone());

    let mut guards = Vec::new();
    for i in 0..10 {
        let g = sessions
            .register_session(&token.claims.token_id, &format!("peer-{}", i), 10)
            .unwrap();
        guards.push(g);
    }
    assert_eq!(sessions.total_active(), 10);

    // Trigger revocation storm.
    revocations
        .write()
        .await
        .revoke(&token.claims.token_id)
        .unwrap();
    let terminated = sessions.revoke_token(&token.claims.token_id);
    assert_eq!(terminated, 10);

    for mut g in guards {
        tokio::time::timeout(Duration::from_millis(200), g.cancelled())
            .await
            .expect("stream guard was not cancelled immediately");
    }

    // Subsequent reconnect must fail with Auth error (Revoked).
    let err = match client.connect_with_invite(&invite).await {
        Ok(_) => panic!("revoked token must be rejected on reconnect"),
        Err(e) => e,
    };
    match err {
        NetError::Auth(msg) => assert!(msg.to_lowercase().contains("revoked"), "got: {}", msg),
        other => panic!("expected NetError::Auth(revoked), got {:?}", other),
    }

    server_task.abort();
    let _ = tokio::time::timeout(Duration::from_secs(1), host.close()).await;
    let _ = tokio::time::timeout(Duration::from_secs(1), client.close()).await;
}

#[tokio::test]
async fn chaos_cascading_host_failure_fails_over_to_host_3() {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Json(serde_json::json!({
                "id": "chatcmpl-host3",
                "object": "chat.completion",
                "choices": [{"index": 0, "message": {"role": "assistant", "content": "from-host-3"}, "finish_reason": "stop"}]
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = listener.local_addr().unwrap();
    let mock_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let id_3 = NodeIdentity::generate().unwrap();
    let id_client = NodeIdentity::generate().unwrap();
    let cfg = IrohConfig {
        relay: RelayConfig::Disabled,
        lan_discovery: false,
        keep_alive_secs: 5,
        max_idle_secs: 30,
    };
    let host_3 = IrohTransport::bind(&id_3, cfg.clone()).await.unwrap();
    let client_ep = IrohTransport::bind(&id_client, cfg).await.unwrap();

    let token_3 = AccessToken::issue(
        &id_3.signing_key,
        vec!["qwen3.8-27b".to_string()],
        chrono::Duration::minutes(10),
        4,
        60,
        false,
    );
    let invite_3 = host_3.build_invite(token_3.encoded.clone());
    let host_3_ep = host_3.endpoint().clone();

    let host_3_task = tokio::spawn(async move {
        let upstream = Arc::new(HttpUpstreamClient::new(
            format!("http://{}", mock_addr),
            Duration::from_secs(5),
        ));
        let filter = HostFilterConfig {
            allow_cloud_fallback: false,
            is_ollama_backend: false,
        };
        if let Some(inc) = host_3_ep.accept().await {
            if let Ok(connecting) = inc.accept() {
                if let Ok(conn) = connecting.await {
                    if let Ok((mut send, mut recv)) = conn.accept_bi().await {
                        if let Ok(ControlFrame::AuthRequest { .. }) = read_frame(&mut recv).await {
                            let _ = write_frame(
                                &mut send,
                                &ControlFrame::AuthResponse {
                                    ok: true,
                                    session_id: Some("sess-3".into()),
                                    error: None,
                                    server_peer_id: id_3.peer_id(),
                                },
                            )
                            .await;
                        }
                        tokio::spawn(async move {
                            while let Ok(frame) = read_frame(&mut recv).await {
                                if let ControlFrame::Ping { ts_nanos } = frame {
                                    let _ =
                                        write_frame(&mut send, &ControlFrame::Pong { ts_nanos })
                                            .await;
                                }
                            }
                        });
                        while let Ok((s, r)) = conn.accept_bi().await {
                            let _ = handle_iroh_proxy_stream(
                                s,
                                r,
                                &token_3.claims,
                                &filter,
                                upstream.as_ref(),
                            )
                            .await;
                        }
                    }
                }
            }
        }
    });

    let conn_3 = client_ep.connect_with_invite(&invite_3).await.unwrap();
    let peer_3_id = host_3.endpoint_id().to_string();

    let scheduler = PoolScheduler::new(vec![
        PooledPeer {
            endpoint_id: "host-1-503".to_string(),
            alias: Some("host-1".to_string()),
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
            client: Arc::new(FailingUpstream { status: Some(503) }),
        },
        PooledPeer {
            endpoint_id: "host-2-drop".to_string(),
            alias: Some("host-2".to_string()),
            state: PeerState::Online,
            degraded_until: None,
            allowed_models: vec!["qwen3.8-27b".to_string()],
            telemetry: NodeTelemetry {
                loaded_models: vec!["qwen3.8-27b".to_string()],
                available_models: vec!["qwen3.8-27b".to_string()],
                active_requests: 0,
                max_concurrent: 4,
                vram_free_mb: Some(16000),
                rtt_ms: 2,
            },
            is_direct_p2p: true,
            weight: 100,
            client: Arc::new(FailingUpstream { status: None }),
        },
        PooledPeer {
            endpoint_id: peer_3_id.clone(),
            alias: Some("host-3".to_string()),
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
                conn_3.conn.clone(),
                Duration::from_secs(5),
            )),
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
    assert!(resp
        .headers
        .iter()
        .any(|(k, v)| k == "x-vant-failover-count" && v == "2"));
    assert!(resp
        .headers
        .iter()
        .any(|(k, v)| k == "x-vant-peer-id" && v == &peer_3_id));

    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["choices"][0]["message"]["content"], "from-host-3");

    host_3_task.abort();
    mock_task.abort();
    drop(conn_3);
    let _ = tokio::time::timeout(Duration::from_secs(1), host_3.close()).await;
    let _ = tokio::time::timeout(Duration::from_secs(1), client_ep.close()).await;
}
