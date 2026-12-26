use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{watch, RwLock};
use vant_core::{
    AccessToken, AuditEvent, AuditEventType, AuditLogger, IpcRequest, IpcResponse, NodeIdentity,
    RevocationStore, SessionManager, SystemPolicy, VantInvite,
};
use vant_runtime::BackendRegistry;

pub struct DaemonIpcContext {
    pub data_dir: PathBuf,
    pub identity: Arc<NodeIdentity>,
    pub endpoint_id: String,
    pub relay_urls: Vec<String>,
    pub direct_addrs: Vec<String>,
    pub revocations: Arc<RwLock<RevocationStore>>,
    pub sessions: Arc<SessionManager>,
    pub backends: Arc<BackendRegistry>,
    pub audit: Arc<AuditLogger>,
    pub policy: SystemPolicy,
    pub shutdown_tx: watch::Sender<bool>,
}

pub fn default_ipc_endpoint(data_dir: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(r"\\.\pipe\vantd")
    } else if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        PathBuf::from(runtime_dir).join("vantd.sock")
    } else {
        data_dir.join("vantd.sock")
    }
}

pub async fn handle_ipc_request(req: IpcRequest, ctx: &DaemonIpcContext) -> IpcResponse {
    match req {
        IpcRequest::Status => IpcResponse::success(serde_json::json!({
            "pid": std::process::id(),
            "endpoint_id": ctx.endpoint_id,
            "relay_urls": ctx.relay_urls,
            "direct_addrs": ctx.direct_addrs,
            "active_sessions": ctx.sessions.total_active(),
        })),
        IpcRequest::Sessions => IpcResponse::success(serde_json::json!({
            "active_sessions": ctx.sessions.total_active(),
        })),
        IpcRequest::Invite {
            models,
            ttl_secs,
            max_concurrent,
            rpm,
            renewable,
        } => {
            let capped_secs = ctx.policy.enforce_ttl_seconds(ttl_secs);
            let ttl = chrono::Duration::seconds(capped_secs as i64);
            let token = AccessToken::issue(
                &ctx.identity.signing_key,
                models,
                ttl,
                max_concurrent,
                rpm,
                renewable,
            );
            let invite = VantInvite {
                endpoint_id: ctx.endpoint_id.clone(),
                relay_urls: ctx.relay_urls.clone(),
                direct_addrs: ctx.direct_addrs.clone(),
                token: token.encoded.clone(),
            };

            let mut ev = AuditEvent::new(AuditEventType::TokenIssued, 200);
            ev.token_id = Some(token.claims.token_id.clone());
            let _ = ctx.audit.record(&ev);

            IpcResponse::success(serde_json::json!({
                "token_id": token.claims.token_id,
                "expires_at": token.claims.expires_at.to_rfc3339(),
                "invite": invite.encode(),
            }))
        }
        IpcRequest::Revoke { token_id } => {
            let res = {
                let mut guard = ctx.revocations.write().await;
                guard.revoke(&token_id)
            };
            match res {
                Ok(()) => {
                    let terminated = ctx.sessions.revoke_token(&token_id);
                    let mut ev = AuditEvent::new(AuditEventType::TokenRevoked, 200);
                    ev.token_id = Some(token_id.clone());
                    let _ = ctx.audit.record(&ev);
                    IpcResponse::success(serde_json::json!({
                        "token_id": token_id,
                        "terminated_sessions": terminated,
                    }))
                }
                Err(e) => IpcResponse::err(format!("Failed to revoke token: {}", e)),
            }
        }
        IpcRequest::Backends => {
            let list = ctx.backends.refresh_all().await;
            IpcResponse::success(serde_json::json!({ "backends": list }))
        }
        IpcRequest::PoolList { pool } => {
            match vant_core::PeerPool::load_or_create(&ctx.data_dir, &pool) {
                Ok(p) => IpcResponse::success(serde_json::json!({ "pool": p })),
                Err(e) => IpcResponse::err(format!("Failed to load pool: {}", e)),
            }
        }
        IpcRequest::PoolSetState {
            pool,
            peer_id,
            state,
        } => match vant_core::PeerPool::load_or_create(&ctx.data_dir, &pool) {
            Ok(mut p) => match p.set_state(&peer_id, state) {
                Ok(()) => match p.save(&ctx.data_dir) {
                    Ok(()) => IpcResponse::success(serde_json::json!({
                        "pool": p.name,
                        "peer_id": peer_id,
                        "state": state,
                    })),
                    Err(e) => IpcResponse::err(format!("Failed to save pool: {}", e)),
                },
                Err(e) => IpcResponse::err(e.to_string()),
            },
            Err(e) => IpcResponse::err(format!("Failed to load pool: {}", e)),
        },
        IpcRequest::Shutdown => {
            let _ = ctx.shutdown_tx.send(true);
            IpcResponse::success(serde_json::json!({ "shutting_down": true }))
        }
    }
}

#[cfg(unix)]
pub async fn spawn_ipc_server(
    socket_path: PathBuf,
    ctx: Arc<DaemonIpcContext>,
) -> Result<tokio::task::JoinHandle<()>, std::io::Error> {
    use std::os::unix::fs::PermissionsExt;

    if let Some(parent) = socket_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if socket_path.exists() {
        let _ = std::fs::remove_file(&socket_path);
    }

    let listener = tokio::net::UnixListener::bind(&socket_path)?;
    std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600))?;

    let handle = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let ctx_c = ctx.clone();
            tokio::spawn(async move {
                let (reader, mut writer) = stream.into_split();
                let mut lines = BufReader::new(reader).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let resp = match serde_json::from_str::<IpcRequest>(&line) {
                        Ok(req) => handle_ipc_request(req, &ctx_c).await,
                        Err(e) => IpcResponse::err(format!("Invalid IPC JSON: {}", e)),
                    };
                    let mut out = serde_json::to_string(&resp).unwrap_or_else(|_| "{}".into());
                    out.push('\n');
                    if writer.write_all(out.as_bytes()).await.is_err() {
                        break;
                    }
                }
            });
        }
    });

    Ok(handle)
}

#[cfg(windows)]
pub async fn spawn_ipc_server(
    pipe_path: PathBuf,
    ctx: Arc<DaemonIpcContext>,
) -> Result<tokio::task::JoinHandle<()>, std::io::Error> {
    use tokio::net::windows::named_pipe::ServerOptions;
    let pipe_name = pipe_path.to_string_lossy().to_string();

    let handle = tokio::spawn(async move {
        loop {
            let Ok(server) = ServerOptions::new().create(&pipe_name) else {
                break;
            };
            if server.connect().await.is_err() {
                continue;
            }
            let ctx_c = ctx.clone();
            tokio::spawn(async move {
                let (reader, mut writer) = tokio::io::split(server);
                let mut lines = BufReader::new(reader).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let resp = match serde_json::from_str::<IpcRequest>(&line) {
                        Ok(req) => handle_ipc_request(req, &ctx_c).await,
                        Err(e) => IpcResponse::err(format!("Invalid IPC JSON: {}", e)),
                    };
                    let mut out = serde_json::to_string(&resp).unwrap_or_else(|_| "{}".into());
                    out.push('\n');
                    if writer.write_all(out.as_bytes()).await.is_err() {
                        break;
                    }
                }
            });
        }
    });

    Ok(handle)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use tokio::net::UnixStream;

    #[tokio::test]
    async fn unix_ipc_roundtrip_status_invite_and_revoke() {
        let dir = std::env::temp_dir().join(format!("vant-ipc-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock_path = dir.join("vantd.sock");

        let identity = Arc::new(NodeIdentity::generate().unwrap());
        let (shutdown_tx, _shutdown_rx) = watch::channel(false);
        let ctx = Arc::new(DaemonIpcContext {
            data_dir: dir.clone(),
            endpoint_id: identity.peer_id(),
            identity,
            relay_urls: vec![],
            direct_addrs: vec!["127.0.0.1:8384".into()],
            revocations: Arc::new(RwLock::new(RevocationStore::in_memory())),
            sessions: Arc::new(SessionManager::new()),
            backends: Arc::new(BackendRegistry::new(vec![])),
            audit: Arc::new(AuditLogger::disabled()),
            policy: SystemPolicy::default(),
            shutdown_tx,
        });

        let server_handle = spawn_ipc_server(sock_path.clone(), ctx.clone())
            .await
            .unwrap();

        let stream = UnixStream::connect(&sock_path).await.unwrap();
        let (r, mut w) = stream.into_split();
        let mut lines = BufReader::new(r).lines();

        // 1. Status
        w.write_all(
            format!("{}\n", serde_json::to_string(&IpcRequest::Status).unwrap()).as_bytes(),
        )
        .await
        .unwrap();
        let status_resp: IpcResponse =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert!(status_resp.ok);
        assert_eq!(status_resp.data.unwrap()["endpoint_id"], ctx.endpoint_id);

        // 2. Invite
        let inv_req = IpcRequest::Invite {
            models: vec!["qwen2.5-coder:32b".into()],
            ttl_secs: 3600,
            max_concurrent: 2,
            rpm: 60,
            renewable: false,
        };
        w.write_all(format!("{}\n", serde_json::to_string(&inv_req).unwrap()).as_bytes())
            .await
            .unwrap();
        let inv_resp: IpcResponse =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert!(inv_resp.ok);
        let token_id = inv_resp.data.unwrap()["token_id"]
            .as_str()
            .unwrap()
            .to_string();

        // 3. Revoke
        let rev_req = IpcRequest::Revoke {
            token_id: token_id.clone(),
        };
        w.write_all(format!("{}\n", serde_json::to_string(&rev_req).unwrap()).as_bytes())
            .await
            .unwrap();
        let rev_resp: IpcResponse =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert!(rev_resp.ok);
        assert!(ctx.revocations.read().await.is_revoked(&token_id));

        server_handle.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
