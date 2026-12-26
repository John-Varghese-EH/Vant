mod admission;
mod client;
mod cloudflared_manager;
mod compression;
mod discovery;
mod identity;
mod masker;
mod ollama;
mod api_proxy;
mod pairing;
mod peer_store;
mod server;
mod settings;
mod transport;
pub mod sys_monitor;
pub mod docker;
pub mod recipes;
pub mod orchestrator;
pub mod model_alias;
pub mod integrations;
pub mod cli;
pub mod og_qr;
pub mod prima;

use std::path::PathBuf;
use std::sync::Arc;

use tauri::{
    menu::{MenuBuilder, MenuItemBuilder},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Emitter, Manager,
};
use tokio::sync::Mutex;

use crate::client::ClientConnection;
use crate::client::ConnectionStatus;
use crate::discovery::{DiscoveredPeer, MdnsHandle};
use crate::identity::NodeIdentity;
use crate::ollama::{ModelInfo, OllamaManager, OllamaStatus};
use crate::api_proxy::{ApiProxyHandle, ApiProxyStatus};
use crate::pairing::{PairingCode, PairingLink, PairingState};
use crate::peer_store::{PeerStore, TrustedPeer};
use crate::server::{HostServer, SessionInfo};
use crate::settings::{AppSettings, SettingsStore};

pub struct AppState {
    pub identity: Arc<NodeIdentity>,
    pub peer_store: Arc<Mutex<PeerStore>>,
    pub mdns: Arc<Mutex<Option<MdnsHandle>>>,
    pub ollama: Arc<Mutex<OllamaManager>>,
    pub server: Arc<Mutex<HostServer>>,
    pub client: Arc<Mutex<ClientConnection>>,
    pub discovered_peers: Arc<Mutex<Vec<DiscoveredPeer>>>,
    pub pairing_state: Arc<Mutex<PairingState>>,
    pub pairing_code: Arc<Mutex<Option<PairingCode>>>,
    pub pairing_link: Arc<Mutex<Option<PairingLink>>>,
    pub settings: Arc<Mutex<SettingsStore>>,
    pub api_proxy: Arc<Mutex<ApiProxyHandle>>,
    pub orchestrator: Arc<crate::orchestrator::Orchestrator>,
    pub active_tunnel_url: Arc<Mutex<Option<String>>>,
    pub prima_manager: Arc<Mutex<crate::prima::PrimaManager>>,
    pub active_chat_cancel: Arc<Mutex<Option<(String, tokio::sync::oneshot::Sender<()>)>>>,
}

// -- Discovery commands --

#[tauri::command]
async fn get_discovered_peers(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<DiscoveredPeer>, String> {
    let peers = state.discovered_peers.lock().await;
    Ok(peers.clone())
}

#[tauri::command]
async fn start_discovery(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let mut mdns_lock = state.mdns.lock().await;
    if mdns_lock.is_none() {
        let handle = MdnsHandle::new().map_err(|e| format!("{}", e))?;
        *mdns_lock = Some(handle);
    }

    let mdns = mdns_lock.as_mut().ok_or("mDNS not initialized")?;
    let own_id = state.identity.peer_id();
    let mut rx = mdns.browse_peers(own_id).map_err(|e| format!("{}", e))?;

    let peers = state.discovered_peers.clone();
    let app_handle = app.clone();
    tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            let mut peer_list = peers.lock().await;
            let mut changed = false;
            match event {
                discovery::DiscoveryEvent::PeerFound(peer) => {
                    if let Some(existing) = peer_list.iter_mut().find(|p| p.peer_id == peer.peer_id) {
                        for addr in peer.addresses {
                            if !existing.addresses.contains(&addr) {
                                existing.addresses.push(addr);
                                changed = true;
                            }
                        }
                    } else {
                        peer_list.push(peer);
                        changed = true;
                    }
                }
                discovery::DiscoveryEvent::PeerLost(id) => {
                    let before = peer_list.len();
                    peer_list.retain(|p| p.peer_id != id);
                    if peer_list.len() != before {
                        changed = true;
                    }
                }
            }
            if changed {
                let _ = app_handle.emit("peers-changed", ());
            }
        }
    });

    Ok(())
}

#[tauri::command]
async fn stop_discovery(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let mut mdns_lock = state.mdns.lock().await;
    if let Some(handle) = mdns_lock.as_mut() {
        let _ = handle.stop_browsing();
    }
    Ok(())
}

// -- Pairing commands --

#[tauri::command]
async fn get_pairing_state(state: tauri::State<'_, AppState>) -> Result<PairingState, String> {
    let s = state.pairing_state.lock().await;
    Ok(s.clone())
}

fn prioritize_addresses(addrs: &[String]) -> Vec<String> {
    let mut sorted = addrs.to_vec();
    sorted.sort_by(|a, b| {
        let a_ip: Option<std::net::IpAddr> = a.parse().ok();
        let b_ip: Option<std::net::IpAddr> = b.parse().ok();

        let rank = |ip_opt: Option<std::net::IpAddr>| -> u8 {
            match ip_opt {
                Some(std::net::IpAddr::V4(v4)) => {
                    let octets = v4.octets();
                    // Deprioritize WSL2/Hyper-V/Docker defaults (172.17-31.x.x) or link-local (169.254.x.x)
                    if octets[0] == 169 && octets[1] == 254 {
                        4
                    } else if octets[0] == 172 && (17..=31).contains(&octets[1]) {
                        3
                    } else if octets[0] == 192 && octets[1] == 168 {
                        0 // High priority standard home/office LAN
                    } else if octets[0] == 10 {
                        1 // High priority 10.x.x.x LAN
                    } else {
                        2
                    }
                }
                Some(std::net::IpAddr::V6(_)) => 5, // Deprioritize IPv6 for local home LAN
                None => 6,
            }
        };

        rank(a_ip).cmp(&rank(b_ip))
    });
    sorted
}

#[tauri::command]
async fn initiate_pairing(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    peer_id: String,
) -> Result<(), String> {
    let peers = state.discovered_peers.lock().await;
    let peer = peers
        .iter()
        .find(|p| p.peer_id == peer_id)
        .ok_or_else(|| "Peer not found".to_string())?
        .clone();
    drop(peers);

    let candidate_addrs = prioritize_addresses(&peer.addresses);
    if candidate_addrs.is_empty() {
        return Err("No network address available for discovered peer".to_string());
    }

    let mut client = state.client.lock().await;
    let noise_priv = state.identity.noise_private;
    let mut last_err = String::new();
    let mut connected = false;

    for addr in &candidate_addrs {
        log::info!("[Pairing] Attempting initiate_pairing with peer {} at {}:{}", peer_id, addr, peer.port);
        match client.connect(noise_priv, &peer_id, addr, peer.port, Some(app.clone())).await {
            Ok(_) => {
                connected = true;
                break;
            }
            Err(e) => {
                log::warn!("[Pairing] Failed to connect to {}:{}: {}", addr, peer.port, e);
                last_err = format!("{}", e);
            }
        }
    }

    if !connected {
        let mut ps = state.pairing_state.lock().await;
        *ps = crate::pairing::PairingState::Failed {
            reason: format!("Failed to reach host across {} IP addresses: {}", candidate_addrs.len(), last_err),
        };
        let _ = app.emit("pairing-state-changed", ());
        return Err(format!("Could not connect to host ({})", last_err));
    }

    let payload = serde_json::json!({
        "action": "pair"
    });
    let req_bytes = serde_json::to_vec(&payload).map_err(|e| format!("Failed to serialize payload: {}", e))?;
    let resp_bytes = client
        .send_request(&req_bytes)
        .await
        .map_err(|e| format!("{}", e))?;

    let resp: serde_json::Value =
        serde_json::from_slice(&resp_bytes).map_err(|e| format!("{}", e))?;

    if resp.get("action").and_then(|a| a.as_str()) == Some("pair_sas") {
        if let Some(sas) = resp.get("sas").and_then(|s| s.as_str()) {
            let mut ps = state.pairing_state.lock().await;
            *ps = crate::pairing::PairingState::AwaitingConfirmation {
                sas: sas.to_string(),
                peer_id: peer_id.clone(),
                device_name: peer.device_name.clone(),
            };
            let _ = app.emit("pairing-state-changed", ());
            return Ok(());
        }
    } else if resp.get("action").and_then(|a| a.as_str()) == Some("pair_ok") {
        let store = state.peer_store.lock().await;
        store
            .add_peer(&peer_id, &peer.device_name, &peer_id)
            .map_err(|e| format!("{}", e))?;
        let mut ps = state.pairing_state.lock().await;
        *ps = crate::pairing::PairingState::Completed { peer_id };
        let _ = app.emit("pairing-state-changed", ());
        return Ok(());
    }

    let mut ps = state.pairing_state.lock().await;
    *ps = crate::pairing::PairingState::Failed {
        reason: "Pairing handshake rejected by host".into(),
    };
    let _ = app.emit("pairing-state-changed", ());
    Err("Pairing rejected".into())
}

#[tauri::command]
async fn confirm_pairing(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    confirmed: bool,
) -> Result<(), String> {
    let mut ps = state.pairing_state.lock().await;
    if !confirmed {
        *ps = PairingState::Failed {
            reason: "Pairing rejected by user".to_string(),
        };
        let _ = app.emit("pairing-state-changed", ());
        return Ok(());
    }
    if let PairingState::AwaitingConfirmation {
        peer_id,
        device_name,
        ..
    } = ps.clone()
    {
        let store = state.peer_store.lock().await;
        let noise_key = peer_id.clone();
        store
            .add_peer(&peer_id, &device_name, &noise_key)
            .map_err(|e| format!("{}", e))?;
        *ps = PairingState::Completed { peer_id };
        let _ = app.emit("pairing-state-changed", ());

        drop(store);
        drop(ps);
        let client = state.client.lock().await;
        let confirm_msg = serde_json::json!({
            "action": "pair_confirm",
            "confirmed": true
        });
        if let Ok(bytes) = serde_json::to_vec(&confirm_msg) {
            let _ = client.send_payload(&bytes).await;
        }
    }
    Ok(())
}

#[tauri::command]
async fn generate_pairing_code(state: tauri::State<'_, AppState>) -> Result<String, String> {
    let code = pairing::generate_pairing_code();
    let code_str = code.code.clone();
    let mut lock = state.pairing_code.lock().await;
    *lock = Some(code);
    Ok(code_str)
}

#[tauri::command]
async fn submit_pairing_code(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    code: String,
) -> Result<bool, String> {
    let peers = state.discovered_peers.lock().await.clone();

    for peer in peers {
        let candidate_addrs = prioritize_addresses(&peer.addresses);
        for address in candidate_addrs {
            let mut client = state.client.lock().await;
            let noise_priv = state.identity.noise_private;
            if client
                .connect(noise_priv, &peer.peer_id, &address, peer.port, Some(app.clone()))
                .await
                .is_ok()
            {
                let payload = serde_json::json!({
                    "action": "pair",
                    "code": code
                });
                if let Ok(req_bytes) = serde_json::to_vec(&payload) {
                    if let Ok(resp_bytes) = client.send_request(&req_bytes).await {
                        if let Ok(resp) = serde_json::from_slice::<serde_json::Value>(&resp_bytes) {
                            if resp.get("action").and_then(|a| a.as_str()) == Some("pair_ok") {
                                let store = state.peer_store.lock().await;
                                let _ = store.add_peer(&peer.peer_id, &peer.device_name, &peer.peer_id);
                                let mut ps = state.pairing_state.lock().await;
                                *ps = crate::pairing::PairingState::Completed {
                                    peer_id: peer.peer_id.clone(),
                                };
                                let _ = app.emit("pairing-state-changed", ());
                                return Ok(true);
                            }
                        }
                    }
                }
                let _ = client.disconnect().await;
            }
        }
    }

    let mut ps = state.pairing_state.lock().await;
    *ps = crate::pairing::PairingState::Failed {
        reason: "Code invalid or peer not found".into(),
    };
    let _ = app.emit("pairing-state-changed", ());
    Ok(false)
}

#[tauri::command]
async fn generate_pairing_link(state: tauri::State<'_, AppState>) -> Result<String, String> {
    let settings = state.settings.lock().await.get();
    
    // Check in order: 1) Configured ZeroTrust tunnel URL, 2) Active free Quick Tunnel URL, 3) LAN IP
    let host_url = if let Some(ref cf) = settings.cloudflare_tunnel_url {
        if !cf.trim().is_empty() {
            Some(cf.clone())
        } else {
            None
        }
    } else {
        None
    };

    let effective_url = match host_url {
        Some(url) => url,
        None => {
            let active_tun = state.active_tunnel_url.lock().await.clone();
            match active_tun {
                Some(url) => url,
                None => {
                    let lan_ip = get_local_ip().unwrap_or_else(|_| "127.0.0.1".to_string());
                    format!("http://{}:{}", lan_ip, settings.host_port)
                }
            }
        }
    };
    
    let link = pairing::generate_pairing_link(Some(effective_url));
    let url = link.url.clone();
    let mut lock = state.pairing_link.lock().await;
    *lock = Some(link);
    Ok(url)
}

// -- Peer management commands --

#[tauri::command]
async fn get_paired_devices(state: tauri::State<'_, AppState>) -> Result<Vec<TrustedPeer>, String> {
    let store = state.peer_store.lock().await;
    store.list_peers().map_err(|e| format!("{}", e))
}

#[tauri::command]
async fn revoke_device(state: tauri::State<'_, AppState>, peer_id: String) -> Result<(), String> {
    let store = state.peer_store.lock().await;
    store.revoke_peer(&peer_id).map_err(|e| format!("{}", e))
}

#[tauri::command]
async fn remove_device(state: tauri::State<'_, AppState>, peer_id: String) -> Result<(), String> {
    let store = state.peer_store.lock().await;
    store.remove_peer(&peer_id).map_err(|e| format!("{}", e))
}

// -- Host commands --

#[tauri::command]
async fn start_hosting(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let mut server = state.server.lock().await;
    let peer_store = state.peer_store.clone();
    let noise_priv = state.identity.noise_private;
    let settings = state.settings.lock().await.get();
    let port = settings.host_port;
    let gate = Arc::new(crate::admission::AdmissionGate::new(&settings));
    let cf_token = settings.cloudflare_token.clone();

    match server
        .start(
            noise_priv,
            port,
            peer_store,
            cf_token,
            gate,
            app,
        )
        .await
    {
        Ok(_) => {},
        Err(crate::server::ServerError::AlreadyRunning) => {
            log::info!("[Server] Server already running on port {}", port);
        },
        Err(e) => return Err(format!("{}", e)),
    }

    let mut mdns_lock = state.mdns.lock().await;
    if mdns_lock.is_none() {
        let handle = crate::discovery::MdnsHandle::new().map_err(|e| format!("{}", e))?;
        *mdns_lock = Some(handle);
    }
    if let Some(mdns) = mdns_lock.as_mut() {
        let dev_name = crate::identity::NodeIdentity::device_name();
        let display_name = format!("Vant ({})", dev_name);
        if let Err(e) = mdns.start_advertising(state.identity.peer_id().as_str(), &display_name, port) {
            log::warn!("[mDNS] Failed to start advertising service on LAN: {}", e);
        } else {
            log::info!("[mDNS] Broadcasting '{}' on port {}", display_name, port);
        }
    }

    Ok(())
}

#[tauri::command]
async fn is_hosting(state: tauri::State<'_, AppState>) -> Result<bool, String> {
    let server = state.server.lock().await;
    Ok(server.is_running())
}

#[tauri::command]
async fn stop_hosting(state: tauri::State<'_, AppState>, app_handle: tauri::AppHandle) -> Result<(), String> {
    let mut server = state.server.lock().await;
    server.stop().await;

    let mut mdns_lock = state.mdns.lock().await;
    if let Some(mdns) = mdns_lock.as_mut() {
        let _ = mdns.stop_advertising();
    }

    let mut tun = state.active_tunnel_url.lock().await;
    *tun = None;

    let _ = app_handle.emit("tunnel-url-cleared", ());
    let _ = app_handle.emit("tunnel-url-ready", "");

    Ok(())
}

#[tauri::command]
async fn get_active_sessions(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<SessionInfo>, String> {
    let mut sessions = {
        let server = state.server.lock().await;
        server.get_sessions()
    };
    let store = state.peer_store.lock().await;
    for session in &mut sessions {
        if let Ok(Some(peer)) = store.get_peer(&session.peer_id) {
            session.nickname = peer.nickname;
            if !peer.device_name.is_empty() {
                session.device_name = peer.device_name;
            }
        }
    }
    Ok(sessions)
}

#[tauri::command]
async fn kill_session(state: tauri::State<'_, AppState>, peer_id: String) -> Result<(), String> {
    let server = state.server.lock().await;
    server.kill_session(&peer_id).await;
    Ok(())
}

#[tauri::command]
async fn kill_all_sessions(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let mut server = state.server.lock().await;
    server.stop().await;
    Ok(())
}

#[tauri::command]
async fn get_active_tunnel_url(state: tauri::State<'_, AppState>) -> Result<Option<String>, String> {
    let tun = state.active_tunnel_url.lock().await;
    Ok(tun.clone())
}

#[tauri::command]
async fn start_quick_tunnel(
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<String, String> {
    let mut server = state.server.lock().await;
    let settings = state.settings.lock().await.get();
    server.spawn_tunnel(settings.host_port, None, &app_handle).await?;
    Ok("Quick tunnel starting".to_string())
}

#[tauri::command]
async fn stop_quick_tunnel(
    state: tauri::State<'_, AppState>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    {
        let mut server = state.server.lock().await;
        server.stop_tunnel().await;
    }
    let mut tun = state.active_tunnel_url.lock().await;
    *tun = None;
    let _ = app_handle.emit("tunnel-url-cleared", ());
    let _ = app_handle.emit("tunnel-url-ready", "");
    Ok(())
}

// -- Client commands --

async fn ensure_client_api_proxy_running(state: &AppState) {
    let settings = state.settings.lock().await.get();
    let mut proxy = state.api_proxy.lock().await;
    if !proxy.status.running {
        if let Err(e) = proxy
            .start(
                settings.api_proxy_port,
                settings.api_proxy_key,
                state.client.clone(),
                state.settings.clone(),
            )
            .await
        {
            log::warn!("[Client] Auto-start local API proxy skipped: {}", e);
        } else {
            log::info!("[Client] Auto-started local API proxy on 127.0.0.1:{}", settings.api_proxy_port);
        }
    }
}

#[tauri::command]
async fn connect_to_host(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    peer_id: String,
) -> Result<(), String> {
    let peers = state.discovered_peers.lock().await;
    let peer = peers
        .iter()
        .find(|p| p.peer_id == peer_id)
        .ok_or_else(|| "Peer not found".to_string())?
        .clone();
    drop(peers);

    let candidate_addrs = prioritize_addresses(&peer.addresses);
    if candidate_addrs.is_empty() {
        return Err("No address available for peer".to_string());
    }

    let mut last_err = String::new();
    let mut connected = false;
    {
        let mut client = state.client.lock().await;
        let noise_priv = state.identity.noise_private;

        for addr in &candidate_addrs {
            log::info!("[Client] Trying host {}:{}", addr, peer.port);
            match client.connect(noise_priv, &peer_id, addr, peer.port, Some(app.clone())).await {
                Ok(_) => {
                    connected = true;
                    break;
                }
                Err(e) => {
                    log::warn!("[Client] Failed connecting to {}:{}: {}", addr, peer.port, e);
                    last_err = format!("{}", e);
                }
            }
        }
    }

    if connected {
        ensure_client_api_proxy_running(&state).await;
        return Ok(());
    }

    Err(format!(
        "Could not connect to host across {} IP addresses: {}",
        candidate_addrs.len(),
        last_err
    ))
}

#[tauri::command]
async fn connect_to_url(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    url: String,
) -> Result<(), String> {
    let clean_url = url
        .trim_matches(|c| c == '"' || c == '\'' || c == '\\' || c == '`' || c == ' ' || c == '\t' || c == '\r' || c == '\n')
        .to_string();
    let mut client = state.client.lock().await;
    let noise_priv = state.identity.noise_private;
    client
        .connect_url(noise_priv, &clean_url, Some(app.clone()))
        .await
        .map_err(|e| format!("{}", e))?;

    let remote_id = client.last_peer_id().unwrap_or_else(|| "remote-host".to_string());

    let mut token = None;
    let mut code = None;
    if let Ok(parsed) = url::Url::parse(&clean_url) {
        for (k, v) in parsed.query_pairs() {
            if k == "token" {
                let clean_t = v.trim_matches(|c| c == '"' || c == '\'' || c == '\\' || c == '/' || c == '`' || c == ' ');
                token = Some(clean_t.to_string());
            } else if k == "code" || k == "pin" {
                let clean_c = v.trim_matches(|c| c == '"' || c == '\'' || c == '\\' || c == '/' || c == '`' || c == ' ');
                code = Some(clean_c.to_string());
            }
        }
    }
    if token.is_none() || code.is_none() {
        if let Some((_, query)) = clean_url.split_once('?') {
            for pair in query.split('&') {
                if let Some((k, v)) = pair.split_once('=') {
                    if k == "token" && token.is_none() {
                        let clean_t = v.trim_matches(|c| c == '"' || c == '\'' || c == '\\' || c == '/' || c == '`' || c == ' ');
                        token = Some(clean_t.to_string());
                    } else if (k == "code" || k == "pin") && code.is_none() {
                        let clean_c = v.trim_matches(|c| c == '"' || c == '\'' || c == '\\' || c == '/' || c == '`' || c == ' ');
                        code = Some(clean_c.to_string());
                    }
                }
            }
        }
    }

    let mut payload_map = serde_json::Map::new();
    payload_map.insert("action".to_string(), serde_json::json!("pair"));
    if let Some(ref t) = token {
        payload_map.insert("token".to_string(), serde_json::json!(t));
    }
    if let Some(ref c) = code {
        payload_map.insert("code".to_string(), serde_json::json!(c));
    }
    
    let payload = serde_json::Value::Object(payload_map);
    
    log::info!("[Pairing] Sending pairing request payload (has_token: {}, has_code: {}) to {}", token.is_some(), code.is_some(), remote_id);
    let req_bytes = serde_json::to_vec(&payload).map_err(|e| format!("Failed to serialize pairing payload: {}", e))?;
    let resp_bytes = client
        .send_request(&req_bytes)
        .await
        .map_err(|e| format!("{}", e))?;

    let resp: serde_json::Value =
        serde_json::from_slice(&resp_bytes).map_err(|e| format!("{}", e))?;
        
    log::info!("[Pairing] Received response action from host: {:?}", resp.get("action"));

    if resp.get("action").and_then(|a| a.as_str()) == Some("pair_ok") {
        log::info!("[Pairing] Successfully authenticated & paired with host {}", remote_id);
        let store = state.peer_store.lock().await;
        let saved_addr = client.last_address().unwrap_or_else(|| url.clone());
        let _ = store.add_peer(&remote_id, &saved_addr, &remote_id);
        drop(store);
        drop(client);
        let mut ps = state.pairing_state.lock().await;
        *ps = crate::pairing::PairingState::Completed { peer_id: remote_id };
        drop(ps);
        ensure_client_api_proxy_running(&state).await;
        let _ = app.emit("pairing-state-changed", ());
        return Ok(());
    } else if resp.get("action").and_then(|a| a.as_str()) == Some("pair_sas") {
        if let Some(sas) = resp.get("sas").and_then(|s| s.as_str()) {
            let mut ps = state.pairing_state.lock().await;
            *ps = crate::pairing::PairingState::AwaitingConfirmation {
                sas: sas.to_string(),
                peer_id: remote_id.clone(),
                device_name: format!("Host ({})", url),
            };
            let _ = app.emit("pairing-state-changed", ());
            return Ok(());
        }
    }
    
    if let Some(err) = resp.get("error").and_then(|e| e.as_str()) {
        let _ = client.disconnect().await;
        let mut ps = state.pairing_state.lock().await;
        *ps = crate::pairing::PairingState::Failed {
            reason: err.to_string(),
        };
        let _ = app.emit("pairing-state-changed", ());
        return Err(err.to_string());
    }
    
    let _ = client.disconnect().await;
    let mut ps = state.pairing_state.lock().await;
    *ps = crate::pairing::PairingState::Failed {
        reason: "Pairing failed".to_string(),
    };
    let _ = app.emit("pairing-state-changed", ());
    Err("Pairing failed".to_string())
}

#[tauri::command]
async fn disconnect_from_host(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let mut client = state.client.lock().await;
    client.disconnect().await;
    let _ = crate::integrations::restore_all_integrations();
    Ok(())
}

#[tauri::command]
async fn send_chat_message(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    message: String,
    model: Option<String>,
    messages: Option<Vec<serde_json::Value>>,
    system_prompt: Option<String>,
    temperature: Option<f32>,
    think: Option<String>,
) -> Result<(), String> {
    let settings = state.settings.lock().await.get();

    let sanitize = |mut text: String| -> String {
        if settings.strip_credentials {
            text = crate::masker::mask_credentials(&text);
        }
        if settings.compression_enabled {
            text = crate::compression::lite_compress(&text);
        }
        text
    };

    let msg = sanitize(message);
    let processed_history = messages.map(|hist| {
        hist.into_iter()
            .filter_map(|mut item| {
                let role = item.get("role")?.as_str()?.to_string();
                let content = item.get("content")?.as_str()?.to_string();
                let clean = if role == "user" { sanitize(content) } else { content };
                if let Some(obj) = item.as_object_mut() {
                    obj.insert("content".to_string(), serde_json::json!(clean));
                }
                Some(item)
            })
            .collect::<Vec<_>>()
    });

    let mut payload_obj = serde_json::json!({
        "action": "chat",
        "message": msg,
        "model": model,
    });
    if let Some(hist) = processed_history {
        payload_obj["messages"] = serde_json::Value::Array(hist);
    }
    if let Some(sys) = system_prompt {
        payload_obj["system_prompt"] = serde_json::json!(sys);
    }
    if let Some(temp) = temperature {
        payload_obj["temperature"] = serde_json::json!(temp);
    }
    if let Some(th) = think {
        payload_obj["think"] = serde_json::json!(th);
    }

    let payload = serde_json::to_vec(&payload_obj).map_err(|e| format!("{}", e))?;

    let (req_id, rx, routers) = {
        let mut client = state.client.lock().await;
        client
            .prepare_chat_stream(&payload)
            .await
            .map_err(|e| format!("{}", e))?
    };

    if let Some((prev_id, prev_tx)) = state.active_chat_cancel.lock().await.take() {
        let _ = prev_tx.send(());
        if let Ok(client) = state.client.try_lock() {
            let _ = client.cancel_proxy_request(&prev_id).await;
        }
    }

    let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
    *state.active_chat_cancel.lock().await = Some((req_id.clone(), cancel_tx));

    // Stream without holding state.client locked so telemetry and status polls stay responsive
    let res = ClientConnection::stream_chat_chunks(&req_id, rx, routers, app, cancel_rx)
        .await
        .map_err(|e| format!("{}", e));

    let mut guard = state.active_chat_cancel.lock().await;
    if guard.as_ref().is_some_and(|(id, _)| id == &req_id) {
        *guard = None;
    }
    res
}

#[tauri::command]
async fn stop_chat_generation(
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    if let Some((req_id, cancel_tx)) = state.active_chat_cancel.lock().await.take() {
        let _ = cancel_tx.send(());
        if let Ok(client) = state.client.try_lock() {
            let _ = client.cancel_proxy_request(&req_id).await;
        }
    }
    Ok(())
}

#[tauri::command]
async fn generate_image_prompt(
    state: tauri::State<'_, AppState>,
    prompt: String,
    model: Option<String>,
    size: Option<String>,
) -> Result<Vec<String>, String> {
    let mut client = state.client.lock().await;
    client
        .generate_image(&prompt, model.as_deref(), size.as_deref())
        .await
        .map_err(|e| format!("{}", e))
}

#[tauri::command]
async fn get_remote_models(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<String>, String> {
    let mut client = state.client.lock().await;
    client
        .get_remote_models()
        .await
        .map_err(|e| format!("{}", e))
}

#[tauri::command]
async fn get_host_sys_stats(
    state: tauri::State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    if let Ok(mut client) = state.client.try_lock() {
        if matches!(client.status(), ConnectionStatus::Connected { .. }) {
            if let Ok(mut stats) = client.get_host_sys_stats().await {
                if let Some(obj) = stats.as_object_mut() {
                    obj.insert("is_remote".to_string(), serde_json::json!(true));
                }
                return Ok(stats);
            }
        }
    }

    let local_stats = crate::sys_monitor::get_system_stats();
    serde_json::to_value(&local_stats).map_err(|e| e.to_string())
}

#[tauri::command]
async fn get_connection_status(
    state: tauri::State<'_, AppState>,
) -> Result<ConnectionStatus, String> {
    match state.client.try_lock() {
        Ok(client) => Ok(client.status()),
        Err(_) => Ok(ConnectionStatus::Connecting),
    }
}

#[tauri::command]
async fn get_available_models(state: tauri::State<'_, AppState>) -> Result<Vec<ModelInfo>, String> {
    let ollama = state.ollama.lock().await;
    ollama.list_models().await.map_err(|e| format!("{}", e))
}

// -- Ollama commands --

#[tauri::command]
async fn get_ollama_status(state: tauri::State<'_, AppState>) -> Result<OllamaStatus, String> {
    let ollama = state.ollama.lock().await;
    Ok(ollama.check_status().await)
}

#[tauri::command]
async fn start_ollama(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let mut ollama = state.ollama.lock().await;
    ollama.ensure_running().await.map_err(|e| format!("{}", e))
}

#[tauri::command]
async fn pull_model(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    name: String,
) -> Result<(), String> {
    let ollama = state.ollama.lock().await;
    let mut rx = ollama
        .pull_model(&name)
        .await
        .map_err(|e| format!("{}", e))?;

    let app_handle = app.clone();
    tokio::spawn(async move {
        while let Some(progress) = rx.recv().await {
            let _ = app_handle.emit("pull-progress", &progress);
        }
    });

    Ok(())
}

#[tauri::command]
async fn swap_model(state: tauri::State<'_, AppState>, name: String) -> Result<(), String> {
    // 1. Update settings with new default model
    {
        let mut store = state.settings.lock().await;
        let mut s = store.get();
        s.default_model = Some(name.clone());
        let _ = store.save(s);
    }

    // 2. Preload into Ollama GPU memory if Ollama is running
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap_or_default();

    let preload_body = serde_json::json!({
        "model": name,
        "keep_alive": "15m"
    });

    let _ = client
        .post("http://127.0.0.1:11434/api/generate")
        .json(&preload_body)
        .send()
        .await;

    log::info!("[Ollama] Swapped and preloaded model: {}", name);
    Ok(())
}

// -- App identity commands --

#[tauri::command]
async fn get_identity_info(state: tauri::State<'_, AppState>) -> Result<serde_json::Value, String> {
    Ok(serde_json::json!({
        "peer_id": state.identity.peer_id(),
        "device_name": NodeIdentity::device_name(),
    }))
}

// -- Settings commands --

#[tauri::command]
async fn get_settings(state: tauri::State<'_, AppState>) -> Result<AppSettings, String> {
    let store = state.settings.lock().await;
    Ok(store.get())
}

#[tauri::command]
async fn save_settings(
    state: tauri::State<'_, AppState>,
    settings: AppSettings,
) -> Result<(), String> {
    crate::server::set_host_upstream(&settings.inference_engine, settings.inference_port);
    let mut store = state.settings.lock().await;
    store.save(settings).map_err(|e| format!("{}", e))
}

// -- API Proxy commands --

#[tauri::command]
async fn start_api_proxy(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let settings = state.settings.lock().await.get();
    let mut proxy = state.api_proxy.lock().await;
    proxy
        .start(
            settings.api_proxy_port,
            settings.api_proxy_key,
            state.client.clone(),
            state.settings.clone(),
        )
        .await
}

#[tauri::command]
async fn stop_api_proxy(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let mut proxy = state.api_proxy.lock().await;
    proxy.stop().await;
    let _ = crate::integrations::restore_all_integrations();
    Ok(())
}

#[tauri::command]
async fn get_api_proxy_status(state: tauri::State<'_, AppState>) -> Result<ApiProxyStatus, String> {
    let proxy = state.api_proxy.lock().await;
    Ok(proxy.get_status())
}

#[tauri::command]
async fn ensure_service_tunnel_port(
    state: tauri::State<'_, AppState>,
    port: u16,
) -> Result<u16, String> {
    let mut proxy = state.api_proxy.lock().await;
    proxy
        .ensure_service_forwarder(port, state.client.clone())
        .await
}

#[tauri::command]
fn get_local_ip() -> Result<String, String> {
    use std::net::UdpSocket;
    if let Ok(socket) = UdpSocket::bind("0.0.0.0:0") {
        if socket.connect("8.8.8.8:80").is_ok() {
            if let Ok(local_addr) = socket.local_addr() {
                let ip = local_addr.ip().to_string();
                if !ip.is_empty() && ip != "0.0.0.0" {
                    return Ok(ip);
                }
            }
        }
    }
    Ok("127.0.0.1".to_string())
}

// -- Docker & Hardware Telemetry commands --

#[tauri::command]
async fn get_docker_status() -> Result<crate::docker::DockerStatus, String> {
    Ok(crate::docker::DockerManager::check_status().await)
}

#[tauri::command]
async fn detect_gpu_hardware() -> Result<crate::docker::GpuInfo, String> {
    Ok(crate::docker::DockerManager::detect_gpu().await)
}

// -- Service Orchestrator (16-tool Catalog) commands --

#[tauri::command]
async fn list_recipes(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<crate::recipes::ServiceRecipe>, String> {
    Ok(state.orchestrator.list_recipes())
}

#[tauri::command]
async fn get_service_states(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<crate::recipes::ServiceState>, String> {
    Ok(state.orchestrator.get_all_states().await)
}

#[tauri::command]
async fn install_and_run_service(
    state: tauri::State<'_, AppState>,
    recipe_id: String,
) -> Result<(), String> {
    state.orchestrator.install_and_run(&recipe_id).await
}

#[tauri::command]
async fn stop_service(
    state: tauri::State<'_, AppState>,
    recipe_id: String,
) -> Result<(), String> {
    state.orchestrator.stop_service(&recipe_id).await
}

#[tauri::command]
async fn refresh_service_status(
    state: tauri::State<'_, AppState>,
    recipe_id: String,
) -> Result<crate::recipes::ServiceState, String> {
    state.orchestrator.refresh_status(&recipe_id).await
}

#[tauri::command]
async fn get_service_logs(
    state: tauri::State<'_, AppState>,
    recipe_id: String,
    tail: u32,
) -> Result<String, String> {
    state.orchestrator.get_logs(&recipe_id, tail).await
}

#[tauri::command]
async fn check_service_health(
    endpoint: String,
    timeout_secs: Option<u64>,
) -> Result<bool, String> {
    crate::docker::DockerManager::check_service_health(&endpoint, timeout_secs.unwrap_or(3)).await
}

// -- Multi-User & RBAC commands --

#[tauri::command]
async fn update_peer_role(
    state: tauri::State<'_, AppState>,
    peer_id: String,
    role: String,
    rate_limit_rpm: u32,
) -> Result<(), String> {
    let store = state.peer_store.lock().await;
    let r = crate::peer_store::UserRole::from(role.as_str());
    store.update_role(&peer_id, r, rate_limit_rpm).map_err(|e| format!("{}", e))
}

#[tauri::command]
async fn generate_peer_api_token(
    state: tauri::State<'_, AppState>,
    peer_id: String,
) -> Result<String, String> {
    let store = state.peer_store.lock().await;
    store.generate_api_token(&peer_id).map_err(|e| format!("{}", e))
}

#[tauri::command]
async fn rename_device(
    state: tauri::State<'_, AppState>,
    peer_id: String,
    nickname: Option<String>,
) -> Result<(), String> {
    let store = state.peer_store.lock().await;
    store
        .set_nickname(&peer_id, nickname.as_deref())
        .map_err(|e| format!("{}", e))
}

#[cfg(target_os = "windows")]
fn apply_window_accent_dwm(window: &tauri::WebviewWindow, hex_accent: &str) {
    extern "system" {
        fn LoadLibraryA(lpLibFileName: *const u8) -> *mut std::ffi::c_void;
        fn GetProcAddress(hModule: *mut std::ffi::c_void, lpProcName: *const u8) -> *mut std::ffi::c_void;
    }
    type DwmSetWindowAttributeFn = unsafe extern "system" fn(
        hwnd: *mut std::ffi::c_void,
        dw_attribute: u32,
        pv_attribute: *const std::ffi::c_void,
        cb_attribute: u32,
    ) -> i32;

    if let Ok(hwnd) = window.hwnd() {
        unsafe {
            let dwmapi = LoadLibraryA(b"dwmapi.dll\0".as_ptr());
            if !dwmapi.is_null() {
                let proc = GetProcAddress(dwmapi, b"DwmSetWindowAttribute\0".as_ptr());
                if !proc.is_null() {
                    let set_attr: DwmSetWindowAttributeFn = std::mem::transmute(proc);
                    let hwnd_raw = hwnd.0 as *mut std::ffi::c_void;

                    // 1. DWMWA_USE_IMMERSIVE_DARK_MODE (20)
                    let dark_mode: i32 = 1;
                    let _ = set_attr(hwnd_raw, 20, &dark_mode as *const _ as *const std::ffi::c_void, 4);

                    // 2. DWMWA_CAPTION_COLOR (35) - deep obsidian #09090F (COLORREF is 0x00BBGGRR)
                    let caption_color: u32 = 0x000F0909;
                    let _ = set_attr(hwnd_raw, 35, &caption_color as *const _ as *const std::ffi::c_void, 4);

                    // 3. DWMWA_TEXT_COLOR (36) - white #F5F5FA
                    let text_color: u32 = 0x00FAF5F5;
                    let _ = set_attr(hwnd_raw, 36, &text_color as *const _ as *const std::ffi::c_void, 4);

                    // 4. DWMWA_BORDER_COLOR (34) - custom accent color
                    let hex = hex_accent.trim_start_matches('#');
                    if hex.len() == 6 {
                        if let (Ok(r), Ok(g), Ok(b)) = (
                            u8::from_str_radix(&hex[0..2], 16),
                            u8::from_str_radix(&hex[2..4], 16),
                            u8::from_str_radix(&hex[4..6], 16),
                        ) {
                            let border_color: u32 = ((b as u32) << 16) | ((g as u32) << 8) | (r as u32);
                            let _ = set_attr(hwnd_raw, 34, &border_color as *const _ as *const std::ffi::c_void, 4);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn apply_window_accent_dwm(_window: &tauri::WebviewWindow, _hex_accent: &str) {}

#[tauri::command]
async fn set_window_accent(
    accent_hex: String,
    app: tauri::AppHandle,
) -> Result<(), String> {
    use tauri::Manager;
    if let Some(window) = app.get_webview_window("main") {
        apply_window_accent_dwm(&window, &accent_hex);
    }
    Ok(())
}

// -- Vant Integrations & Aliases --

#[tauri::command]
async fn vant_list_integrations() -> Result<Vec<crate::integrations::IntegrationMetadata>, String> {
    Ok(crate::integrations::list_integrations_meta())
}

#[tauri::command]
async fn vant_list_active_backups() -> Result<Vec<String>, String> {
    Ok(crate::integrations::list_active_integration_backups())
}

#[tauri::command]
async fn vant_restore_integrations() -> Result<Vec<String>, String> {
    crate::integrations::restore_all_integrations()
}

#[tauri::command]
async fn open_external_url(app: tauri::AppHandle, url: String) -> Result<(), String> {
    use tauri_plugin_shell::ShellExt;
    #[allow(deprecated)]
    app.shell()
        .open(&url, None)
        .map_err(|e| format!("Failed to open URL '{}': {}", url, e))
}

fn spawn_cli_in_terminal(cli_cmd: &str, endpoint: &str) -> Result<(), String> {
    let shell_cmd = format!(
        "export ANTHROPIC_BASE_URL=\"{ep}\" ANTHROPIC_AUTH_TOKEN=\"vant\" ANTHROPIC_API_KEY=\"\" OPENAI_BASE_URL=\"{ep}/v1\" OPENAI_API_KEY=\"vant\" OLLAMA_HOST=\"{ep}\"; {cmd}",
        ep = endpoint,
        cmd = cli_cmd
    );

    #[cfg(target_os = "linux")]
    {
        let terminals: &[(&str, &[&str])] = &[
            ("x-terminal-emulator", &["-e", "bash", "-lc"]),
            ("gnome-terminal", &["--", "bash", "-lc"]),
            ("konsole", &["-e", "bash", "-lc"]),
            ("xfce4-terminal", &["-e", "bash", "-lc"]),
            ("kitty", &["bash", "-lc"]),
            ("alacritty", &["-e", "bash", "-lc"]),
            ("xterm", &["-e", "bash", "-lc"]),
        ];
        for (term, args) in terminals {
            if let Ok(_) = std::process::Command::new(term)
                .args(*args)
                .arg(format!("{}; exec bash", shell_cmd))
                .spawn()
            {
                return Ok(());
            }
        }
        Err("No supported terminal emulator found (gnome-terminal, konsole, kitty, alacritty, xterm).".to_string())
    }

    #[cfg(target_os = "macos")]
    {
        let escaped = shell_cmd.replace('\\', "\\\\").replace('"', "\\\"");
        std::process::Command::new("osascript")
            .args([
                "-e",
                &format!("tell application \"Terminal\" to do script \"{}\"", escaped),
                "-e",
                "tell application \"Terminal\" to activate",
            ])
            .spawn()
            .map_err(|e| format!("Failed to open Terminal.app: {}", e))?;
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        let ps_cmd = format!(
            "$env:ANTHROPIC_BASE_URL='{ep}'; $env:ANTHROPIC_AUTH_TOKEN='vant'; $env:ANTHROPIC_API_KEY=''; $env:OPENAI_BASE_URL='{ep}/v1'; $env:OPENAI_API_KEY='vant'; $env:OLLAMA_HOST='{ep}'; {cmd}",
            ep = endpoint,
            cmd = cli_cmd
        );
        std::process::Command::new("cmd")
            .args(["/C", "start", "powershell", "-NoExit", "-Command", &ps_cmd])
            .spawn()
            .map_err(|e| format!("Failed to open PowerShell: {}", e))?;
        Ok(())
    }
}

#[tauri::command]
async fn vant_launch_integration(
    id: String,
    model: String,
    config_only: bool,
    state: tauri::State<'_, AppState>,
) -> Result<String, String> {
    let integration = crate::integrations::IntegrationCatalog::find(&id)
        .ok_or_else(|| format!("Integration '{}' not found", id))?;

    let settings = state.settings.lock().await.get();
    let port = if settings.api_proxy_port == 0 { 11434 } else { settings.api_proxy_port };
    let endpoint = format!("http://127.0.0.1:{}", port);

    if config_only {
        let path = integration.inject_config(&model, &endpoint)?;
        Ok(format!("Configuration successfully injected into {}", path))
    } else {
        integration.inject_config(&model, &endpoint)?;
        integration.check_binary()?;

        let is_cli = matches!(
            id.as_str(),
            "claude" | "codex" | "opencode" | "droid" | "deepseek" | "hermes" | "openclaw" | "chatgpt"
        );
        if is_cli {
            let cli_cmd = match id.as_str() {
                "claude" => format!("claude --model {}", model),
                "codex" => format!("codex --model {}", model),
                "opencode" => format!("opencode --model {}", model),
                _ => format!("{} --model {}", id, model),
            };
            spawn_cli_in_terminal(&cli_cmd, &endpoint)?;
            return Ok(format!("Opened {} in terminal with model {}", integration.display_name(), model));
        }

        let display_name = integration.display_name().to_string();
        let m = model.clone();
        let ep = endpoint.clone();
        tokio::task::spawn_blocking(move || {
            let _ = integration.execute(&m, &[], &ep);
        });
        Ok(format!("Launched {} with model {}", display_name, model))
    }
}

#[tauri::command]
async fn vant_list_model_aliases() -> Result<std::collections::HashMap<String, String>, String> {
    Ok(crate::model_alias::ModelAliasStore::list_aliases())
}

#[tauri::command]
async fn vant_set_model_alias(alias: String, target: String) -> Result<(), String> {
    crate::model_alias::ModelAliasStore::set_alias(&alias, &target)?;
    Ok(())
}

#[tauri::command]
async fn vant_remove_model_alias(alias: String) -> Result<bool, String> {
    let removed = crate::model_alias::ModelAliasStore::remove_alias(&alias)?;
    Ok(removed)
}

#[tauri::command]
async fn prima_detect_environment(
    state: tauri::State<'_, AppState>,
    port: Option<u16>,
) -> Result<crate::prima::PrimaEnvironment, String> {
    let settings = state.settings.lock().await.get();
    let target_port = port.unwrap_or(if settings.inference_engine == "prima" {
        settings.inference_port
    } else {
        8080
    });
    let head_running = {
        let mut mgr = state.prima_manager.lock().await;
        mgr.is_running()
    };
    Ok(crate::prima::detect_environment(target_port, head_running).await)
}

#[tauri::command]
async fn prima_generate_cluster_plan(
    config: crate::prima::PrimaClusterConfig,
) -> Result<crate::prima::PrimaClusterPlan, String> {
    Ok(crate::prima::generate_cluster_plan(&config))
}

#[tauri::command]
async fn prima_start_head(
    state: tauri::State<'_, AppState>,
    config: crate::prima::PrimaClusterConfig,
) -> Result<(), String> {
    {
        let mut mgr = state.prima_manager.lock().await;
        mgr.start_head(&config).await?;
    }
    // Automatically switch Host upstream to prima.cpp on the configured port
    {
        let mut store = state.settings.lock().await;
        let mut updated = store.get();
        updated.inference_engine = "prima".to_string();
        updated.inference_port = config.port;
        crate::server::set_host_upstream(&updated.inference_engine, updated.inference_port);
        let _ = store.save(updated);
    }
    Ok(())
}

#[tauri::command]
async fn prima_stop_head(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let mut mgr = state.prima_manager.lock().await;
    mgr.stop_head().await
}

#[tauri::command]
async fn prima_get_logs(state: tauri::State<'_, AppState>) -> Result<Vec<String>, String> {
    let mgr = state.prima_manager.lock().await;
    Ok(mgr.get_logs().await)
}

#[tauri::command]
async fn get_tunnel_qr_data_url(url: String) -> Result<String, String> {
    use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
    let png = tokio::task::spawn_blocking(move || crate::og_qr::render_qr_card_png(&url))
        .await
        .map_err(|e| format!("QR task error: {}", e))??;
    Ok(format!("data:image/png;base64,{}", BASE64.encode(&png)))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .setup(|app| {
            // Initialize identity
            let data_dir = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| PathBuf::from("."));
            let identity = NodeIdentity::load_or_create(Some(&data_dir))
                .expect("Failed to initialize identity");

            // Initialize peer store
            let db_path = if data_dir.join("vant.db").exists() || !data_dir.join("ghostcompute.db").exists() {
                data_dir.join("vant.db")
            } else {
                data_dir.join("ghostcompute.db")
            };
            let peer_store = PeerStore::open(&db_path).expect("Failed to open peer database");

            // Initialize settings
            let settings_path = data_dir.join("settings.json");
            let settings_store =
                SettingsStore::open(&settings_path).expect("Failed to load settings");

            {
                let initial = settings_store.get();
                crate::server::set_host_upstream(&initial.inference_engine, initial.inference_port);
            }

            // Build app state
            let state = AppState {
                identity: Arc::new(identity),
                peer_store: Arc::new(Mutex::new(peer_store)),
                mdns: Arc::new(Mutex::new(None)),
                ollama: Arc::new(Mutex::new(OllamaManager::new())),
                server: Arc::new(Mutex::new(HostServer::new())),
                client: Arc::new(Mutex::new(ClientConnection::new())),
                discovered_peers: Arc::new(Mutex::new(Vec::new())),
                pairing_state: Arc::new(Mutex::new(PairingState::Idle)),
                pairing_code: Arc::new(Mutex::new(None)),
                pairing_link: Arc::new(Mutex::new(None)),
                settings: Arc::new(Mutex::new(settings_store)),
                api_proxy: Arc::new(Mutex::new(ApiProxyHandle::new())),
                orchestrator: Arc::new(crate::orchestrator::Orchestrator::new(data_dir.clone())),
                active_tunnel_url: Arc::new(Mutex::new(None)),
                prima_manager: Arc::new(Mutex::new(crate::prima::PrimaManager::new())),
                active_chat_cancel: Arc::new(Mutex::new(None)),
            };
            app.manage(state);

            // Auto-start API proxy if enabled
            let settings_for_proxy = {
                let ss = app.state::<AppState>();
                let store = ss.settings.blocking_lock();
                store.get()
            };
            if settings_for_proxy.api_proxy_enabled {
                let proxy_state = app.state::<AppState>().api_proxy.clone();
                let client_state = app.state::<AppState>().client.clone();
                let port = settings_for_proxy.api_proxy_port;
                let key = settings_for_proxy.api_proxy_key.clone();
                let settings_state = app.state::<AppState>().settings.clone();
                tauri::async_runtime::spawn(async move {
                    let mut proxy = proxy_state.lock().await;
                    if let Err(e) = proxy.start(port, key, client_state, settings_state).await {
                        log::error!("Failed to auto-start API proxy: {}", e);
                    }
                });
            }

            // System tray
            let show_item = MenuItemBuilder::with_id("show", "Open Vant").build(app)?;
            let kill_item = MenuItemBuilder::with_id("kill_all", "Kill All Sessions").build(app)?;
            let quit_item = MenuItemBuilder::with_id("quit", "Quit").build(app)?;

            let menu = MenuBuilder::new(app)
                .items(&[&show_item, &kill_item, &quit_item])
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
                    "kill_all" => {
                        let app = app.clone();
                        tauri::async_runtime::spawn(async move {
                            if let Some(state) = app.try_state::<AppState>() {
                                let mut server = state.server.lock().await;
                                server.stop().await;
                            }
                        });
                    }
                    "quit" => {
                        let _ = crate::integrations::restore_all_integrations();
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

            if let Some(window) = app.get_webview_window("main") {
                apply_window_accent_dwm(&window, "#8b5cf6");
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            // Discovery
            get_discovered_peers,
            start_discovery,
            stop_discovery,
            // Pairing
            get_pairing_state,
            initiate_pairing,
            confirm_pairing,
            generate_pairing_code,
            submit_pairing_code,
            generate_pairing_link,
            // Peer management
            get_paired_devices,
            revoke_device,
            remove_device,
            // Host
            start_hosting,
            is_hosting,
            stop_hosting,
            get_active_sessions,
            kill_session,
            kill_all_sessions,
            get_active_tunnel_url,
            start_quick_tunnel,
            stop_quick_tunnel,
            // Client
            connect_to_host,
            connect_to_url,
            disconnect_from_host,
            send_chat_message,
            stop_chat_generation,
            generate_image_prompt,
            get_connection_status,
            get_available_models,
            get_remote_models,
            // Ollama
            get_ollama_status,
            start_ollama,
            pull_model,
            swap_model,
            // Identity
            get_identity_info,
            // Settings
            get_settings,
            save_settings,
            // API Proxy
            start_api_proxy,
            stop_api_proxy,
            get_api_proxy_status,
            ensure_service_tunnel_port,
            get_host_sys_stats,
            get_local_ip,
            // Docker & GPU
            get_docker_status,
            detect_gpu_hardware,
            // Orchestrator Catalog
            list_recipes,
            get_service_states,
            install_and_run_service,
            stop_service,
            refresh_service_status,
            get_service_logs,
            check_service_health,
            // RBAC
            update_peer_role,
            generate_peer_api_token,
            rename_device,
            // Window Accent Theme
            set_window_accent,
            // Vant Integrations & Aliases
            vant_list_integrations,
            vant_list_active_backups,
            vant_restore_integrations,
            vant_launch_integration,
            open_external_url,
            vant_list_model_aliases,
            vant_set_model_alias,
            vant_remove_model_alias,
            // prima.cpp Distributed Cluster
            prima_detect_environment,
            prima_generate_cluster_plan,
            prima_start_head,
            prima_stop_head,
            prima_get_logs,
            get_tunnel_qr_data_url,
        ])
        .build(tauri::generate_context!())
        .expect("failed to build application")
        .run(|_app_handle, event| {
            if matches!(
                event,
                tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit
            ) {
                let _ = crate::integrations::restore_all_integrations();
            }
        });
}
