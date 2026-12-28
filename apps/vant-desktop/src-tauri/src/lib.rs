use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use image::{ImageBuffer, Luma};
use qrcode::QrCode;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use sysinfo::System;
use tauri::{
    menu::{MenuBuilder, MenuItemBuilder},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Emitter, Manager,
};
use vant_core::{IpcRequest, IpcResponse, NodeIdentity, SystemPolicy};
use vant_runtime::BackendRegistry;

static ACTIVE_INVITE_URL: OnceLock<Mutex<Option<String>>> = OnceLock::new();
static ACTIVE_CONNECTION: OnceLock<Mutex<serde_json::Value>> = OnceLock::new();
static CHAT_ABORT_FLAG: OnceLock<Mutex<bool>> = OnceLock::new();
static MODEL_ALIASES: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
type DiscoveredPeersList = std::sync::Arc<Mutex<Vec<vant_net::DiscoveredPeer>>>;
static DISCOVERED_PEERS: OnceLock<Mutex<Option<DiscoveredPeersList>>> = OnceLock::new();
static MDNS_DAEMON: OnceLock<Mutex<Option<vant_net::MdnsDiscovery>>> = OnceLock::new();

fn active_invite_store() -> &'static Mutex<Option<String>> {
    ACTIVE_INVITE_URL.get_or_init(|| Mutex::new(None))
}

fn active_connection_store() -> &'static Mutex<serde_json::Value> {
    ACTIVE_CONNECTION.get_or_init(|| {
        Mutex::new(serde_json::json!({
            "connected": false,
            "host_addr": null,
            "host_name": null,
            "peer_id": null,
            "latency_ms": null,
            "transport": "iroh_quic"
        }))
    })
}

fn chat_abort_store() -> &'static Mutex<bool> {
    CHAT_ABORT_FLAG.get_or_init(|| Mutex::new(false))
}

fn model_alias_store() -> &'static Mutex<HashMap<String, String>> {
    MODEL_ALIASES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn default_config_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        return PathBuf::from(xdg).join("vant");
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".config").join("vant")
}

fn default_ipc_endpoint() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(r"\\.\pipe\vantd")
    } else if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        PathBuf::from(runtime_dir).join("vantd.sock")
    } else {
        default_config_dir().join("vantd.sock")
    }
}

#[cfg(unix)]
async fn send_ipc(req: &IpcRequest) -> Result<IpcResponse, String> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixStream;

    let path = default_ipc_endpoint();
    let stream = UnixStream::connect(&path)
        .await
        .map_err(|e| format!("vantd IPC unavailable at {}: {}", path.display(), e))?;
    let (reader, mut writer) = stream.into_split();
    let mut line = serde_json::to_string(req).map_err(|e| e.to_string())?;
    line.push('\n');
    writer
        .write_all(line.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    let mut buf_reader = BufReader::new(reader);
    let mut resp_line = String::new();
    buf_reader
        .read_line(&mut resp_line)
        .await
        .map_err(|e| e.to_string())?;
    serde_json::from_str::<IpcResponse>(&resp_line).map_err(|e| e.to_string())
}

#[cfg(not(unix))]
async fn send_ipc(_req: &IpcRequest) -> Result<IpcResponse, String> {
    Err("Named pipe IPC client requires Windows build".to_string())
}

#[derive(Serialize)]
struct DaemonSnapshot {
    running: bool,
    status: Option<serde_json::Value>,
    backends: Option<serde_json::Value>,
    error: Option<String>,
}

#[tauri::command]
async fn daemon_snapshot() -> DaemonSnapshot {
    match send_ipc(&IpcRequest::Status).await {
        Ok(resp) if resp.ok => {
            let backends = send_ipc(&IpcRequest::Backends).await.ok().and_then(|r| {
                if r.ok {
                    r.data
                } else {
                    None
                }
            });
            DaemonSnapshot {
                running: true,
                status: resp.data,
                backends,
                error: None,
            }
        }
        Ok(resp) => DaemonSnapshot {
            running: false,
            status: None,
            backends: None,
            error: resp.error,
        },
        Err(e) => DaemonSnapshot {
            running: false,
            status: None,
            backends: None,
            error: Some(e),
        },
    }
}

#[tauri::command]
async fn start_local_daemon() -> Result<String, String> {
    if matches!(send_ipc(&IpcRequest::Status).await, Ok(r) if r.ok) {
        return Ok("vantd is already running".to_string());
    }

    if let Some(daemon_bin) = find_companion_binary("vantd") {
        tokio::process::Command::new(&daemon_bin)
            .args(["--backend", "auto"])
            .spawn()
            .map_err(|e| format!("Failed to start '{}': {}", daemon_bin.display(), e))?;
    } else if let Some(manifest) = find_workspace_manifest() {
        tokio::process::Command::new("cargo")
            .args([
                "run",
                "--manifest-path",
                &manifest.to_string_lossy(),
                "-p",
                "vant-daemon",
                "--",
                "--backend",
                "auto",
            ])
            .spawn()
            .map_err(|e| format!("Failed to launch vantd via cargo: {}", e))?;
    } else {
        return Err("Could not locate 'vantd' binary in PATH or workspace target/".to_string());
    }

    for _ in 0..25 {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        if matches!(send_ipc(&IpcRequest::Status).await, Ok(r) if r.ok) {
            return Ok("Started local vantd daemon".to_string());
        }
    }
    Ok("Launched local vantd daemon".to_string())
}

#[tauri::command]
async fn daemon_issue_invite(
    models: Vec<String>,
    ttl_secs: u64,
    max_concurrent: u32,
    rpm: u32,
    renewable: bool,
) -> Result<serde_json::Value, String> {
    let resp = send_ipc(&IpcRequest::Invite {
        models,
        ttl_secs,
        max_concurrent,
        rpm,
        renewable,
    })
    .await?;
    if resp.ok {
        Ok(resp.data.unwrap_or_default())
    } else {
        Err(resp.error.unwrap_or_else(|| "invite failed".to_string()))
    }
}

#[tauri::command]
async fn daemon_revoke_token(token_id: String) -> Result<serde_json::Value, String> {
    let resp = send_ipc(&IpcRequest::Revoke { token_id }).await?;
    if resp.ok {
        Ok(resp.data.unwrap_or_default())
    } else {
        Err(resp.error.unwrap_or_else(|| "revoke failed".to_string()))
    }
}

#[tauri::command]
async fn daemon_pool_list(pool: String) -> Result<serde_json::Value, String> {
    let resp = send_ipc(&IpcRequest::PoolList { pool }).await?;
    if resp.ok {
        Ok(resp.data.unwrap_or_default())
    } else {
        Err(resp.error.unwrap_or_else(|| "pool list failed".to_string()))
    }
}

#[tauri::command]
async fn daemon_pool_set_state(
    pool: String,
    peer_id: String,
    state: vant_core::PeerState,
) -> Result<serde_json::Value, String> {
    let resp = send_ipc(&IpcRequest::PoolSetState {
        pool,
        peer_id,
        state,
    })
    .await?;
    if resp.ok {
        Ok(resp.data.unwrap_or_default())
    } else {
        Err(resp
            .error
            .unwrap_or_else(|| "pool set state failed".to_string()))
    }
}

#[derive(Serialize)]
struct SecurityAuditSnapshot {
    local_proxy_url: String,
    local_api_key: Option<String>,
    ollama_no_cloud: bool,
    policy: SystemPolicy,
    audit_events: Vec<serde_json::Value>,
}

#[tauri::command]
async fn get_security_and_audit() -> Result<SecurityAuditSnapshot, String> {
    let key_path = default_config_dir().join("local_api_key");
    let local_api_key = std::fs::read_to_string(&key_path)
        .ok()
        .map(|s| s.trim().to_string());
    let ollama_no_cloud = std::env::var("OLLAMA_NO_CLOUD")
        .map(|v| v == "1")
        .unwrap_or(false);
    let policy = SystemPolicy::load_default();

    let audit_path = default_config_dir().join("audit.ndjson");
    let mut audit_events = Vec::new();
    if let Ok(raw) = std::fs::read_to_string(&audit_path) {
        for line in raw.lines().rev().take(40) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(line) {
                audit_events.push(val);
            }
        }
    }

    Ok(SecurityAuditSnapshot {
        local_proxy_url: "http://127.0.0.1:11434".to_string(),
        local_api_key,
        ollama_no_cloud,
        policy,
        audit_events,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum EnvActionMode {
    DryRun,
    Apply,
    Restore,
}

#[tauri::command]
async fn run_vant_env(
    target: String,
    mode: EnvActionMode,
    port: u16,
    model: String,
) -> Result<String, String> {
    let vant_bin = find_companion_binary("vant").unwrap_or_else(|| PathBuf::from("vant"));
    let mut cmd = tokio::process::Command::new(&vant_bin);
    match mode {
        EnvActionMode::DryRun => {
            cmd.args([
                "env",
                &target,
                "--port",
                &port.to_string(),
                "--model",
                &model,
                "--dry-run",
            ]);
        }
        EnvActionMode::Apply => {
            cmd.args([
                "env",
                &target,
                "--port",
                &port.to_string(),
                "--model",
                &model,
                "--apply",
            ]);
        }
        EnvActionMode::Restore => {
            cmd.args(["env", "restore", &target]);
        }
    }

    let out = cmd
        .output()
        .await
        .map_err(|e| format!("Failed to invoke '{}': {}", vant_bin.display(), e))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).to_string())
    }
}

#[tauri::command]
async fn connect_via_invite(ticket: String) -> Result<String, String> {
    let trimmed = ticket.trim();
    let extracted = if let Some(pos) = trimmed.find("#ticket=") {
        url::form_urlencoded::parse(&trimmed.as_bytes()[pos + 1..])
            .find(|(k, _)| k == "ticket")
            .map(|(_, v)| v.into_owned())
            .unwrap_or_else(|| trimmed[pos + 8..].to_string())
    } else {
        trimmed.to_string()
    };
    let vant_bin = find_companion_binary("vant").unwrap_or_else(|| PathBuf::from("vant"));
    let out = tokio::process::Command::new(&vant_bin)
        .args(["connect", &extracted])
        .output()
        .await
        .map_err(|e| format!("Failed to invoke '{}': {}", vant_bin.display(), e))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).to_string())
    }
}

#[tauri::command]
async fn generate_invite_qr(invite: String) -> Result<String, String> {
    let png = tokio::task::spawn_blocking(move || render_qr_png(&invite))
        .await
        .map_err(|e| e.to_string())??;
    Ok(format!("data:image/png;base64,{}", BASE64.encode(png)))
}

// Legacy v1 UI compatibility commands bridged to Vant v2 architecture (iroh + vantd IPC).

#[tauri::command]
async fn get_identity_info() -> Result<serde_json::Value, String> {
    if let Ok(resp) = send_ipc(&IpcRequest::Status).await {
        if resp.ok {
            if let Some(data) = resp.data {
                let peer_id = data
                    .get("endpoint_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_string();
                return Ok(serde_json::json!({
                    "peer_id": peer_id,
                    "public_key_hex": peer_id,
                    "device_name": System::host_name().unwrap_or_else(|| "vant-node".to_string())
                }));
            }
        }
    }
    let id =
        NodeIdentity::load_or_create(Some(&default_config_dir())).map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "peer_id": id.peer_id(),
        "public_key_hex": id.peer_id(),
        "device_name": System::host_name().unwrap_or_else(|| "vant-node".to_string())
    }))
}

#[tauri::command]
async fn get_settings() -> Result<serde_json::Value, String> {
    let path = default_config_dir().join("settings.json");
    if path.exists() {
        let raw = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
            return Ok(val);
        }
    }
    Ok(serde_json::json!({
        "port": 8384,
        "api_proxy_port": 11434,
        "device_name": "vant-node",
        "auto_start": false,
        "cloudflare_token": null,
        "cloudflare_tunnel_url": null,
        "max_concurrent_requests": 4,
        "default_temperature": 0.7,
        "default_system_prompt": null,
        "allow_uncensored_mode": false
    }))
}

#[tauri::command]
async fn save_settings(settings: serde_json::Value) -> Result<(), String> {
    let dir = default_config_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("settings.json"), json).map_err(|e| e.to_string())
}

#[tauri::command]
async fn is_hosting() -> Result<bool, String> {
    Ok(matches!(send_ipc(&IpcRequest::Status).await, Ok(r) if r.ok))
}

#[tauri::command]
async fn start_hosting() -> Result<serde_json::Value, String> {
    if !is_hosting().await.unwrap_or(false) {
        let _ = start_local_daemon().await?;
    }
    let snap = daemon_snapshot().await;
    Ok(serde_json::json!({ "hosting": snap.running, "status": snap.status }))
}

#[tauri::command]
async fn stop_hosting() -> Result<(), String> {
    let _ = send_ipc(&IpcRequest::Shutdown).await;
    if let Ok(mut guard) = active_invite_store().lock() {
        *guard = None;
    }
    Ok(())
}

#[tauri::command]
async fn start_quick_tunnel(app: tauri::AppHandle) -> Result<String, String> {
    if !is_hosting().await.unwrap_or(false) {
        let _ = start_local_daemon().await?;
    }
    let resp = send_ipc(&IpcRequest::Invite {
        models: Vec::new(),
        ttl_secs: 14400,
        max_concurrent: 4,
        rpm: 60,
        renewable: true,
    })
    .await?;
    let invite = resp
        .data
        .and_then(|d| {
            d.get("invite")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        })
        .ok_or_else(|| "vantd did not return an invite ticket".to_string())?;
    if let Ok(mut guard) = active_invite_store().lock() {
        *guard = Some(invite.clone());
    }
    let _ = app.emit("tunnel-url-ready", &invite);
    Ok(invite)
}

#[tauri::command]
async fn stop_quick_tunnel(app: tauri::AppHandle) -> Result<(), String> {
    if let Ok(mut guard) = active_invite_store().lock() {
        *guard = None;
    }
    let _ = app.emit("tunnel-stopped", ());
    Ok(())
}

#[tauri::command]
async fn get_active_tunnel_url() -> Result<Option<String>, String> {
    Ok(active_invite_store().lock().ok().and_then(|g| g.clone()))
}

#[tauri::command]
async fn get_tunnel_qr_data_url(url: String) -> Result<String, String> {
    generate_invite_qr(url).await
}

#[tauri::command]
async fn get_local_ip() -> Result<String, String> {
    if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("1.1.1.1:80").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                return Ok(addr.ip().to_string());
            }
        }
    }
    Ok("127.0.0.1".to_string())
}

#[tauri::command]
async fn get_ollama_status() -> Result<serde_json::Value, String> {
    let reg = BackendRegistry::default_local();
    let list = reg.refresh_all().await;
    let ollama = list.iter().find(|b| b.name == "ollama");
    let models: Vec<serde_json::Value> = list
        .iter()
        .flat_map(|b| {
            b.models.iter().map(|m| {
                serde_json::json!({
                    "name": m,
                    "size": 0,
                    "modified_at": ""
                })
            })
        })
        .collect();
    Ok(serde_json::json!({
        "installed": true,
        "running": ollama.map(|o| o.reachable).unwrap_or(false) || !models.is_empty(),
        "models": models
    }))
}

#[tauri::command]
async fn start_ollama() -> Result<(), String> {
    tokio::process::Command::new("ollama")
        .arg("serve")
        .spawn()
        .map_err(|e| format!("Failed to start ollama: {}", e))?;
    Ok(())
}

#[tauri::command]
async fn get_available_models() -> Result<Vec<serde_json::Value>, String> {
    let reg = BackendRegistry::default_local();
    let list = reg.refresh_all().await;
    Ok(list
        .into_iter()
        .flat_map(|b| {
            b.models.into_iter().map(|m| {
                serde_json::json!({
                    "name": m,
                    "size": 0,
                    "modified_at": ""
                })
            })
        })
        .collect())
}

#[tauri::command]
async fn get_remote_models() -> Result<Vec<serde_json::Value>, String> {
    get_available_models().await
}

#[tauri::command]
async fn pull_model(model: String) -> Result<String, String> {
    let out = tokio::process::Command::new("ollama")
        .args(["pull", &model])
        .output()
        .await
        .map_err(|e| format!("Failed to run ollama pull: {}", e))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).to_string())
    }
}

#[tauri::command]
async fn get_host_sys_stats() -> Result<serde_json::Value, String> {
    let mut sys = System::new_all();
    sys.refresh_all();
    let cpu_usage = sys.global_cpu_usage();
    let cpu_brand = sys
        .cpus()
        .first()
        .map(|c| c.brand().to_string())
        .unwrap_or_else(|| "CPU".to_string());
    let total_mem_mb = sys.total_memory() / (1024 * 1024);
    let used_mem_mb = sys.used_memory() / (1024 * 1024);
    let total_swap_mb = sys.total_swap() / (1024 * 1024);
    let used_swap_mb = sys.used_swap() / (1024 * 1024);

    Ok(serde_json::json!({
        "cpu_usage_percent": cpu_usage,
        "cpu_brand": cpu_brand,
        "cpu_cores": sys.cpus().len(),
        "total_memory_mb": total_mem_mb,
        "used_memory_mb": used_mem_mb,
        "total_swap_mb": total_swap_mb,
        "used_swap_mb": used_swap_mb,
        "uptime_seconds": System::uptime(),
        "os_name": System::name().unwrap_or_else(|| "Linux".to_string()),
        "host_name": System::host_name().unwrap_or_else(|| "vant-node".to_string()),
        "gpu_name": serde_json::Value::Null,
        "gpu_vram_total_mb": serde_json::Value::Null,
        "gpu_vram_used_mb": serde_json::Value::Null,
        "gpu_temp_celsius": serde_json::Value::Null,
        "gpu_utilization_percent": serde_json::Value::Null,
        "accelerators": [],
        "is_remote": false
    }))
}

#[tauri::command]
async fn detect_gpu_hardware() -> Result<serde_json::Value, String> {
    if let Ok(out) = tokio::process::Command::new("nvidia-smi")
        .args([
            "--query-gpu=name,memory.total,driver_version",
            "--format=csv,noheader,nounits",
        ])
        .output()
        .await
    {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            if let Some(first_line) = text.lines().next() {
                let parts: Vec<&str> = first_line.split(',').map(|s| s.trim()).collect();
                if parts.len() >= 2 {
                    let name = parts[0].to_string();
                    let vram_mb = parts[1].parse::<u64>().unwrap_or(0);
                    let driver = parts.get(2).map(|s| s.to_string());
                    return Ok(serde_json::json!({
                        "vendor": "nvidia",
                        "name": name,
                        "vram_mb": vram_mb,
                        "driver_version": driver,
                        "cuda_version": serde_json::Value::Null,
                        "nvidia_docker": false
                    }));
                }
            }
        }
    }
    Ok(serde_json::json!({
        "vendor": "none",
        "name": "CPU / Integrated",
        "vram_mb": 0,
        "driver_version": serde_json::Value::Null,
        "cuda_version": serde_json::Value::Null,
        "nvidia_docker": false
    }))
}

#[tauri::command]
async fn get_api_proxy_status() -> Result<serde_json::Value, String> {
    let reachable = tokio::time::timeout(
        std::time::Duration::from_millis(250),
        tokio::net::TcpStream::connect("127.0.0.1:11434"),
    )
    .await
    .map(|r| r.is_ok())
    .unwrap_or(false);
    Ok(serde_json::json!({
        "running": reachable,
        "port": 11434,
        "endpoint": "http://127.0.0.1:11434"
    }))
}

#[tauri::command]
async fn start_api_proxy() -> Result<serde_json::Value, String> {
    start_hosting().await?;
    get_api_proxy_status().await
}

#[tauri::command]
async fn stop_api_proxy() -> Result<(), String> {
    Ok(())
}

#[tauri::command]
async fn connect_to_url(url: String) -> Result<String, String> {
    let out = connect_via_invite(url.clone()).await?;
    if let Ok(mut guard) = active_connection_store().lock() {
        *guard = serde_json::json!({
            "connected": true,
            "host_addr": url,
            "host_name": "iroh-peer",
            "peer_id": null,
            "latency_ms": 1,
            "transport": "iroh_quic"
        });
    }
    Ok(out)
}

#[tauri::command]
async fn connect_to_host(addr: String) -> Result<String, String> {
    connect_to_url(addr).await
}

#[tauri::command]
async fn disconnect_from_host() -> Result<(), String> {
    if let Ok(mut guard) = active_connection_store().lock() {
        *guard = serde_json::json!({
            "connected": false,
            "host_addr": null,
            "host_name": null,
            "peer_id": null,
            "latency_ms": null,
            "transport": "iroh_quic"
        });
    }
    Ok(())
}

#[tauri::command]
async fn get_connection_status() -> Result<serde_json::Value, String> {
    Ok(active_connection_store()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_else(|_| serde_json::json!({ "connected": false })))
}

#[tauri::command]
async fn send_chat_message(
    model: String,
    messages: Vec<serde_json::Value>,
    temperature: Option<f64>,
) -> Result<serde_json::Value, String> {
    if let Ok(mut flag) = chat_abort_store().lock() {
        *flag = false;
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|e| e.to_string())?;
    let body = serde_json::json!({
        "model": model,
        "messages": messages,
        "stream": false,
        "options": {
            "temperature": temperature.unwrap_or(0.7)
        }
    });
    let res = client
        .post("http://127.0.0.1:11434/api/chat")
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Chat request failed: {}", e))?;
    let json: serde_json::Value = res.json().await.map_err(|e| e.to_string())?;
    Ok(json)
}

#[tauri::command]
async fn stop_chat_generation() -> Result<(), String> {
    if let Ok(mut flag) = chat_abort_store().lock() {
        *flag = true;
    }
    Ok(())
}

#[tauri::command]
async fn generate_image_prompt(_prompt: String) -> Result<serde_json::Value, String> {
    Err("Image generation backend is not configured".to_string())
}

#[tauri::command]
async fn generate_pairing_code() -> Result<serde_json::Value, String> {
    let invite = start_quick_tunnel_headless().await?;
    Ok(serde_json::json!({ "code": invite }))
}

async fn start_quick_tunnel_headless() -> Result<String, String> {
    let resp = send_ipc(&IpcRequest::Invite {
        models: Vec::new(),
        ttl_secs: 14400,
        max_concurrent: 4,
        rpm: 60,
        renewable: true,
    })
    .await?;
    resp.data
        .and_then(|d| {
            d.get("invite")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        })
        .ok_or_else(|| "vantd unavailable".to_string())
}

#[tauri::command]
async fn generate_pairing_link() -> Result<String, String> {
    start_quick_tunnel_headless().await
}

#[tauri::command]
async fn initiate_pairing() -> Result<serde_json::Value, String> {
    Ok(serde_json::json!({ "status": "ready" }))
}

#[tauri::command]
async fn confirm_pairing() -> Result<(), String> {
    Ok(())
}

#[tauri::command]
async fn submit_pairing_code(code: String) -> Result<String, String> {
    connect_to_url(code).await
}

#[tauri::command]
async fn get_pairing_state() -> Result<serde_json::Value, String> {
    Ok(serde_json::json!({ "state": "idle" }))
}

#[tauri::command]
async fn get_paired_devices() -> Result<Vec<serde_json::Value>, String> {
    Ok(Vec::new())
}

#[tauri::command]
async fn revoke_device(token_id: String) -> Result<serde_json::Value, String> {
    daemon_revoke_token(token_id).await
}

#[tauri::command]
async fn remove_device(token_id: String) -> Result<serde_json::Value, String> {
    daemon_revoke_token(token_id).await
}

#[tauri::command]
async fn rename_device(_id: String, _name: String) -> Result<(), String> {
    Ok(())
}

#[tauri::command]
async fn update_peer_role(_id: String, _role: String) -> Result<(), String> {
    Ok(())
}

#[tauri::command]
async fn generate_peer_api_token() -> Result<serde_json::Value, String> {
    daemon_issue_invite(Vec::new(), 14400, 4, 60, true).await
}

#[tauri::command]
async fn get_active_sessions() -> Result<Vec<serde_json::Value>, String> {
    Ok(Vec::new())
}

#[tauri::command]
async fn kill_session(token_id: String) -> Result<serde_json::Value, String> {
    daemon_revoke_token(token_id).await
}

#[tauri::command]
async fn kill_all_sessions() -> Result<(), String> {
    Ok(())
}

#[tauri::command]
async fn start_discovery() -> Result<(), String> {
    let mdns = vant_net::MdnsDiscovery::new().map_err(|e| e.to_string())?;
    let peers = mdns.browse().map_err(|e| e.to_string())?;
    if let Ok(mut guard) = DISCOVERED_PEERS.get_or_init(|| Mutex::new(None)).lock() {
        *guard = Some(peers);
    }
    if let Ok(mut daemon_guard) = MDNS_DAEMON.get_or_init(|| Mutex::new(None)).lock() {
        *daemon_guard = Some(mdns);
    }
    Ok(())
}

#[tauri::command]
async fn stop_discovery() -> Result<(), String> {
    if let Ok(mut guard) = DISCOVERED_PEERS.get_or_init(|| Mutex::new(None)).lock() {
        *guard = None;
    }
    if let Ok(mut daemon_guard) = MDNS_DAEMON.get_or_init(|| Mutex::new(None)).lock() {
        *daemon_guard = None;
    }
    Ok(())
}

#[tauri::command]
async fn get_discovered_peers() -> Result<Vec<serde_json::Value>, String> {
    let peers_arc = DISCOVERED_PEERS
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .and_then(|g| g.clone());
    if let Some(arc) = peers_arc {
        if let Ok(list) = arc.lock() {
            return Ok(list
                .iter()
                .map(|p| {
                    serde_json::json!({
                        "peer_id": p.peer_id,
                        "device_name": p.device_name,
                        "address": p.address,
                        "port": p.port,
                    })
                })
                .collect());
        }
    }
    Ok(Vec::new())
}

#[tauri::command]
async fn vant_list_integrations() -> Result<Vec<serde_json::Value>, String> {
    Ok(vec![
        serde_json::json!({ "id": "claude", "display_name": "Claude Code", "installed": true }),
        serde_json::json!({ "id": "codex", "display_name": "Codex CLI", "installed": true }),
        serde_json::json!({ "id": "cursor", "display_name": "Cursor", "installed": true }),
        serde_json::json!({ "id": "opencode", "display_name": "OpenCode", "installed": true }),
    ])
}

#[tauri::command]
async fn vant_launch_integration(id: String, model: String) -> Result<String, String> {
    run_vant_env(id, EnvActionMode::Apply, 11434, model).await
}

#[tauri::command]
async fn vant_restore_integrations(id: Option<String>) -> Result<String, String> {
    let target = id.unwrap_or_else(|| "claude".to_string());
    run_vant_env(target, EnvActionMode::Restore, 11434, String::new()).await
}

#[tauri::command]
async fn vant_list_active_backups() -> Result<Vec<String>, String> {
    let backup_dir = default_config_dir().join("backups");
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&backup_dir) {
        for entry in entries.flatten() {
            out.push(entry.file_name().to_string_lossy().to_string());
        }
    }
    Ok(out)
}

#[tauri::command]
async fn vant_set_model_alias(alias: String, target: String) -> Result<(), String> {
    if let Ok(mut map) = model_alias_store().lock() {
        map.insert(alias, target);
    }
    Ok(())
}

#[tauri::command]
async fn vant_remove_model_alias(alias: String) -> Result<(), String> {
    if let Ok(mut map) = model_alias_store().lock() {
        map.remove(&alias);
    }
    Ok(())
}

#[tauri::command]
async fn swap_model(_model: String) -> Result<(), String> {
    Ok(())
}

#[tauri::command]
async fn get_docker_status() -> Result<serde_json::Value, String> {
    Ok(serde_json::json!({ "installed": false, "running": false }))
}

#[tauri::command]
async fn list_recipes() -> Result<Vec<serde_json::Value>, String> {
    Ok(Vec::new())
}

#[tauri::command]
async fn get_service_states() -> Result<Vec<serde_json::Value>, String> {
    Ok(Vec::new())
}

#[tauri::command]
async fn install_and_run_service(_id: String) -> Result<String, String> {
    Err("Container recipe runner is not enabled in headless mode".to_string())
}

#[tauri::command]
async fn stop_service(_id: String) -> Result<(), String> {
    Ok(())
}

#[tauri::command]
async fn check_service_health(_id: String) -> Result<bool, String> {
    Ok(false)
}

#[tauri::command]
async fn refresh_service_status() -> Result<(), String> {
    Ok(())
}

#[tauri::command]
async fn get_service_logs(_id: String) -> Result<Vec<String>, String> {
    Ok(Vec::new())
}

#[tauri::command]
async fn ensure_service_tunnel_port(_port: u16) -> Result<(), String> {
    Ok(())
}

#[tauri::command]
async fn prima_detect_environment() -> Result<serde_json::Value, String> {
    let local_ip = get_local_ip()
        .await
        .unwrap_or_else(|_| "127.0.0.1".to_string());
    Ok(serde_json::json!({
        "os": std::env::consts::OS,
        "native_supported": true,
        "llama_server_path": serde_json::Value::Null,
        "llama_cli_path": serde_json::Value::Null,
        "has_cuda": false,
        "has_docker": false,
        "has_build_tools": false,
        "head_running": false,
        "server_healthy": false,
        "loaded_models": [],
        "local_ip": local_ip
    }))
}

#[tauri::command]
async fn prima_generate_cluster_plan() -> Result<serde_json::Value, String> {
    let local_ip = get_local_ip()
        .await
        .unwrap_or_else(|_| "127.0.0.1".to_string());
    Ok(serde_json::json!({
        "world_size": 1,
        "master_ip": local_ip,
        "api_endpoint": format!("http://{}:8080/v1", local_ip),
        "commands": [],
        "install_script": ""
    }))
}

#[tauri::command]
async fn prima_start_head() -> Result<(), String> {
    Err("Use 'vant serve --split-workers' for distributed split-compute".to_string())
}

#[tauri::command]
async fn prima_stop_head() -> Result<(), String> {
    Ok(())
}

#[tauri::command]
async fn prima_get_logs() -> Result<Vec<String>, String> {
    Ok(Vec::new())
}

#[tauri::command]
async fn open_external_url(url: String) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(&url).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(&url).spawn();
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", &url])
        .spawn();
    Ok(())
}

#[tauri::command]
async fn set_window_accent(_accent: String) -> Result<(), String> {
    Ok(())
}

fn render_qr_png(content: &str) -> Result<Vec<u8>, String> {
    let code = QrCode::new(content.as_bytes()).map_err(|e| e.to_string())?;
    let modules = code.to_colors();
    let width = code.width();
    let scale = 6u32;
    let margin = 2u32;
    let img_size = (width as u32 + margin * 2) * scale;
    let mut img: ImageBuffer<Luma<u8>, Vec<u8>> =
        ImageBuffer::from_pixel(img_size, img_size, Luma([255u8]));

    for y in 0..width {
        for x in 0..width {
            if modules[y * width + x] == qrcode::Color::Dark {
                let px = (x as u32 + margin) * scale;
                let py = (y as u32 + margin) * scale;
                for dy in 0..scale {
                    for dx in 0..scale {
                        img.put_pixel(px + dx, py + dy, Luma([15u8]));
                    }
                }
            }
        }
    }

    let mut buf = Cursor::new(Vec::new());
    image::DynamicImage::ImageLuma8(img)
        .write_to(&mut buf, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(buf.into_inner())
}

fn find_workspace_manifest() -> Option<PathBuf> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for ancestor in manifest_dir.ancestors() {
        let candidate = ancestor.join("Cargo.toml");
        if candidate.is_file() {
            if let Ok(raw) = std::fs::read_to_string(&candidate) {
                if raw.contains("[workspace]") {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn find_companion_binary(name: &str) -> Option<PathBuf> {
    let exe_name = if cfg!(windows) {
        format!("{}.exe", name)
    } else {
        name.to_string()
    };
    let curr = std::env::current_exe().ok();

    if let Some(ref curr_exe) = curr {
        if let Some(dir) = curr_exe.parent() {
            let sibling = dir.join(&exe_name);
            if sibling.is_file() && Some(&sibling) != curr.as_ref() {
                return Some(sibling);
            }
        }
    }

    if let Some(manifest) = find_workspace_manifest() {
        if let Some(root) = manifest.parent() {
            for profile in ["release", "debug"] {
                let candidate = root.join("target").join(profile).join(&exe_name);
                if candidate.is_file() && Some(&candidate) != curr.as_ref() {
                    return Some(candidate);
                }
            }
        }
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(&exe_name);
            if candidate.is_file() && Some(&candidate) != curr.as_ref() {
                return Some(candidate);
            }
        }
    }

    None
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .setup(|app| {
            let show_item = MenuItemBuilder::with_id("show", "Open Vant").build(app)?;
            let quit_item = MenuItemBuilder::with_id("quit", "Quit").build(app)?;
            let menu = MenuBuilder::new(app)
                .items(&[&show_item, &quit_item])
                .build()?;

            let _tray = TrayIconBuilder::with_id("main-tray")
                .icon(app.default_window_icon().unwrap().clone())
                .tooltip("Vant")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "show" => {
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.show();
                            let _ = window.set_focus();
                        }
                    }
                    "quit" => {
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.show();
                            let _ = window.set_focus();
                        }
                    }
                })
                .build(app)?;

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            daemon_snapshot,
            start_local_daemon,
            daemon_issue_invite,
            daemon_revoke_token,
            daemon_pool_list,
            daemon_pool_set_state,
            get_security_and_audit,
            run_vant_env,
            connect_via_invite,
            generate_invite_qr,
            get_identity_info,
            get_settings,
            save_settings,
            is_hosting,
            start_hosting,
            stop_hosting,
            start_quick_tunnel,
            stop_quick_tunnel,
            get_active_tunnel_url,
            get_tunnel_qr_data_url,
            get_local_ip,
            get_ollama_status,
            start_ollama,
            get_available_models,
            get_remote_models,
            pull_model,
            get_host_sys_stats,
            detect_gpu_hardware,
            get_api_proxy_status,
            start_api_proxy,
            stop_api_proxy,
            connect_to_url,
            connect_to_host,
            disconnect_from_host,
            get_connection_status,
            send_chat_message,
            stop_chat_generation,
            generate_image_prompt,
            generate_pairing_code,
            generate_pairing_link,
            initiate_pairing,
            confirm_pairing,
            submit_pairing_code,
            get_pairing_state,
            get_paired_devices,
            revoke_device,
            remove_device,
            rename_device,
            update_peer_role,
            generate_peer_api_token,
            get_active_sessions,
            kill_session,
            kill_all_sessions,
            start_discovery,
            stop_discovery,
            get_discovered_peers,
            vant_list_integrations,
            vant_launch_integration,
            vant_restore_integrations,
            vant_list_active_backups,
            vant_set_model_alias,
            vant_remove_model_alias,
            swap_model,
            get_docker_status,
            list_recipes,
            get_service_states,
            install_and_run_service,
            stop_service,
            check_service_health,
            refresh_service_status,
            get_service_logs,
            ensure_service_tunnel_port,
            prima_detect_environment,
            prima_generate_cluster_plan,
            prima_start_head,
            prima_stop_head,
            prima_get_logs,
            open_external_url,
            set_window_accent,
        ])
        .run(tauri::generate_context!())
        .expect("failed to run Vant desktop companion");
}
