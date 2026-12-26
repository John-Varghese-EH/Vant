use clap::{Parser, Subcommand};
use serde::Deserialize;
use std::path::PathBuf;
use vant_core::{AccessToken, NodeIdentity, RevocationStore, VantInvite};
use vant_net::{IrohConfig, IrohTransport, RelayConfig};

#[derive(Parser, Debug)]
#[command(name = "vant", version, about = "Vant Remote GPU Sharing & Coding-Agent Gateway CLI")]
struct Cli {
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Start or print instructions for the headless vantd service
    Serve {
        #[arg(long, default_value = "default")]
        relay: String,
        #[arg(long, default_value = "ollama")]
        backend: String,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        lan_discovery: bool,
    },
    /// Issue a capability-scoped vant:// invite ticket
    Invite {
        /// Comma-separated list of allowed models (empty = all)
        #[arg(long, default_value = "")]
        models: String,
        /// Invite lifetime (e.g. 30m, 4h, 7d)
        #[arg(long, default_value = "4h")]
        ttl: String,
        /// Maximum concurrent streams for this token
        #[arg(long, default_value_t = 4)]
        max_concurrent: u32,
        /// Requests-per-minute limit
        #[arg(long, default_value_t = 60)]
        rpm: u32,
        /// Allow token rotation before expiry
        #[arg(long, default_value_t = false)]
        renewable: bool,
    },
    /// Revoke an issued token_id immediately
    Revoke {
        token_id: String,
    },
    /// Connect to a remote Vant host using a vant:// invite ticket
    Connect {
        invite_ticket: String,
        #[arg(long, default_value = "default")]
        relay: String,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        lan_discovery: bool,
    },
    /// Print shell environment exports for coding agents
    Env {
        /// Tool name: claude, codex, opencode, aider
        tool: String,
        #[arg(long, default_value_t = 11434)]
        port: u16,
    },
    /// Show local vantd daemon status
    Status,
}

#[derive(Deserialize)]
struct DaemonStatusHint {
    endpoint_id: String,
    relay_urls: Vec<String>,
    direct_addrs: Vec<String>,
}

fn resolve_data_dir(custom: Option<PathBuf>) -> PathBuf {
    custom.unwrap_or_else(|| {
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".vant")
    })
}

pub fn parse_duration_str(raw: &str) -> Result<chrono::Duration, String> {
    let trimmed = raw.trim();
    if let Some(num) = trimmed.strip_suffix('s') {
        let secs: i64 = num.parse().map_err(|_| format!("invalid ttl '{}'", raw))?;
        return Ok(chrono::Duration::seconds(secs));
    }
    if let Some(num) = trimmed.strip_suffix('m') {
        let mins: i64 = num.parse().map_err(|_| format!("invalid ttl '{}'", raw))?;
        return Ok(chrono::Duration::minutes(mins));
    }
    if let Some(num) = trimmed.strip_suffix('h') {
        let hours: i64 = num.parse().map_err(|_| format!("invalid ttl '{}'", raw))?;
        return Ok(chrono::Duration::hours(hours));
    }
    if let Some(num) = trimmed.strip_suffix('d') {
        let days: i64 = num.parse().map_err(|_| format!("invalid ttl '{}'", raw))?;
        return Ok(chrono::Duration::days(days));
    }
    let secs: i64 = trimmed.parse().map_err(|_| format!("invalid ttl '{}'", raw))?;
    Ok(chrono::Duration::seconds(secs))
}

fn parse_relay_config(raw: &str) -> RelayConfig {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("disabled") || trimmed.eq_ignore_ascii_case("none") {
        RelayConfig::Disabled
    } else if trimmed.eq_ignore_ascii_case("default") || trimmed.is_empty() {
        RelayConfig::Default
    } else {
        RelayConfig::Custom(
            trimmed
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
        )
    }
}

pub fn format_env_exports(tool: &str, port: u16) -> String {
    let base = format!("http://127.0.0.1:{}", port);
    match tool.trim().to_ascii_lowercase().as_str() {
        "claude" | "claude-code" => format!(
            "export ANTHROPIC_BASE_URL=\"{}\"\nexport ANTHROPIC_AUTH_TOKEN=\"vant\"\nexport ANTHROPIC_API_KEY=\"\"",
            base
        ),
        "codex" | "openai" => format!(
            "export OPENAI_BASE_URL=\"{}/v1\"\nexport OPENAI_API_KEY=\"vant\"",
            base
        ),
        _ => format!(
            "export OLLAMA_HOST=\"{}\"\nexport OPENAI_BASE_URL=\"{}/v1\"\nexport OPENAI_API_KEY=\"vant\"",
            base, base
        ),
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let data_dir = resolve_data_dir(cli.data_dir);
    std::fs::create_dir_all(&data_dir)?;

    match cli.command {
        Commands::Serve {
            relay,
            backend,
            lan_discovery,
        } => {
            println!(
                "Start headless daemon with:\n  vantd --relay {} --backend {} --lan-discovery {}",
                relay, backend, lan_discovery
            );
        }
        Commands::Invite {
            models,
            ttl,
            max_concurrent,
            rpm,
            renewable,
        } => {
            let identity = NodeIdentity::load_or_create(Some(&data_dir))?;
            let ttl_dur = parse_duration_str(&ttl)?;
            let allowed_models: Vec<String> = models
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();

            let token = AccessToken::issue(
                &identity.signing_key,
                allowed_models,
                ttl_dur,
                max_concurrent,
                rpm,
                renewable,
            );

            let status_path = data_dir.join("vantd.status.json");
            let (endpoint_id, relay_urls, direct_addrs) = if status_path.exists() {
                let raw = std::fs::read_to_string(&status_path)?;
                let hint: DaemonStatusHint = serde_json::from_str(&raw)?;
                (hint.endpoint_id, hint.relay_urls, hint.direct_addrs)
            } else {
                (identity.peer_id(), Vec::new(), Vec::new())
            };

            let invite = VantInvite {
                endpoint_id,
                relay_urls,
                direct_addrs,
                token: token.encoded.clone(),
            };

            println!("Token ID:      {}", token.claims.token_id);
            println!("Expires At:    {}", token.claims.expires_at.to_rfc3339());
            println!("Invite Ticket: {}", invite.encode());
        }
        Commands::Revoke { token_id } => {
            let rev_path = data_dir.join("revoked_tokens.json");
            let mut store = RevocationStore::load_or_create(&rev_path)?;
            store.revoke(&token_id)?;
            println!("Revoked token_id: {}", token_id);
        }
        Commands::Connect {
            invite_ticket,
            relay,
            lan_discovery,
        } => {
            let identity = NodeIdentity::load_or_create(Some(&data_dir))?;
            let invite = VantInvite::decode(&invite_ticket)?;
            let cfg = IrohConfig {
                relay: parse_relay_config(&relay),
                lan_discovery,
                keep_alive_secs: 15,
                max_idle_secs: 60,
            };
            let transport = IrohTransport::bind(&identity, cfg).await?;
            let client = transport.connect_with_invite(&invite).await?;
            println!("Authenticated with host {}", client.server_peer_id);
            println!("Session ID:      {}", client.session_id);
            println!("Connection Type: {}", client.path_kind);
            println!("Latency:         {}ms", client.rtt_ms);
            drop(client);
            transport.close().await;
        }
        Commands::Env { tool, port } => {
            println!("{}", format_env_exports(&tool, port));
        }
        Commands::Status => {
            let status_path = data_dir.join("vantd.status.json");
            if status_path.exists() {
                let raw = std::fs::read_to_string(&status_path)?;
                println!("{}", raw);
            } else {
                println!(
                    "vantd is not running (no status file at {})",
                    status_path.display()
                );
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_exports_and_ttl_parsing() {
        let claude = format_env_exports("claude", 11434);
        assert!(claude.contains("ANTHROPIC_BASE_URL=\"http://127.0.0.1:11434\""));

        let codex = format_env_exports("codex", 11434);
        assert!(codex.contains("OPENAI_BASE_URL=\"http://127.0.0.1:11434/v1\""));

        assert_eq!(parse_duration_str("4h").unwrap(), chrono::Duration::hours(4));
        assert_eq!(parse_duration_str("30m").unwrap(), chrono::Duration::minutes(30));
    }
}
