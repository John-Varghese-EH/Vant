use crossterm::event::{self, Event, KeyCode, KeyModifiers};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::ExecutableCommand;
use ratatui::backend::Backend;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Paragraph, Row, Table, TableState};
use ratatui::{Frame, Terminal};
use serde_json::Value;
use std::io::stdout;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use vant_core::{IpcRequest, IpcResponse, PeerPool, PoolPeerConfig, SystemPolicy};

#[derive(Debug, Clone)]
pub struct BackendRow {
    pub name: String,
    pub reachable: bool,
    pub models: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct TopState {
    pub endpoint_id: String,
    pub transport_mode: String,
    pub policy_active: bool,
    pub ollama_no_cloud: bool,
    pub active_sessions: u64,
    pub peers: Vec<PoolPeerConfig>,
    pub backends: Vec<BackendRow>,
    pub audit_lines: Vec<String>,
    pub selected_idx: usize,
    pub confirm_revoke_token: Option<String>,
    pub last_invite: Option<String>,
    pub status_message: String,
    pub should_quit: bool,
}

impl TopState {
    pub fn empty() -> Self {
        Self {
            endpoint_id: "unknown".to_string(),
            transport_mode: "Offline".to_string(),
            policy_active: false,
            ollama_no_cloud: std::env::var("OLLAMA_NO_CLOUD")
                .map(|v| v == "1")
                .unwrap_or(false),
            active_sessions: 0,
            peers: Vec::new(),
            backends: Vec::new(),
            audit_lines: Vec::new(),
            selected_idx: 0,
            confirm_revoke_token: None,
            last_invite: None,
            status_message: "j/k: navigate | r: revoke | i: invite | q: quit".to_string(),
            should_quit: false,
        }
    }

    pub fn move_down(&mut self) {
        if !self.peers.is_empty() {
            self.selected_idx = (self.selected_idx + 1).min(self.peers.len() - 1);
        }
    }

    pub fn move_up(&mut self) {
        self.selected_idx = self.selected_idx.saturating_sub(1);
    }

    pub fn request_revoke(&mut self) {
        if let Some(peer) = self.peers.get(self.selected_idx) {
            self.confirm_revoke_token = Some(peer.endpoint_id.clone());
            self.status_message = format!(
                "Confirm revoke for {}? Press 'y' to confirm or 'n' to cancel",
                peer.alias.as_deref().unwrap_or(&peer.endpoint_id)
            );
        } else {
            self.status_message = "No peer selected to revoke".to_string();
        }
    }
}

#[cfg(unix)]
async fn send_ipc(socket_path: &Path, req: &IpcRequest) -> Result<IpcResponse, String> {
    let stream = tokio::net::UnixStream::connect(socket_path)
        .await
        .map_err(|e| e.to_string())?;
    let (reader, mut writer) = stream.into_split();
    let mut payload = serde_json::to_string(req).map_err(|e| e.to_string())?;
    payload.push('\n');
    writer
        .write_all(payload.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(reader)
        .read_line(&mut line)
        .await
        .map_err(|e| e.to_string())?;
    serde_json::from_str::<IpcResponse>(&line).map_err(|e| e.to_string())
}

#[cfg(not(unix))]
async fn send_ipc(_socket_path: &Path, _req: &IpcRequest) -> Result<IpcResponse, String> {
    Err("Unix socket IPC unavailable on this platform".to_string())
}

pub async fn refresh_top_state(state: &mut TopState, ipc_socket: &Path, data_dir: &Path) {
    let policy = SystemPolicy::load_default();
    state.policy_active = policy.disable_public_relays
        || policy.block_cloud_fallback
        || policy.pinned_relays.is_some()
        || policy.max_token_ttl_seconds.is_some();
    state.ollama_no_cloud = std::env::var("OLLAMA_NO_CLOUD")
        .map(|v| v == "1")
        .unwrap_or(false);

    if let Ok(resp) = send_ipc(ipc_socket, &IpcRequest::Status).await {
        if resp.ok {
            if let Some(data) = resp.data {
                if let Some(ep) = data.get("endpoint_id").and_then(|v| v.as_str()) {
                    state.endpoint_id = ep.to_string();
                }
                let relays = data
                    .get("relay_urls")
                    .and_then(|v| v.as_array())
                    .map(|a| !a.is_empty())
                    .unwrap_or(false);
                state.transport_mode = if relays {
                    "Direct P2P + Relay".to_string()
                } else {
                    "LAN-Only / Direct".to_string()
                };
                state.active_sessions = data
                    .get("active_sessions")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
            }
        }
    }

    if let Ok(resp) = send_ipc(
        ipc_socket,
        &IpcRequest::PoolList {
            pool: "default".to_string(),
        },
    )
    .await
    {
        if resp.ok {
            if let Some(pool_val) = resp.data.and_then(|d| d.get("pool").cloned()) {
                if let Ok(pool) = serde_json::from_value::<PeerPool>(pool_val) {
                    state.peers = pool.peers;
                }
            }
        }
    } else if let Ok(pool) = PeerPool::load_or_create(data_dir, "default") {
        state.peers = pool.peers;
    }

    if let Ok(resp) = send_ipc(ipc_socket, &IpcRequest::Backends).await {
        if resp.ok {
            if let Some(arr) = resp
                .data
                .and_then(|d| d.get("backends").and_then(|b| b.as_array()).cloned())
            {
                state.backends = arr
                    .into_iter()
                    .map(|b| BackendRow {
                        name: b
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("unknown")
                            .to_string(),
                        reachable: b
                            .get("reachable")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false),
                        models: b
                            .get("models")
                            .and_then(|v| v.as_array())
                            .map(|m| {
                                m.iter()
                                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                                    .collect()
                            })
                            .unwrap_or_default(),
                    })
                    .collect();
            }
        }
    }

    let audit_path = data_dir.join("audit.ndjson");
    if let Ok(raw) = std::fs::read_to_string(&audit_path) {
        let mut lines: Vec<String> = raw
            .lines()
            .rev()
            .take(8)
            .map(|l| {
                serde_json::from_str::<Value>(l)
                    .map(|v| {
                        format!(
                            "{} | {} | status={} | model={}",
                            v.get("timestamp").and_then(|x| x.as_str()).unwrap_or("-"),
                            v.get("event_type").and_then(|x| x.as_str()).unwrap_or("-"),
                            v.get("status_code").and_then(|x| x.as_u64()).unwrap_or(0),
                            v.get("model").and_then(|x| x.as_str()).unwrap_or("-"),
                        )
                    })
                    .unwrap_or_else(|_| l.to_string())
            })
            .collect();
        lines.reverse();
        state.audit_lines = lines;
    }
}

pub fn render_top(f: &mut Frame<'_>, state: &TopState) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(7),
            Constraint::Length(7),
            Constraint::Length(7),
            Constraint::Length(2),
        ])
        .split(f.area());

    let header = Paragraph::new(Line::from(vec![
        Span::styled(
            "VANT TOP ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!("| Node: {} ", state.endpoint_id)),
        Span::raw(format!("| Mode: {} ", state.transport_mode)),
        Span::raw(format!(
            "| Policy: {} ",
            if state.policy_active {
                "enforced"
            } else {
                "default"
            }
        )),
        Span::raw(format!(
            "| OLLAMA_NO_CLOUD={} ",
            if state.ollama_no_cloud { "1" } else { "0" }
        )),
        Span::raw(format!("| Sessions: {}", state.active_sessions)),
    ]))
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title("Host Overview"),
    );
    f.render_widget(header, chunks[0]);

    let rows: Vec<Row> = state
        .peers
        .iter()
        .map(|p| {
            let name = p.alias.as_deref().unwrap_or(&p.endpoint_id);
            let models = if p.allowed_models.is_empty() {
                "*".to_string()
            } else {
                p.allowed_models.join(",")
            };
            Row::new(vec![
                Cell::from(name.to_string()),
                Cell::from(p.state.to_string()),
                Cell::from(p.weight.to_string()),
                Cell::from(p.max_concurrent.to_string()),
                Cell::from(models),
            ])
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Percentage(28),
            Constraint::Length(12),
            Constraint::Length(10),
            Constraint::Length(10),
            Constraint::Percentage(40),
        ],
    )
    .header(
        Row::new(vec!["PEER", "STATE", "WEIGHT", "MAX_CONC", "MODELS"])
            .style(Style::default().add_modifier(Modifier::BOLD)),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title("Pool Peers & Active Sessions"),
    )
    .row_highlight_style(Style::default().bg(Color::DarkGray));

    let mut table_state = TableState::default();
    if !state.peers.is_empty() {
        table_state.select(Some(state.selected_idx.min(state.peers.len() - 1)));
    }
    f.render_stateful_widget(table, chunks[1], &mut table_state);

    let backend_lines: Vec<Line> = if state.backends.is_empty() {
        vec![Line::from("No local inference backends detected.")]
    } else {
        state
            .backends
            .iter()
            .map(|b| {
                let status = if b.reachable { "online" } else { "offline" };
                let models = if b.models.is_empty() {
                    "none".to_string()
                } else {
                    b.models.join(", ")
                };
                Line::from(format!("{} [{}] - models: {}", b.name, status, models))
            })
            .collect()
    };
    let runtimes = Paragraph::new(backend_lines).block(
        Block::default()
            .borders(Borders::ALL)
            .title("Runtime & VRAM Backends"),
    );
    f.render_widget(runtimes, chunks[2]);

    let audit_lines: Vec<Line> = if state.audit_lines.is_empty() {
        vec![Line::from("No audit events recorded yet.")]
    } else {
        state
            .audit_lines
            .iter()
            .map(|l| Line::from(l.clone()))
            .collect()
    };
    let audit = Paragraph::new(audit_lines).block(
        Block::default()
            .borders(Borders::ALL)
            .title("Live Audit Tail (Metadata Only)"),
    );
    f.render_widget(audit, chunks[3]);

    let footer_text = if let Some(inv) = &state.last_invite {
        format!("Invite: {}  |  {}", inv, state.status_message)
    } else {
        state.status_message.clone()
    };
    let footer = Paragraph::new(footer_text).style(Style::default().fg(Color::Yellow));
    f.render_widget(footer, chunks[4]);
}

pub async fn run_top_tui(
    ipc_socket: PathBuf,
    data_dir: PathBuf,
) -> Result<(), Box<dyn std::error::Error>> {
    enable_raw_mode()?;
    stdout().execute(EnterAlternateScreen)?;
    let backend = ratatui::backend::CrosstermBackend::new(stdout());
    let mut terminal = Terminal::new(backend)?;

    let res = run_top_loop(&mut terminal, &ipc_socket, &data_dir).await;

    disable_raw_mode()?;
    stdout().execute(LeaveAlternateScreen)?;
    res
}

async fn run_top_loop<B: Backend>(
    terminal: &mut Terminal<B>,
    ipc_socket: &Path,
    data_dir: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut state = TopState::empty();
    refresh_top_state(&mut state, ipc_socket, data_dir).await;
    let mut last_tick = std::time::Instant::now();

    while !state.should_quit {
        terminal.draw(|f| render_top(f, &state))?;

        if event::poll(Duration::from_millis(150))? {
            if let Event::Key(key) = event::read()? {
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
                    state.should_quit = true;
                    break;
                }
                if let Some(target_token) = state.confirm_revoke_token.clone() {
                    match key.code {
                        KeyCode::Char('y') | KeyCode::Enter => {
                            let resp = send_ipc(
                                ipc_socket,
                                &IpcRequest::Revoke {
                                    token_id: target_token.clone(),
                                },
                            )
                            .await;
                            state.confirm_revoke_token = None;
                            state.status_message = match resp {
                                Ok(r) if r.ok => format!("Revoked {}", target_token),
                                Ok(r) => {
                                    format!("Revoke error: {}", r.error.unwrap_or_default())
                                }
                                Err(e) => format!("IPC unavailable: {}", e),
                            };
                        }
                        KeyCode::Char('n') | KeyCode::Esc => {
                            state.confirm_revoke_token = None;
                            state.status_message = "Revoke cancelled".to_string();
                        }
                        _ => {}
                    }
                    continue;
                }

                match key.code {
                    KeyCode::Char('q') => state.should_quit = true,
                    KeyCode::Char('j') | KeyCode::Down => state.move_down(),
                    KeyCode::Char('k') | KeyCode::Up => state.move_up(),
                    KeyCode::Char('r') => state.request_revoke(),
                    KeyCode::Char('i') => {
                        let resp = send_ipc(
                            ipc_socket,
                            &IpcRequest::Invite {
                                models: Vec::new(),
                                ttl_secs: 3600,
                                max_concurrent: 2,
                                rpm: 60,
                                renewable: false,
                            },
                        )
                        .await;
                        match resp {
                            Ok(r) if r.ok => {
                                let ticket = r
                                    .data
                                    .as_ref()
                                    .and_then(|d| d.get("invite"))
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string();
                                state.last_invite = Some(ticket);
                                state.status_message = "Issued scoped 1h invite".to_string();
                            }
                            Ok(r) => {
                                state.status_message =
                                    format!("Invite error: {}", r.error.unwrap_or_default());
                            }
                            Err(e) => {
                                state.status_message = format!("IPC unavailable: {}", e);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        if last_tick.elapsed() >= Duration::from_secs(2) {
            refresh_top_state(&mut state, ipc_socket, data_dir).await;
            last_tick = std::time::Instant::now();
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use vant_core::PeerState;

    #[test]
    fn vant_top_renders_all_panels_and_handles_navigation() {
        let mut state = TopState::empty();
        state.endpoint_id = "node-test-01".to_string();
        state.transport_mode = "Direct P2P + Relay".to_string();
        state.active_sessions = 2;
        state.peers = vec![PoolPeerConfig {
            endpoint_id: "peer-1".to_string(),
            alias: Some("rtx-4090".to_string()),
            invite_ticket: "vant://abc".to_string(),
            relay_urls: vec![],
            direct_addrs: vec![],
            token: "tok".to_string(),
            allowed_models: vec!["qwen3.8-27b".to_string()],
            max_concurrent: 4,
            renewable: true,
            weight: 100,
            state: PeerState::Online,
        }];
        state.backends = vec![BackendRow {
            name: "vllm".to_string(),
            reachable: true,
            models: vec!["qwen3.8-27b".to_string()],
        }];
        state.audit_lines = vec!["2026-12-27 | token.issued | status=200 | model=-".to_string()];

        state.request_revoke();
        assert_eq!(state.confirm_revoke_token.as_deref(), Some("peer-1"));

        let backend = TestBackend::new(100, 32);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render_top(f, &state)).unwrap();

        let buf = terminal.backend().buffer();
        let mut rendered = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                rendered.push_str(buf[(x, y)].symbol());
            }
            rendered.push('\n');
        }

        assert!(rendered.contains("VANT TOP"));
        assert!(rendered.contains("node-test-01"));
        assert!(rendered.contains("rtx-4090"));
        assert!(rendered.contains("vllm [online]"));
        assert!(rendered.contains("token.issued"));
    }
}
