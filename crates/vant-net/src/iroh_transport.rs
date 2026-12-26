use crate::{MdnsDiscovery, NetError};
use iroh::endpoint::{presets, Connection, QuicTransportConfig, RecvStream, SendStream};
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayMap, RelayMode, RelayUrl, SecretKey, TransportAddr,
};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::RwLock;
use vant_core::{
    AccessToken, NodeIdentity, RevocationStore, SessionManager, TokenError, VantInvite,
};

pub const VANT_COMPUTE_ALPN: &[u8] = b"/vant/compute/2";
const MAX_FRAME_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RelayConfig {
    Default,
    Custom(Vec<String>),
    Disabled,
}

#[derive(Debug, Clone)]
pub struct IrohConfig {
    pub relay: RelayConfig,
    pub lan_discovery: bool,
    pub keep_alive_secs: u64,
    pub max_idle_secs: u64,
}

impl Default for IrohConfig {
    fn default() -> Self {
        Self {
            relay: RelayConfig::Default,
            lan_discovery: true,
            keep_alive_secs: 15,
            max_idle_secs: 60,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControlFrame {
    AuthRequest {
        token: String,
    },
    AuthResponse {
        ok: bool,
        session_id: Option<String>,
        error: Option<String>,
        server_peer_id: String,
    },
    TokenRotateRequest {
        current_token: String,
    },
    TokenRotateResponse {
        ok: bool,
        new_token: Option<String>,
        error: Option<String>,
    },
    Ping {
        ts_nanos: u64,
    },
    Pong {
        ts_nanos: u64,
    },
    TelemetryRequest,
    NodeTelemetry {
        loaded_models: Vec<String>,
        available_models: Vec<String>,
        active_requests: u32,
        max_concurrent: u32,
        vram_free_mb: Option<u64>,
        rtt_ms: u64,
    },
    Error {
        code: u16,
        message: String,
    },
}

pub async fn write_frame(send: &mut SendStream, frame: &ControlFrame) -> Result<(), NetError> {
    let payload = postcard::to_allocvec(frame)
        .map_err(|e| NetError::Auth(format!("frame encode error: {}", e)))?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(NetError::Auth("frame exceeds maximum size".to_string()));
    }
    let len_bytes = (payload.len() as u32).to_be_bytes();
    send.write_all(&len_bytes)
        .await
        .map_err(|e| NetError::Iroh(e.to_string()))?;
    send.write_all(&payload)
        .await
        .map_err(|e| NetError::Iroh(e.to_string()))?;
    Ok(())
}

/// Decodes a length-prefixed `ControlFrame` from raw bytes, enforcing `MAX_FRAME_BYTES`.
pub fn decode_control_frame(bytes: &[u8]) -> Result<ControlFrame, NetError> {
    if bytes.len() < 4 {
        return Err(NetError::Iroh(
            "frame truncated before length prefix".to_string(),
        ));
    }
    let len = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(NetError::Iroh(format!("invalid frame length: {}", len)));
    }
    let rest = &bytes[4..];
    if rest.len() < len {
        return Err(NetError::Iroh("frame payload truncated".to_string()));
    }
    postcard::from_bytes(&rest[..len])
        .map_err(|e| NetError::Iroh(format!("frame decode error: {}", e)))
}

pub async fn read_frame(recv: &mut RecvStream) -> Result<ControlFrame, NetError> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf)
        .await
        .map_err(|e| NetError::Iroh(e.to_string()))?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(NetError::Iroh(format!("invalid frame length: {}", len)));
    }
    let mut payload = vec![0u8; len];
    recv.read_exact(&mut payload)
        .await
        .map_err(|e| NetError::Iroh(e.to_string()))?;
    postcard::from_bytes(&payload).map_err(|e| NetError::Iroh(format!("frame decode error: {}", e)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionPathKind {
    DirectP2p,
    Relayed,
}

impl std::fmt::Display for ConnectionPathKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DirectP2p => write!(f, "Direct P2P"),
            Self::Relayed => write!(f, "Relayed"),
        }
    }
}

pub struct AuthenticatedIrohClient {
    pub conn: Connection,
    pub send: SendStream,
    pub recv: RecvStream,
    pub session_id: String,
    pub server_peer_id: String,
    pub path_kind: ConnectionPathKind,
    pub rtt_ms: u64,
}

impl AuthenticatedIrohClient {
    pub async fn ping(&mut self) -> Result<u64, NetError> {
        let now_nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64;
        let started = Instant::now();
        write_frame(
            &mut self.send,
            &ControlFrame::Ping {
                ts_nanos: now_nanos,
            },
        )
        .await?;
        match read_frame(&mut self.recv).await? {
            ControlFrame::Pong { .. } => {
                let rtt = started.elapsed().as_millis().max(1) as u64;
                self.rtt_ms = rtt;
                Ok(rtt)
            }
            ControlFrame::Error { code, message } => {
                Err(NetError::Auth(format!("error {}: {}", code, message)))
            }
            other => Err(NetError::Iroh(format!("unexpected frame: {:?}", other))),
        }
    }

    pub async fn rotate_token(&mut self, current_token: &str) -> Result<String, NetError> {
        write_frame(
            &mut self.send,
            &ControlFrame::TokenRotateRequest {
                current_token: current_token.to_string(),
            },
        )
        .await?;
        match read_frame(&mut self.recv).await? {
            ControlFrame::TokenRotateResponse {
                ok: true,
                new_token: Some(tok),
                ..
            } => Ok(tok),
            ControlFrame::TokenRotateResponse { error, .. } => Err(NetError::Auth(
                error.unwrap_or_else(|| "token rotation rejected".to_string()),
            )),
            other => Err(NetError::Iroh(format!("unexpected frame: {:?}", other))),
        }
    }
}

pub struct IrohTransport {
    endpoint: Endpoint,
    _mdns: Option<MdnsDiscovery>,
}

impl IrohTransport {
    pub async fn bind(identity: &NodeIdentity, config: IrohConfig) -> Result<Self, NetError> {
        let secret = SecretKey::from_bytes(&identity.signing_key.to_bytes());

        let relay_mode = match &config.relay {
            RelayConfig::Default => RelayMode::Default,
            RelayConfig::Disabled => RelayMode::Disabled,
            RelayConfig::Custom(urls) => {
                let parsed: Result<Vec<RelayUrl>, _> =
                    urls.iter().map(|u| RelayUrl::from_str(u)).collect();
                let list =
                    parsed.map_err(|e| NetError::Iroh(format!("invalid relay url: {}", e)))?;
                RelayMode::Custom(RelayMap::from_iter(list))
            }
        };

        let mut transport_cfg = QuicTransportConfig::builder();
        if config.keep_alive_secs > 0 {
            transport_cfg =
                transport_cfg.keep_alive_interval(Duration::from_secs(config.keep_alive_secs));
        }
        if config.max_idle_secs > 0 {
            if let Ok(idle) = Duration::from_secs(config.max_idle_secs).try_into() {
                transport_cfg = transport_cfg.max_idle_timeout(Some(idle));
            }
        }

        let endpoint = Endpoint::builder(presets::N0)
            .secret_key(secret)
            .alpns(vec![VANT_COMPUTE_ALPN.to_vec()])
            .relay_mode(relay_mode)
            .transport_config(transport_cfg.build())
            .bind()
            .await
            .map_err(|e| NetError::Iroh(e.to_string()))?;

        let mdns = if config.lan_discovery {
            match MdnsDiscovery::new() {
                Ok(m) => {
                    let port = endpoint
                        .addr()
                        .ip_addrs()
                        .next()
                        .map(|a| a.port())
                        .unwrap_or(8384);
                    let _ = m.advertise(
                        &endpoint.id().to_string(),
                        &NodeIdentity::device_name(),
                        port,
                    );
                    Some(m)
                }
                Err(e) => {
                    log::warn!("mDNS LAN discovery unavailable: {}", e);
                    None
                }
            }
        } else {
            None
        };

        Ok(Self {
            endpoint,
            _mdns: mdns,
        })
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    pub fn endpoint_id(&self) -> EndpointId {
        self.endpoint.id()
    }

    pub fn endpoint_addr(&self) -> EndpointAddr {
        self.endpoint.addr()
    }

    pub async fn wait_online(&self, timeout_dur: Duration) {
        let _ = tokio::time::timeout(timeout_dur, self.endpoint.online()).await;
    }

    pub fn build_invite(&self, token: String) -> VantInvite {
        let addr = self.endpoint.addr();
        let relay_urls = addr.relay_urls().map(|u| u.to_string()).collect();
        let direct_addrs = addr.ip_addrs().map(|a| a.to_string()).collect();
        VantInvite {
            endpoint_id: addr.id.to_string(),
            relay_urls,
            direct_addrs,
            token,
        }
    }

    pub async fn connect_with_invite(
        &self,
        invite: &VantInvite,
    ) -> Result<AuthenticatedIrohClient, NetError> {
        let target_id = EndpointId::from_str(&invite.endpoint_id)
            .map_err(|e| NetError::Iroh(format!("invalid endpoint_id: {}", e)))?;

        let mut addrs: Vec<TransportAddr> = Vec::new();
        for raw in &invite.direct_addrs {
            if let Ok(sock) = raw.parse::<SocketAddr>() {
                addrs.push(TransportAddr::Ip(sock));
            }
        }
        for raw in &invite.relay_urls {
            if let Ok(relay) = RelayUrl::from_str(raw) {
                addrs.push(TransportAddr::Relay(relay));
            }
        }

        let target_addr = EndpointAddr::from_parts(target_id, addrs);
        let conn = self
            .endpoint
            .connect(target_addr, VANT_COMPUTE_ALPN)
            .await
            .map_err(|e| NetError::Iroh(e.to_string()))?;

        let (mut send, mut recv) = conn
            .open_bi()
            .await
            .map_err(|e| NetError::Iroh(e.to_string()))?;

        write_frame(
            &mut send,
            &ControlFrame::AuthRequest {
                token: invite.token.clone(),
            },
        )
        .await?;

        let resp = read_frame(&mut recv).await?;
        let (session_id, server_peer_id) = match resp {
            ControlFrame::AuthResponse {
                ok: true,
                session_id: Some(sid),
                server_peer_id,
                ..
            } => (sid, server_peer_id),
            ControlFrame::AuthResponse { error, .. } => {
                conn.close(1u32.into(), b"auth_rejected");
                return Err(NetError::Auth(
                    error.unwrap_or_else(|| "authentication rejected".to_string()),
                ));
            }
            other => {
                conn.close(1u32.into(), b"unexpected_frame");
                return Err(NetError::Iroh(format!(
                    "unexpected auth reply: {:?}",
                    other
                )));
            }
        };

        let path_kind = {
            if conn.paths().iter().any(|p| p.is_selected() && p.is_ip()) {
                ConnectionPathKind::DirectP2p
            } else {
                ConnectionPathKind::Relayed
            }
        };

        let mut client = AuthenticatedIrohClient {
            conn,
            send,
            recv,
            session_id,
            server_peer_id,
            path_kind,
            rtt_ms: 0,
        };
        let _ = client.ping().await?;
        Ok(client)
    }

    pub async fn close(self) {
        self.endpoint.close().await;
    }
}

/// Runs the host accept loop enforcing Ed25519 token verification, revocation,
/// concurrency limits, and token rotation.
pub async fn serve_iroh_connections(
    endpoint: Endpoint,
    host_identity: Arc<NodeIdentity>,
    revocations: Arc<RwLock<RevocationStore>>,
    sessions: Arc<SessionManager>,
) {
    let verifying_key = host_identity.signing_key.verifying_key();

    while let Some(incoming) = endpoint.accept().await {
        let host_id = host_identity.clone();
        let rev_store = revocations.clone();
        let sess_mgr = sessions.clone();

        tokio::spawn(async move {
            let conn = match incoming.await {
                Ok(c) => c,
                Err(e) => {
                    log::warn!("Incoming QUIC accept failed: {}", e);
                    return;
                }
            };
            let remote_peer = conn.remote_id().to_string();

            let (mut send, mut recv) = match conn.accept_bi().await {
                Ok(streams) => streams,
                Err(e) => {
                    log::warn!("Failed to open control stream from {}: {}", remote_peer, e);
                    return;
                }
            };

            let token_str = match read_frame(&mut recv).await {
                Ok(ControlFrame::AuthRequest { token }) => token,
                Ok(_) => {
                    let _ = write_frame(
                        &mut send,
                        &ControlFrame::AuthResponse {
                            ok: false,
                            session_id: None,
                            error: Some("expected AuthRequest".to_string()),
                            server_peer_id: host_id.peer_id(),
                        },
                    )
                    .await;
                    conn.close(1u32.into(), b"invalid_handshake");
                    return;
                }
                Err(_) => return,
            };

            let verified = {
                let guard = rev_store.read().await;
                AccessToken::verify(&token_str, &verifying_key, Some(&guard))
            };

            let verified = match verified {
                Ok(t) => t,
                Err(err) => {
                    let code_reason = match err {
                        TokenError::Expired => "token expired",
                        TokenError::Revoked => "token revoked",
                        TokenError::InvalidSignature | TokenError::InvalidEncoding => {
                            "invalid token"
                        }
                        _ => "authentication failed",
                    };
                    let _ = write_frame(
                        &mut send,
                        &ControlFrame::AuthResponse {
                            ok: false,
                            session_id: None,
                            error: Some(format!("{}: {}", code_reason, err)),
                            server_peer_id: host_id.peer_id(),
                        },
                    )
                    .await;
                    let _ = send.finish();
                    let _ = tokio::time::timeout(Duration::from_millis(250), conn.closed()).await;
                    conn.close(2u32.into(), code_reason.as_bytes());
                    return;
                }
            };

            let mut session_guard = match sess_mgr.register_session(
                &verified.claims.token_id,
                &remote_peer,
                verified.claims.max_concurrent,
            ) {
                Ok(g) => g,
                Err(e) => {
                    let _ = write_frame(
                        &mut send,
                        &ControlFrame::AuthResponse {
                            ok: false,
                            session_id: None,
                            error: Some(e.to_string()),
                            server_peer_id: host_id.peer_id(),
                        },
                    )
                    .await;
                    let _ = send.finish();
                    let _ = tokio::time::timeout(Duration::from_millis(250), conn.closed()).await;
                    conn.close(3u32.into(), b"concurrency_limit");
                    return;
                }
            };

            let _ = write_frame(
                &mut send,
                &ControlFrame::AuthResponse {
                    ok: true,
                    session_id: Some(session_guard.session_id().to_string()),
                    error: None,
                    server_peer_id: host_id.peer_id(),
                },
            )
            .await;

            loop {
                tokio::select! {
                    _ = session_guard.cancelled() => {
                        let _ = write_frame(&mut send, &ControlFrame::Error {
                            code: 401,
                            message: "session revoked".to_string(),
                        }).await;
                        conn.close(4u32.into(), b"revoked");
                        break;
                    }
                    frame_res = read_frame(&mut recv) => {
                        match frame_res {
                            Ok(ControlFrame::Ping { ts_nanos }) => {
                                if write_frame(&mut send, &ControlFrame::Pong { ts_nanos }).await.is_err() {
                                    break;
                                }
                            }
                            Ok(ControlFrame::TelemetryRequest) => {
                                let frame = ControlFrame::NodeTelemetry {
                                    loaded_models: Vec::new(),
                                    available_models: verified.claims.allowed_models.clone(),
                                    active_requests: sess_mgr.total_active() as u32,
                                    max_concurrent: verified.claims.max_concurrent,
                                    vram_free_mb: None,
                                    rtt_ms: 0,
                                };
                                if write_frame(&mut send, &frame).await.is_err() {
                                    break;
                                }
                            }
                            Ok(ControlFrame::TokenRotateRequest { current_token }) => {
                                let rev = rev_store.read().await;
                                let resp = match AccessToken::verify(&current_token, &verifying_key, Some(&rev)) {
                                    Ok(tok) => match tok.rotate(&host_id.signing_key, chrono::Duration::hours(1)) {
                                        Ok(next) => ControlFrame::TokenRotateResponse {
                                            ok: true,
                                            new_token: Some(next.encoded),
                                            error: None,
                                        },
                                        Err(e) => ControlFrame::TokenRotateResponse {
                                            ok: false,
                                            new_token: None,
                                            error: Some(e.to_string()),
                                        },
                                    },
                                    Err(e) => ControlFrame::TokenRotateResponse {
                                        ok: false,
                                        new_token: None,
                                        error: Some(e.to_string()),
                                    },
                                };
                                if write_frame(&mut send, &resp).await.is_err() {
                                    break;
                                }
                            }
                            Ok(_) => {}
                            Err(_) => break,
                        }
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn end_to_end_iroh_auth_ping_rotate_revoke_and_expiry() {
        let host_id = Arc::new(NodeIdentity::generate().unwrap());
        let client_id = NodeIdentity::generate().unwrap();

        let host_cfg = IrohConfig {
            relay: RelayConfig::Disabled,
            lan_discovery: false,
            keep_alive_secs: 10,
            max_idle_secs: 30,
        };
        let client_cfg = host_cfg.clone();

        let host_transport = IrohTransport::bind(&host_id, host_cfg).await.unwrap();
        let client_transport = IrohTransport::bind(&client_id, client_cfg).await.unwrap();

        let revocations = Arc::new(RwLock::new(RevocationStore::in_memory()));
        let sessions = Arc::new(SessionManager::new());

        let server_task = tokio::spawn(serve_iroh_connections(
            host_transport.endpoint().clone(),
            host_id.clone(),
            revocations.clone(),
            sessions.clone(),
        ));

        // 1. Issue valid scoped token & invite
        let token = AccessToken::issue(
            &host_id.signing_key,
            vec!["qwen2.5-coder:32b".to_string()],
            chrono::Duration::minutes(10),
            2,
            60,
            true,
        );
        let invite = host_transport.build_invite(token.encoded.clone());
        let encoded = invite.encode();
        let decoded = VantInvite::decode(&encoded).unwrap();

        // 2. Connect & verify AuthResponse + Ping/Pong + Token Rotation
        let mut client = client_transport
            .connect_with_invite(&decoded)
            .await
            .unwrap();
        assert_eq!(client.server_peer_id, host_id.peer_id());
        let rtt = client.ping().await.unwrap();
        assert!(rtt >= 1);

        let rotated = client.rotate_token(&token.encoded).await.unwrap();
        assert!(rotated.starts_with("vant2."));

        // 3. Revoke token and verify immediate rejection of subsequent connections
        {
            revocations
                .write()
                .await
                .revoke(&token.claims.token_id)
                .unwrap();
        }
        sessions.revoke_token(&token.claims.token_id);

        let rejected = client_transport.connect_with_invite(&decoded).await;
        assert!(matches!(rejected, Err(NetError::Auth(_))));

        // 4. Expired token must also be rejected
        let expired_tok = AccessToken::issue(
            &host_id.signing_key,
            vec![],
            chrono::Duration::seconds(-30),
            1,
            30,
            false,
        );
        let expired_invite = host_transport.build_invite(expired_tok.encoded);
        let expired_res = client_transport.connect_with_invite(&expired_invite).await;
        assert!(matches!(expired_res, Err(NetError::Auth(_))));

        drop(client);
        client_transport.close().await;
        host_transport.close().await;
        server_task.abort();
    }
}
