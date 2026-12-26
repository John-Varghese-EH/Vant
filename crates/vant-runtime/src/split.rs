use iroh::endpoint::{presets, QuicTransportConfig, RecvStream, SendStream};
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayMap, RelayMode, RelayUrl, SecretKey, TransportAddr,
};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::process::Stdio;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use sysinfo::System;
use thiserror::Error;
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, Command};
use tokio::sync::RwLock;
use vant_core::{AccessToken, NodeIdentity, RevocationStore, VantInvite};
use vant_net::RelayConfig;

pub const VANT_RPC_ALPN: &[u8] = b"/vant/rpc/2";
const MAX_RPC_HANDSHAKE_BYTES: usize = 64 * 1024;
const WAN_RTT_WARN_MS: u64 = 15;

#[derive(Debug, Error)]
pub enum SplitError {
    #[error("Iroh endpoint error: {0}")]
    Iroh(String),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("RPC authentication failed: {0}")]
    Auth(String),
    #[error("Process launch failed: {0}")]
    Process(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerHardwareInfo {
    pub device_name: String,
    pub total_ram_mb: u64,
    pub available_ram_mb: u64,
}

impl WorkerHardwareInfo {
    pub fn collect() -> Self {
        let mut sys = System::new_all();
        sys.refresh_memory();
        Self {
            device_name: NodeIdentity::device_name(),
            total_ram_mb: sys.total_memory() / (1024 * 1024),
            available_ram_mb: sys.available_memory() / (1024 * 1024),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcHandshake {
    pub token: String,
    pub ts_nanos: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcHandshakeAck {
    pub ok: bool,
    pub error: Option<String>,
    pub hardware: Option<WorkerHardwareInfo>,
}

async fn write_rpc_msg<T: Serialize>(send: &mut SendStream, msg: &T) -> Result<(), SplitError> {
    let bytes = postcard::to_allocvec(msg).map_err(|e| SplitError::Iroh(e.to_string()))?;
    if bytes.len() > MAX_RPC_HANDSHAKE_BYTES {
        return Err(SplitError::Iroh("handshake message too large".to_string()));
    }
    let len = (bytes.len() as u32).to_be_bytes();
    send.write_all(&len)
        .await
        .map_err(|e| SplitError::Iroh(e.to_string()))?;
    send.write_all(&bytes)
        .await
        .map_err(|e| SplitError::Iroh(e.to_string()))?;
    Ok(())
}

async fn read_rpc_msg<T: for<'de> Deserialize<'de>>(
    recv: &mut RecvStream,
) -> Result<T, SplitError> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf)
        .await
        .map_err(|e| SplitError::Iroh(e.to_string()))?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_RPC_HANDSHAKE_BYTES {
        return Err(SplitError::Iroh(format!("invalid handshake len {}", len)));
    }
    let mut buf = vec![0u8; len];
    recv.read_exact(&mut buf)
        .await
        .map_err(|e| SplitError::Iroh(e.to_string()))?;
    postcard::from_bytes(&buf).map_err(|e| SplitError::Iroh(e.to_string()))
}

pub fn build_relay_mode(relay: &RelayConfig) -> Result<RelayMode, SplitError> {
    match relay {
        RelayConfig::Default => Ok(RelayMode::Default),
        RelayConfig::Disabled => Ok(RelayMode::Disabled),
        RelayConfig::Custom(urls) => {
            let parsed: Result<Vec<RelayUrl>, _> =
                urls.iter().map(|u| RelayUrl::from_str(u)).collect();
            let list = parsed.map_err(|e| SplitError::Iroh(format!("invalid relay url: {}", e)))?;
            Ok(RelayMode::Custom(RelayMap::from_iter(list)))
        }
    }
}

pub async fn bind_rpc_endpoint(
    identity: &NodeIdentity,
    relay: &RelayConfig,
) -> Result<Endpoint, SplitError> {
    let secret = SecretKey::from_bytes(&identity.signing_key.to_bytes());
    let mut transport_cfg = QuicTransportConfig::builder();
    transport_cfg = transport_cfg.keep_alive_interval(Duration::from_secs(15));
    if let Ok(idle) = Duration::from_secs(60).try_into() {
        transport_cfg = transport_cfg.max_idle_timeout(Some(idle));
    }

    Endpoint::builder(presets::N0)
        .secret_key(secret)
        .alpns(vec![VANT_RPC_ALPN.to_vec()])
        .relay_mode(build_relay_mode(relay)?)
        .transport_config(transport_cfg.build())
        .bind()
        .await
        .map_err(|e| SplitError::Iroh(e.to_string()))
}

/// Spawns `llama.cpp` `rpc-server` bound strictly to `127.0.0.1:<port>` with `kill_on_drop(true)`.
pub fn spawn_local_rpc_server(binary: &str, local_port: u16) -> Result<Child, SplitError> {
    Command::new(binary)
        .arg("--host")
        .arg("127.0.0.1")
        .arg("--port")
        .arg(local_port.to_string())
        .kill_on_drop(true)
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| SplitError::Process(format!("failed to spawn {}: {}", binary, e)))
}

/// Runs the Worker accept loop for `b"/vant/rpc/2"`, authenticating each stream
/// and bridging directly to `127.0.0.1:<local_rpc_port>` via `tokio::io::copy_bidirectional`.
pub async fn serve_rpc_worker(
    endpoint: Endpoint,
    worker_identity: Arc<NodeIdentity>,
    revocations: Arc<RwLock<RevocationStore>>,
    local_rpc_port: u16,
) {
    let verifying_key = worker_identity.signing_key.verifying_key();

    while let Some(incoming) = endpoint.accept().await {
        let rev_store = revocations.clone();
        tokio::spawn(async move {
            let conn = match incoming.await {
                Ok(c) => c,
                Err(e) => {
                    log::warn!("[Worker] Incoming RPC QUIC connection failed: {}", e);
                    return;
                }
            };

            loop {
                let (mut send, mut recv) = match conn.accept_bi().await {
                    Ok(s) => s,
                    Err(_) => break,
                };

                let rev_inner = rev_store.clone();
                let vk = verifying_key;
                tokio::spawn(async move {
                    let hs = match read_rpc_msg::<RpcHandshake>(&mut recv).await {
                        Ok(h) => h,
                        Err(_) => return,
                    };

                    let auth_res = {
                        let guard = rev_inner.read().await;
                        AccessToken::verify(&hs.token, &vk, Some(&guard))
                    };

                    if let Err(err) = auth_res {
                        let _ = write_rpc_msg(
                            &mut send,
                            &RpcHandshakeAck {
                                ok: false,
                                error: Some(err.to_string()),
                                hardware: None,
                            },
                        )
                        .await;
                        let _ = send.finish();
                        return;
                    }

                    let mut tcp =
                        match TcpStream::connect(format!("127.0.0.1:{}", local_rpc_port)).await {
                            Ok(s) => s,
                            Err(e) => {
                                let _ = write_rpc_msg(
                                    &mut send,
                                    &RpcHandshakeAck {
                                        ok: false,
                                        error: Some(format!("local rpc-server unreachable: {}", e)),
                                        hardware: None,
                                    },
                                )
                                .await;
                                let _ = send.finish();
                                return;
                            }
                        };

                    if write_rpc_msg(
                        &mut send,
                        &RpcHandshakeAck {
                            ok: true,
                            error: None,
                            hardware: Some(WorkerHardwareInfo::collect()),
                        },
                    )
                    .await
                    .is_err()
                    {
                        return;
                    }

                    let mut quic_stream = tokio::io::join(recv, send);
                    let _ = tokio::io::copy_bidirectional(&mut quic_stream, &mut tcp).await;
                });
            }
        });
    }
}

pub struct WorkerTunnelBinding {
    pub local_addr: SocketAddr,
    pub rtt_ms: u64,
    pub hardware: Option<WorkerHardwareInfo>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for WorkerTunnelBinding {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn endpoint_addr_from_invite(invite: &VantInvite) -> Result<EndpointAddr, SplitError> {
    let target_id = EndpointId::from_str(&invite.endpoint_id)
        .map_err(|e| SplitError::Iroh(format!("invalid endpoint_id: {}", e)))?;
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
    Ok(EndpointAddr::from_parts(target_id, addrs))
}

/// Coordinator connects to a remote Worker, probes RTT (warning if > 15ms), and
/// binds a local ephemeral loopback TCP listener bridging to the Worker over `iroh` QUIC.
pub async fn bind_coordinator_worker_tunnel(
    coordinator_endpoint: &Endpoint,
    invite: &VantInvite,
) -> Result<WorkerTunnelBinding, SplitError> {
    let target_addr = endpoint_addr_from_invite(invite)?;
    let conn = coordinator_endpoint
        .connect(target_addr, VANT_RPC_ALPN)
        .await
        .map_err(|e| SplitError::Iroh(e.to_string()))?;

    // Measure RTT & fetch worker hardware info via a probe stream
    let started = Instant::now();
    let (mut probe_send, mut probe_recv) = conn
        .open_bi()
        .await
        .map_err(|e| SplitError::Iroh(e.to_string()))?;
    let ts_nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    write_rpc_msg(
        &mut probe_send,
        &RpcHandshake {
            token: invite.token.clone(),
            ts_nanos,
        },
    )
    .await?;
    let ack: RpcHandshakeAck = read_rpc_msg(&mut probe_recv).await?;
    if !ack.ok {
        return Err(SplitError::Auth(
            ack.error
                .unwrap_or_else(|| "worker rejected auth".to_string()),
        ));
    }
    let rtt_ms = started.elapsed().as_millis().max(1) as u64;
    drop(probe_send);
    drop(probe_recv);

    if rtt_ms > WAN_RTT_WARN_MS {
        log::warn!(
            "[SplitCompute] High RTT ({}ms > {}ms) to worker {}. WAN latency will bottleneck token generation.",
            rtt_ms,
            WAN_RTT_WARN_MS,
            invite.endpoint_id
        );
    }

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let local_addr = listener.local_addr()?;
    let token_clone = invite.token.clone();

    let task = tokio::spawn(async move {
        while let Ok((mut tcp, _)) = listener.accept().await {
            let conn_c = conn.clone();
            let tok_c = token_clone.clone();
            tokio::spawn(async move {
                let (mut send, mut recv) = match conn_c.open_bi().await {
                    Ok(s) => s,
                    Err(_) => return,
                };
                let hs = RpcHandshake {
                    token: tok_c,
                    ts_nanos: 0,
                };
                if write_rpc_msg(&mut send, &hs).await.is_err() {
                    return;
                }
                let ack = match read_rpc_msg::<RpcHandshakeAck>(&mut recv).await {
                    Ok(a) if a.ok => a,
                    _ => return,
                };
                let _ = ack;
                let mut quic_stream = tokio::io::join(recv, send);
                let _ = tokio::io::copy_bidirectional(&mut quic_stream, &mut tcp).await;
            });
        }
    });

    Ok(WorkerTunnelBinding {
        local_addr,
        rtt_ms,
        hardware: ack.hardware,
        task,
    })
}

pub fn format_llama_server_rpc_args(
    model_path: &str,
    worker_addrs: &[SocketAddr],
    port: u16,
) -> Vec<String> {
    let rpc_list = worker_addrs
        .iter()
        .map(|a| a.to_string())
        .collect::<Vec<_>>()
        .join(",");
    vec![
        "-m".to_string(),
        model_path.to_string(),
        "--host".to_string(),
        "127.0.0.1".to_string(),
        "--port".to_string(),
        port.to_string(),
        "--rpc".to_string(),
        rpc_list,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn rpc_tunnel_bridges_tcp_echo_over_iroh_quic() {
        // 1. Local TCP echo server simulating llama.cpp rpc-server on 127.0.0.1
        let echo_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_port = echo_listener.local_addr().unwrap().port();
        let echo_task = tokio::spawn(async move {
            while let Ok((mut sock, _)) = echo_listener.accept().await {
                tokio::spawn(async move {
                    let (mut r, mut w) = sock.split();
                    let _ = tokio::io::copy(&mut r, &mut w).await;
                });
            }
        });

        // 2. Worker and Coordinator iroh endpoints
        let worker_id = Arc::new(NodeIdentity::generate().unwrap());
        let coord_id = NodeIdentity::generate().unwrap();

        let worker_ep = bind_rpc_endpoint(&worker_id, &RelayConfig::Disabled)
            .await
            .unwrap();
        let coord_ep = bind_rpc_endpoint(&coord_id, &RelayConfig::Disabled)
            .await
            .unwrap();

        let revocations = Arc::new(RwLock::new(RevocationStore::in_memory()));
        let worker_task = tokio::spawn(serve_rpc_worker(
            worker_ep.clone(),
            worker_id.clone(),
            revocations,
            echo_port,
        ));

        let token = AccessToken::issue(
            &worker_id.signing_key,
            vec!["*".to_string()],
            chrono::Duration::minutes(10),
            4,
            60,
            false,
        );
        let addr = worker_ep.addr();
        let invite = VantInvite {
            endpoint_id: addr.id.to_string(),
            relay_urls: Vec::new(),
            direct_addrs: addr.ip_addrs().map(|a| a.to_string()).collect(),
            token: token.encoded,
        };

        // 3. Coordinator binds ephemeral local TCP listener bridged to Worker over iroh QUIC
        let binding = bind_coordinator_worker_tunnel(&coord_ep, &invite)
            .await
            .unwrap();
        assert!(binding.hardware.is_some());

        // 4. Send bytes through local TCP -> iroh QUIC -> Worker TCP echo -> back
        let mut client_tcp = TcpStream::connect(binding.local_addr).await.unwrap();
        let payload = b"vant-rpc-split-compute-integrity-check";
        client_tcp.write_all(payload).await.unwrap();
        client_tcp.shutdown().await.unwrap();

        let mut echoed = Vec::new();
        client_tcp.read_to_end(&mut echoed).await.unwrap();
        assert_eq!(echoed, payload);

        let args = format_llama_server_rpc_args("model.gguf", &[binding.local_addr], 8080);
        assert!(args.contains(&"--rpc".to_string()));
        assert!(args.contains(&binding.local_addr.to_string()));

        drop(binding);
        coord_ep.close().await;
        worker_ep.close().await;
        worker_task.abort();
        echo_task.abort();
    }
}
