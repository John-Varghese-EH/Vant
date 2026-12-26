pub mod ipc;

use clap::Parser;
use ipc::{default_ipc_endpoint, spawn_ipc_server, DaemonIpcContext};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{watch, RwLock};
use vant_core::{
    init_otel_tracing, spawn_prometheus_server, AccessPolicy, AuditLogger, MetricsRegistry,
    NodeIdentity, RevocationStore, SessionManager, SystemPolicy,
};
use vant_net::{serve_iroh_connections, IrohConfig, IrohTransport, RelayConfig};
use vant_proxy::{GatewayServer, GatewayState, HttpUpstreamClient};
use vant_runtime::{BackendConfig, BackendKind, BackendRegistry, RuntimeManager};

#[derive(Parser, Debug)]
#[command(name = "vantd", version, about = "Vant headless GPU sharing daemon")]
struct Args {
    /// Relay mode: default, disabled, or comma-separated custom relay URLs
    #[arg(long, default_value = "default")]
    relay: String,

    /// Enable LAN mDNS discovery
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    lan_discovery: bool,

    /// Localhost API gateway port (0 to disable)
    #[arg(long, default_value_t = 0)]
    gateway_port: u16,

    /// Per-request inference timeout in seconds
    #[arg(long, default_value_t = 300)]
    inference_timeout: u64,

    /// Allow cloud-routed Ollama tags even if OLLAMA_NO_CLOUD is unset
    #[arg(long, default_value_t = false)]
    allow_cloud_fallback: bool,

    /// Inference backend kind (ollama, vllm, sglang, llama-server, lm-studio, rpc-split)
    #[arg(long, default_value = "ollama")]
    backend: String,

    /// Inference backend port (defaults to backend standard port)
    #[arg(long)]
    backend_port: Option<u16>,

    /// Data directory for identity keys, revocations, and daemon status
    #[arg(long)]
    data_dir: Option<PathBuf>,

    /// Optional Unix socket / Named pipe path for local IPC
    #[arg(long)]
    ipc_socket: Option<PathBuf>,

    /// Optional NDJSON audit log file path
    #[arg(long)]
    audit_log: Option<PathBuf>,

    /// Optional OpenTelemetry OTLP gRPC endpoint
    #[arg(long)]
    otlp_endpoint: Option<String>,

    /// Optional Prometheus /metrics port bound strictly to 127.0.0.1 (0 to disable)
    #[arg(long, default_value_t = 0)]
    metrics_port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub pid: u32,
    pub endpoint_id: String,
    pub device_name: String,
    pub relay_mode: String,
    pub relay_urls: Vec<String>,
    pub direct_addrs: Vec<String>,
    pub gateway_port: u16,
    pub backend_url: String,
    pub started_at: String,
}

fn default_data_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".vant")
}

fn parse_relay_config(raw: &str, policy: &SystemPolicy) -> RelayConfig {
    let trimmed = raw.trim();
    let cli_disabled =
        trimmed.eq_ignore_ascii_case("disabled") || trimmed.eq_ignore_ascii_case("none");
    let cli_urls = if cli_disabled || trimmed.eq_ignore_ascii_case("default") || trimmed.is_empty()
    {
        None
    } else {
        Some(
            trimmed
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
        )
    };

    let (disabled, effective_urls) = policy.resolve_relays(cli_urls, cli_disabled);
    if disabled {
        RelayConfig::Disabled
    } else if let Some(urls) = effective_urls {
        RelayConfig::Custom(urls)
    } else {
        RelayConfig::Default
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args = Args::parse();

    let _otel_provider = init_otel_tracing(args.otlp_endpoint.as_deref());
    let policy = SystemPolicy::load_default();
    let effective_allow_cloud = if policy.block_cloud_fallback {
        log::warn!("[Policy] Enterprise MDM policy enforced block_cloud_fallback=true");
        false
    } else {
        args.allow_cloud_fallback
    };

    let data_dir = args.data_dir.unwrap_or_else(default_data_dir);
    std::fs::create_dir_all(&data_dir)?;

    let audit = Arc::new(match args.audit_log {
        Some(ref p) => AuditLogger::open(p)?,
        None => AuditLogger::disabled(),
    });
    let metrics = Arc::new(MetricsRegistry::new());
    if args.metrics_port > 0 {
        spawn_prometheus_server(args.metrics_port, metrics.clone()).await?;
        log::info!(
            "Prometheus /metrics bound strictly to 127.0.0.1:{}",
            args.metrics_port
        );
    }

    let identity = Arc::new(NodeIdentity::load_or_create(Some(&data_dir))?);
    let backend_kind = BackendKind::from_name(&args.backend);
    let backend_cfg = BackendConfig::new(backend_kind, "127.0.0.1", args.backend_port);
    let runtime = RuntimeManager::new(backend_cfg.clone());

    if let Ok(health) = runtime.probe().await {
        log::info!(
            "Backend {} reachable ({} model(s) discovered)",
            backend_cfg.base_url(),
            health.models.len()
        );
    } else {
        log::warn!(
            "Backend {} not currently reachable; daemon will still accept tunnel connections",
            backend_cfg.base_url()
        );
    }

    let relay_cfg = parse_relay_config(&args.relay, &policy);
    let iroh_cfg = IrohConfig {
        relay: relay_cfg.clone(),
        lan_discovery: args.lan_discovery,
        keep_alive_secs: 15,
        max_idle_secs: 60,
    };

    let transport = IrohTransport::bind(&identity, iroh_cfg).await?;
    if !matches!(relay_cfg, RelayConfig::Disabled) {
        transport.wait_online(Duration::from_secs(3)).await;
    }

    let addr = transport.endpoint_addr();
    let relay_urls: Vec<String> = addr.relay_urls().map(|u| u.to_string()).collect();
    let direct_addrs: Vec<String> = addr.ip_addrs().map(|a| a.to_string()).collect();
    println!("Vant Daemon (vantd) listening");
    println!("  EndpointId: {}", transport.endpoint_id());
    println!("  Relay Mode: {:?}", relay_cfg);
    println!("  LAN mDNS:   {}", args.lan_discovery);

    let revocations_path = data_dir.join("revoked_tokens.json");
    let revocations = Arc::new(RwLock::new(RevocationStore::load_or_create(
        &revocations_path,
    )?));
    let sessions = Arc::new(SessionManager::new());
    let backends = Arc::new(BackendRegistry::default_local());

    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let ipc_path = args
        .ipc_socket
        .unwrap_or_else(|| default_ipc_endpoint(&data_dir));
    let ipc_ctx = Arc::new(DaemonIpcContext {
        data_dir: data_dir.clone(),
        identity: identity.clone(),
        endpoint_id: transport.endpoint_id().to_string(),
        relay_urls: relay_urls.clone(),
        direct_addrs: direct_addrs.clone(),
        revocations: revocations.clone(),
        sessions: sessions.clone(),
        backends: backends.clone(),
        audit: audit.clone(),
        policy: policy.clone(),
        shutdown_tx,
    });
    let ipc_handle = spawn_ipc_server(ipc_path.clone(), ipc_ctx).await?;
    log::info!("vantd local IPC listening at {}", ipc_path.display());

    let mut gateway = GatewayServer::new();
    let mut active_gateway_port = 0u16;
    if args.gateway_port > 0 {
        let local_api_key = vant_proxy::security::load_or_create_local_api_key(Some(&data_dir))?;
        let timeout = Duration::from_secs(args.inference_timeout);
        let gw_state = Arc::new(GatewayState {
            policy: AccessPolicy::default(),
            listen_port: args.gateway_port,
            local_api_key,
            inference_timeout: timeout,
            keepalive_interval: Duration::from_secs(15),
            upstream: Arc::new(HttpUpstreamClient::new(backend_cfg.base_url(), timeout)),
        });
        active_gateway_port = gateway.start(args.gateway_port, gw_state).await?;
        log::info!(
            "vantd hardened localhost gateway active on 127.0.0.1:{} (allow_cloud_fallback={})",
            active_gateway_port,
            effective_allow_cloud
        );
    }

    let status = DaemonStatus {
        pid: std::process::id(),
        endpoint_id: transport.endpoint_id().to_string(),
        device_name: NodeIdentity::device_name(),
        relay_mode: format!("{:?}", relay_cfg),
        relay_urls,
        direct_addrs,
        gateway_port: active_gateway_port,
        backend_url: backend_cfg.base_url(),
        started_at: chrono::Utc::now().to_rfc3339(),
    };
    let status_path = data_dir.join("vantd.status.json");
    std::fs::write(&status_path, serde_json::to_string_pretty(&status)?)?;

    let accept_task = tokio::spawn(serve_iroh_connections(
        transport.endpoint().clone(),
        identity.clone(),
        revocations.clone(),
        sessions.clone(),
    ));

    let rev_sync_path = revocations_path.clone();
    let rev_sync_store = revocations.clone();
    let rev_sync_sessions = sessions.clone();
    let sync_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(2));
        loop {
            interval.tick().await;
            if let Ok(disk_store) = RevocationStore::load_or_create(&rev_sync_path) {
                let ids = disk_store.list();
                let mut guard = rev_sync_store.write().await;
                for id in ids {
                    if !guard.is_revoked(&id) {
                        let _ = guard.revoke(&id);
                        rev_sync_sessions.revoke_token(&id);
                    }
                }
            }
        }
    });

    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = shutdown_rx.changed() => {}
    }

    log::info!("Shutting down vantd...");
    ipc_handle.abort();
    sync_task.abort();
    accept_task.abort();
    gateway.stop();
    transport.close().await;
    let _ = std::fs::remove_file(&status_path);
    #[cfg(unix)]
    let _ = std::fs::remove_file(&ipc_path);
    Ok(())
}
