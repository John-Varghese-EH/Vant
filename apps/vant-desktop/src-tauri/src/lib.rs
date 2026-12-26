use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use image::{ImageBuffer, Luma};
use qrcode::QrCode;
use serde::{Deserialize, Serialize};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::Manager;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use vant_core::{IpcRequest, IpcResponse, SystemPolicy};

fn default_data_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".vant")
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

fn ipc_socket_path() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(r"\\.\pipe\vantd")
    } else if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        PathBuf::from(runtime_dir).join("vantd.sock")
    } else {
        default_data_dir().join("vantd.sock")
    }
}

#[cfg(unix)]
async fn send_ipc(req: &IpcRequest) -> Result<IpcResponse, String> {
    let sock = ipc_socket_path();
    let stream = tokio::net::UnixStream::connect(&sock)
        .await
        .map_err(|e| format!("vantd IPC unavailable at {}: {}", sock.display(), e))?;
    let (r, mut w) = stream.into_split();
    let mut payload = serde_json::to_string(req).map_err(|e| e.to_string())?;
    payload.push('\n');
    w.write_all(payload.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    let mut lines = BufReader::new(r).lines();
    let line = lines
        .next_line()
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "vantd closed IPC connection".to_string())?;
    serde_json::from_str(&line).map_err(|e| e.to_string())
}

#[cfg(windows)]
async fn send_ipc(req: &IpcRequest) -> Result<IpcResponse, String> {
    use tokio::net::windows::named_pipe::ClientOptions;
    let pipe = ipc_socket_path();
    let pipe_str = pipe.to_string_lossy().to_string();
    let client = ClientOptions::new()
        .open(&pipe_str)
        .map_err(|e| format!("vantd IPC unavailable at {}: {}", pipe_str, e))?;
    let (r, mut w) = tokio::io::split(client);
    let mut payload = serde_json::to_string(req).map_err(|e| e.to_string())?;
    payload.push('\n');
    w.write_all(payload.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    let mut lines = BufReader::new(r).lines();
    let line = lines
        .next_line()
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "vantd closed IPC connection".to_string())?;
    serde_json::from_str(&line).map_err(|e| e.to_string())
}

#[derive(Serialize)]
struct DaemonSnapshot {
    running: bool,
    status: Option<serde_json::Value>,
    backends: Option<serde_json::Value>,
    error: Option<String>,
}

#[tauri::command]
async fn daemon_snapshot() -> Result<DaemonSnapshot, String> {
    match send_ipc(&IpcRequest::Status).await {
        Ok(resp) if resp.ok => {
            let backends = send_ipc(&IpcRequest::Backends)
                .await
                .ok()
                .and_then(|b| b.data);
            Ok(DaemonSnapshot {
                running: true,
                status: resp.data,
                backends,
                error: None,
            })
        }
        Ok(resp) => Ok(DaemonSnapshot {
            running: false,
            status: None,
            backends: None,
            error: resp.error,
        }),
        Err(e) => Ok(DaemonSnapshot {
            running: false,
            status: None,
            backends: None,
            error: Some(e),
        }),
    }
}

#[tauri::command]
async fn start_local_daemon() -> Result<String, String> {
    let bin = find_companion_binary("vantd").unwrap_or_else(|| PathBuf::from("vantd"));
    let data_dir = default_data_dir();
    std::fs::create_dir_all(&data_dir).map_err(|e| e.to_string())?;
    let audit_path = data_dir.join("audit.ndjson");

    tokio::process::Command::new(&bin)
        .arg("--data-dir")
        .arg(&data_dir)
        .arg("--audit-log")
        .arg(&audit_path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Failed to start '{}': {}", bin.display(), e))?;

    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(150)).await;
        if let Ok(resp) = send_ipc(&IpcRequest::Status).await {
            if resp.ok {
                return Ok("vantd started".to_string());
            }
        }
    }
    Err("vantd launched but IPC socket did not become ready in time".to_string())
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
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let ollama_no_cloud = std::env::var("OLLAMA_NO_CLOUD").unwrap_or_default() == "1";
    let policy = SystemPolicy::load_default();

    let audit_path = default_data_dir().join("audit.ndjson");
    let mut audit_events = Vec::new();
    if let Ok(raw) = std::fs::read_to_string(&audit_path) {
        for line in raw.lines().rev().take(50) {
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
    let vant_bin = find_companion_binary("vant").unwrap_or_else(|| PathBuf::from("vant"));
    let out = tokio::process::Command::new(&vant_bin)
        .args(["connect", ticket.trim()])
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

fn find_companion_binary(name: &str) -> Option<PathBuf> {
    let exe_name = if cfg!(windows) {
        format!("{}.exe", name)
    } else {
        name.to_string()
    };
    if let Ok(curr) = std::env::current_exe() {
        if let Some(dir) = Path::new(&curr).parent() {
            let sibling = dir.join(&exe_name);
            if sibling.is_file() {
                return Some(sibling);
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
        ])
        .run(tauri::generate_context!())
        .expect("failed to run Vant desktop companion");
}
