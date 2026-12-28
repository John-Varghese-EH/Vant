mod env;
mod mcp;
#[cfg(feature = "tui")]
mod top;
mod upgrade;

use clap::{Args, Parser, Subcommand};
use env::{
    apply_config, preview_config_contents, render_shell_exports, restore_config, EnvTarget,
    ShellKind,
};
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::RwLock;
use vant_core::{AccessToken, NodeIdentity, RevocationStore, VantInvite};
use vant_net::{IrohConfig, IrohTransport, RelayConfig};
use vant_runtime::{
    bind_coordinator_worker_tunnel, bind_rpc_endpoint, format_llama_server_rpc_args,
    serve_rpc_worker, spawn_local_rpc_server,
};

#[derive(Parser, Debug)]
#[command(
    name = "vant",
    version,
    about = "Vant Remote GPU Sharing & Coding-Agent Gateway CLI"
)]
struct Cli {
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Start or print instructions for the headless vantd service or split coordinator
    Serve {
        #[arg(long, default_value = "default")]
        relay: String,
        #[arg(long, default_value = "ollama")]
        backend: String,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        lan_discovery: bool,
        /// Comma-separated Worker vant:// invites for distributed llama.cpp RPC split
        #[arg(long, default_value = "")]
        split_workers: String,
        /// Model path for llama-server in split-compute mode
        #[arg(long, default_value = "model.gguf")]
        model: String,
        /// Print llama-server --rpc command without launching the binary
        #[arg(long, default_value_t = false)]
        dry_run: bool,
    },
    /// Run a distributed split-compute RPC Worker node over iroh QUIC
    Worker {
        /// Local loopback port of llama.cpp rpc-server
        #[arg(long, default_value_t = 50052)]
        rpc_port: u16,
        /// Optional rpc-server binary to spawn on 127.0.0.1:<rpc_port>
        #[arg(long)]
        spawn_rpc_server: Option<String>,
        #[arg(long, default_value = "default")]
        relay: String,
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
    Revoke { token_id: String },
    /// Connect to a remote Vant host using a vant:// invite ticket
    Connect {
        invite_ticket: String,
        #[arg(long, default_value = "default")]
        relay: String,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        lan_discovery: bool,
        /// Require verified hardware TEE attestation (Tier 3) before sending any prompt bytes
        #[arg(long, default_value_t = false)]
        require_tee_attestation: bool,
    },
    /// Authenticate via corporate OIDC/SSO (requires enterprise feature)
    Login {
        /// OIDC issuer URL (e.g. https://login.microsoftonline.com/<tenant>/v2.0)
        #[arg(long)]
        oidc: String,
        /// OAuth 2.0 client ID
        #[arg(long, default_value = "vant-cli")]
        client_id: String,
        /// Loopback redirect URI for PKCE flow
        #[arg(long, default_value = "http://127.0.0.1:49152/callback")]
        redirect_uri: String,
        /// Use OAuth 2.0 Device Authorization Grant for headless SSH hosts
        #[arg(long, default_value_t = false)]
        device_code: bool,
    },
    /// Configure coding-agent environment (opt-in --dry-run, --shell, --apply, or restore)
    Env {
        /// Target tool (claude, codex, cursor, opencode) or 'restore'
        action_or_tool: String,
        /// Target tool when first argument is 'restore'
        target: Option<String>,
        #[arg(long, default_value_t = 11434)]
        port: u16,
        #[arg(long, default_value = "qwen2.5-coder:32b")]
        model: String,
        /// Print proposed config diff without touching disk
        #[arg(long, default_value_t = false)]
        dry_run: bool,
        /// Print shell export statements (bash, zsh, fish, powershell)
        #[arg(long)]
        shell: Option<String>,
        /// Write config after saving a timestamped backup
        #[arg(long, default_value_t = false)]
        apply: bool,
    },
    /// Show local vantd daemon status
    Status,
    /// Manage multi-host GPU compute pools
    Pool {
        #[command(subcommand)]
        action: PoolCommands,
    },
    /// Run a native JSON-RPC 2.0 MCP server over stdio
    Mcp(McpArgs),
    /// Launch real-time terminal dashboard for GPU hosts and pools
    Top,
    /// Query FinOps usage ledger and generate chargeback reports (enterprise)
    Usage {
        #[command(subcommand)]
        action: UsageCommands,
    },
    /// Verify and apply a release upgrade from GitHub Releases
    Upgrade {
        /// Check for updates without downloading or swapping binaries
        #[arg(long, default_value_t = false)]
        check: bool,
        /// Target release tag (e.g. v2.0.1)
        #[arg(long)]
        version: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
enum UsageCommands {
    /// Aggregate usage records from the SQLite ledger
    Report {
        /// Time window (e.g. 24h, 7d, 30d)
        #[arg(long, default_value = "30d")]
        since: String,
        /// Grouping dimension (user, group, model)
        #[arg(long, default_value = "model")]
        group_by: String,
        /// Output format (table, json, csv)
        #[arg(long, default_value = "table")]
        format: String,
        /// Optional TOML rate card for cost estimation
        #[arg(long)]
        rate_card: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
enum PoolCommands {
    /// Add a host invite ticket to a named pool
    Add {
        invite_ticket: String,
        #[arg(long, default_value = "default")]
        pool: String,
        #[arg(long, default_value_t = 100)]
        weight: u32,
        #[arg(long)]
        alias: Option<String>,
    },
    /// List peers in a pool
    Ls {
        #[arg(long, default_value = "default")]
        pool: String,
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Remove a peer from a pool by endpoint_id or alias
    Rm {
        endpoint_id_or_alias: String,
        #[arg(long, default_value = "default")]
        pool: String,
    },
}

#[derive(Args, Debug)]
struct McpArgs {
    /// Enable mutating tools such as vant_create_invite
    #[arg(long, default_value_t = false)]
    allow_mutations: bool,
    /// Pool name inspected by MCP tools
    #[arg(long, default_value = "default")]
    pool: String,
    /// Local proxy port reported by vant_node_health
    #[arg(long, default_value_t = 11434)]
    proxy_port: u16,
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
    let secs: i64 = trimmed
        .parse()
        .map_err(|_| format!("invalid ttl '{}'", raw))?;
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
            split_workers,
            model,
            dry_run,
        } => {
            let invites: Vec<String> = split_workers
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();

            if invites.is_empty() {
                println!(
                    "Start headless daemon with:\n  vantd --relay {} --backend {} --lan-discovery {}",
                    relay, backend, lan_discovery
                );
            } else {
                let identity = NodeIdentity::load_or_create(Some(&data_dir))?;
                let coord_ep = bind_rpc_endpoint(&identity, &parse_relay_config(&relay)).await?;
                let mut bindings = Vec::new();
                let mut addrs = Vec::new();
                for ticket in &invites {
                    let invite = VantInvite::decode(ticket)?;
                    let binding = bind_coordinator_worker_tunnel(&coord_ep, &invite).await?;
                    println!(
                        "Connected RPC worker -> local {} (RTT: {}ms)",
                        binding.local_addr, binding.rtt_ms
                    );
                    addrs.push(binding.local_addr);
                    bindings.push(binding);
                }
                let args = format_llama_server_rpc_args(&model, &addrs, 8080);
                println!("llama-server {}", args.join(" "));
                if !dry_run {
                    println!("Coordinator tunnels active. Press Ctrl+C to stop.");
                    tokio::signal::ctrl_c().await?;
                }
                drop(bindings);
                coord_ep.close().await;
            }
        }
        Commands::Worker {
            rpc_port,
            spawn_rpc_server,
            relay,
        } => {
            let identity = Arc::new(NodeIdentity::load_or_create(Some(&data_dir))?);
            let _child = if let Some(bin) = spawn_rpc_server {
                Some(spawn_local_rpc_server(&bin, rpc_port)?)
            } else {
                None
            };
            let ep = bind_rpc_endpoint(&identity, &parse_relay_config(&relay)).await?;
            let rev_path = data_dir.join("revoked_tokens.json");
            let revocations = Arc::new(RwLock::new(RevocationStore::load_or_create(&rev_path)?));
            println!("Vant RPC Worker listening on iroh EndpointId {}", ep.id());
            println!(
                "Bridging authenticated /vant/rpc/2 streams to 127.0.0.1:{}",
                rpc_port
            );
            let task = tokio::spawn(serve_rpc_worker(
                ep.clone(),
                identity,
                revocations,
                rpc_port,
            ));
            tokio::signal::ctrl_c().await?;
            task.abort();
            ep.close().await;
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
            require_tee_attestation,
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
            if require_tee_attestation {
                #[cfg(feature = "enterprise")]
                {
                    let attestor = vant_enterprise::ConsumerHostAttestor;
                    let verifier = vant_enterprise::Ed25519TeeVerifier::verifier_only(
                        vant_enterprise::TeePlatform::NvidiaHopperBlackwellCc,
                        identity.signing_key.verifying_key(),
                    );
                    let nonce = vant_enterprise::random_nonce();
                    if let Err(err) =
                        vant_enterprise::verify_host_tee_before_prompt(&attestor, &verifier, &nonce)
                            .await
                    {
                        drop(client);
                        transport.close().await;
                        return Err(
                            format!("TEE attestation gate aborted connection: {}", err).into()
                        );
                    }
                }
                #[cfg(not(feature = "enterprise"))]
                {
                    drop(client);
                    transport.close().await;
                    return Err(
                        "--require-tee-attestation requires compiling vant-cli with --features enterprise"
                            .into(),
                    );
                }
            }
            println!("Authenticated with host {}", client.server_peer_id);
            println!("Session ID:      {}", client.session_id);
            println!("Connection Type: {}", client.path_kind);
            println!("Latency:         {}ms", client.rtt_ms);
            drop(client);
            transport.close().await;
        }
        Commands::Login {
            oidc,
            client_id,
            redirect_uri,
            device_code,
        } => {
            #[cfg(feature = "enterprise")]
            {
                let discovery = vant_enterprise::OidcDiscovery::fetch(&oidc).await?;
                if device_code {
                    let endpoint = discovery
                        .device_authorization_endpoint
                        .as_deref()
                        .ok_or("OIDC provider does not expose device_authorization_endpoint")?;
                    let resp = vant_enterprise::request_device_code(endpoint, &client_id).await?;
                    println!("Verification URI: {}", resp.verification_uri);
                    println!("User Code:        {}", resp.user_code);
                    if let Some(interval) = resp.interval {
                        println!("Poll Interval:    {}s", interval);
                    }
                } else {
                    let pkce = vant_enterprise::PkceChallenge::generate();
                    let state = pkce.code_challenge.clone();
                    let auth_url = pkce.build_authorize_url(
                        &discovery.authorization_endpoint,
                        &client_id,
                        &redirect_uri,
                        &state,
                    )?;
                    println!("Open this URL in your browser to authenticate:");
                    println!("{}", auth_url);
                    println!("PKCE State: {}", state);
                }
            }
            #[cfg(not(feature = "enterprise"))]
            {
                let _ = (oidc, client_id, redirect_uri, device_code);
                return Err(
                    "vant login --oidc requires compiling vant-cli with --features enterprise"
                        .into(),
                );
            }
        }
        Commands::Env {
            action_or_tool,
            target,
            port,
            model,
            dry_run,
            shell,
            apply,
        } => {
            let home_dir = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));

            if action_or_tool.eq_ignore_ascii_case("restore") {
                let raw_target =
                    target.ok_or("Usage: vant env restore <claude|codex|cursor|opencode>")?;
                let parsed = EnvTarget::parse(&raw_target)?;
                let restored_path = restore_config(parsed, &home_dir, &data_dir)?;
                println!(
                    "Restored original configuration at {}",
                    restored_path.display()
                );
                return Ok(());
            }

            let parsed_target = EnvTarget::parse(&action_or_tool)?;
            let api_key = vant_proxy::security::load_or_create_local_api_key(Some(&data_dir))?;

            if let Some(shell_name) = shell {
                let sk = ShellKind::parse(&shell_name)?;
                println!(
                    "{}",
                    render_shell_exports(parsed_target, port, &api_key, sk)
                );
            } else if apply {
                let (written, backup) =
                    apply_config(parsed_target, &home_dir, &data_dir, port, &api_key, &model)?;
                println!("Applied Vant config to {}", written.display());
                println!("Saved backup to {}", backup.display());
            } else {
                let _ = dry_run;
                let (path, content) =
                    preview_config_contents(parsed_target, &home_dir, port, &api_key, &model)?;
                println!("[dry-run] Target file: {}\n{}", path.display(), content);
            }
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
        Commands::Pool { action } => match action {
            PoolCommands::Add {
                invite_ticket,
                pool,
                weight,
                alias,
            } => {
                let invite = VantInvite::decode(&invite_ticket)?;
                let mut loaded = vant_core::PeerPool::load_or_create(&data_dir, &pool)?;
                loaded.add_or_update(vant_core::PoolPeerConfig {
                    endpoint_id: invite.endpoint_id.clone(),
                    alias: alias.clone(),
                    invite_ticket,
                    relay_urls: invite.relay_urls,
                    direct_addrs: invite.direct_addrs,
                    token: invite.token,
                    allowed_models: Vec::new(),
                    max_concurrent: 4,
                    renewable: false,
                    weight,
                    state: vant_core::PeerState::Online,
                });
                loaded.save(&data_dir)?;
                println!(
                    "Added peer {} (weight {}) to pool '{}'",
                    alias.unwrap_or(invite.endpoint_id),
                    weight,
                    pool
                );
            }
            PoolCommands::Ls { pool, json } => {
                let loaded = vant_core::PeerPool::load_or_create(&data_dir, &pool)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&loaded)?);
                } else if loaded.peers.is_empty() {
                    println!("Pool '{}' has no peers.", pool);
                } else {
                    println!(
                        "{:<18} {:<10} {:<8} {:<8} MODELS",
                        "PEER", "STATE", "WEIGHT", "MAX_CONC"
                    );
                    for p in &loaded.peers {
                        let name = p.alias.as_deref().unwrap_or(&p.endpoint_id);
                        let short_name: String = name.chars().take(16).collect();
                        let models = if p.allowed_models.is_empty() {
                            "*".to_string()
                        } else {
                            p.allowed_models.join(",")
                        };
                        println!(
                            "{:<18} {:<10} {:<8} {:<8} {}",
                            short_name, p.state, p.weight, p.max_concurrent, models
                        );
                    }
                }
            }
            PoolCommands::Rm {
                endpoint_id_or_alias,
                pool,
            } => {
                let mut loaded = vant_core::PeerPool::load_or_create(&data_dir, &pool)?;
                let removed = loaded.remove(&endpoint_id_or_alias)?;
                loaded.save(&data_dir)?;
                println!("Removed peer {} from pool '{}'", removed.endpoint_id, pool);
            }
        },
        Commands::Mcp(args) => {
            let ipc_socket = if cfg!(windows) {
                PathBuf::from(r"\\.\pipe\vantd")
            } else if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR") {
                PathBuf::from(runtime_dir).join("vantd.sock")
            } else {
                data_dir.join("vantd.sock")
            };
            let ctx = mcp::McpContext {
                data_dir: data_dir.clone(),
                ipc_socket,
                proxy_port: args.proxy_port,
                pool_name: args.pool,
                allow_mutations: args.allow_mutations,
            };
            let stdin = tokio::io::BufReader::new(tokio::io::stdin());
            let stdout = tokio::io::stdout();
            mcp::run_mcp_stdio(stdin, stdout, ctx).await?;
        }
        Commands::Top => {
            #[cfg(feature = "tui")]
            {
                let ipc_socket = if cfg!(windows) {
                    PathBuf::from(r"\\.\pipe\vantd")
                } else if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR") {
                    PathBuf::from(runtime_dir).join("vantd.sock")
                } else {
                    data_dir.join("vantd.sock")
                };
                top::run_top_tui(ipc_socket, data_dir).await?;
            }
            #[cfg(not(feature = "tui"))]
            {
                return Err("vant top requires compiling vant-cli with the 'tui' feature".into());
            }
        }
        Commands::Usage { action } => match action {
            UsageCommands::Report {
                since,
                group_by,
                format,
                rate_card,
            } => {
                #[cfg(feature = "enterprise")]
                {
                    let dur = parse_duration_str(&since)?;
                    let since_unix = (chrono::Utc::now() - dur).timestamp();
                    let gb = vant_enterprise::GroupBy::parse(&group_by)?;
                    let fmt = vant_enterprise::ReportFormat::parse(&format)?;
                    let rc = match rate_card {
                        Some(path) => Some(vant_enterprise::RateCard::load_from_path(path)?),
                        None => None,
                    };
                    let ledger = vant_enterprise::UsageLedger::open(data_dir.join("usage.db"))?;
                    let rows = ledger.query_report(since_unix, gb, rc.as_ref())?;
                    let output = vant_enterprise::format_report(&rows, fmt)?;
                    println!("{}", output);
                }
                #[cfg(not(feature = "enterprise"))]
                {
                    let _ = (since, group_by, format, rate_card);
                    return Err(
                        "vant usage requires compiling vant-cli with --features enterprise".into(),
                    );
                }
            }
        },
        Commands::Upgrade { check, version } => {
            upgrade::run_upgrade(check, version).await?;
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

        assert_eq!(
            parse_duration_str("4h").unwrap(),
            chrono::Duration::hours(4)
        );
        assert_eq!(
            parse_duration_str("30m").unwrap(),
            chrono::Duration::minutes(30)
        );
    }
}
