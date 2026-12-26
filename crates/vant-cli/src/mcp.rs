use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use vant_core::{IpcRequest, IpcResponse, PeerPool, SystemPolicy};

#[derive(Clone)]
pub struct McpContext {
    pub data_dir: PathBuf,
    pub ipc_socket: PathBuf,
    pub proxy_port: u16,
    pub pool_name: String,
    pub allow_mutations: bool,
}

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    #[allow(dead_code)]
    jsonrpc: Option<String>,
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Serialize)]
struct JsonRpcResponse {
    jsonrpc: &'static str,
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<JsonRpcError>,
}

#[derive(Debug, Serialize)]
struct JsonRpcError {
    code: i32,
    message: String,
}

#[cfg(unix)]
async fn query_vantd_ipc(socket_path: &Path, req: &IpcRequest) -> Result<IpcResponse, String> {
    use tokio::io::BufReader;
    use tokio::net::UnixStream;

    let stream = UnixStream::connect(socket_path)
        .await
        .map_err(|e| format!("vantd IPC unavailable at {}: {}", socket_path.display(), e))?;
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
async fn query_vantd_ipc(_socket_path: &Path, _req: &IpcRequest) -> Result<IpcResponse, String> {
    Err("Unix socket IPC is only supported on Unix platforms".to_string())
}

fn tool_definitions(allow_mutations: bool) -> Vec<Value> {
    let mut tools = vec![
        json!({
            "name": "vant_pool_status",
            "description": "Return live status of all pooled GPU hosts, connection state, weights, and concurrency limits.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pool": { "type": "string", "description": "Optional pool name (defaults to 'default')" }
                }
            }
        }),
        json!({
            "name": "vant_list_models",
            "description": "List all inference models available across local backends and pooled GPU hosts.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
        json!({
            "name": "vant_node_health",
            "description": "Inspect local proxy health, OLLAMA_NO_CLOUD=1 status, and active enterprise MDM policy overrides.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
    ];

    if allow_mutations {
        tools.push(json!({
            "name": "vant_create_invite",
            "description": "Generate a scoped, short-lived vant:// invite ticket via vantd.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "models": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Allowed model names"
                    },
                    "ttl_secs": {
                        "type": "integer",
                        "minimum": 60,
                        "maximum": 86400,
                        "description": "Invite TTL in seconds (default 3600)"
                    },
                    "max_concurrent": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 32,
                        "description": "Max concurrent streams (default 2)"
                    }
                }
            }
        }));
    }

    tools
}

async fn execute_tool(name: &str, args: &Value, ctx: &McpContext) -> Result<Value, String> {
    match name {
        "vant_pool_status" => {
            let pool_name = args
                .get("pool")
                .and_then(|v| v.as_str())
                .unwrap_or(&ctx.pool_name);
            let status_ipc = query_vantd_ipc(&ctx.ipc_socket, &IpcRequest::Status).await;
            let pool_ipc = query_vantd_ipc(
                &ctx.ipc_socket,
                &IpcRequest::PoolList {
                    pool: pool_name.to_string(),
                },
            )
            .await;

            let pool_data = match pool_ipc {
                Ok(resp) if resp.ok => resp.data.unwrap_or_default(),
                _ => {
                    let local = PeerPool::load_or_create(&ctx.data_dir, pool_name)
                        .map_err(|e| e.to_string())?;
                    let sanitized_peers: Vec<Value> = local
                        .peers
                        .iter()
                        .map(|p| {
                            json!({
                                "endpoint_id": p.endpoint_id,
                                "alias": p.alias,
                                "state": p.state,
                                "weight": p.weight,
                                "max_concurrent": p.max_concurrent,
                                "allowed_models": p.allowed_models,
                                "relay_urls": p.relay_urls,
                            })
                        })
                        .collect();
                    json!({
                        "pool": {
                            "name": local.name,
                            "peers": sanitized_peers,
                        }
                    })
                }
            };

            let daemon_status = match status_ipc {
                Ok(resp) if resp.ok => json!({ "running": true, "status": resp.data }),
                _ => json!({ "running": false }),
            };

            Ok(json!({
                "daemon": daemon_status,
                "pool": pool_data,
            }))
        }
        "vant_list_models" => {
            let backends = match query_vantd_ipc(&ctx.ipc_socket, &IpcRequest::Backends).await {
                Ok(resp) if resp.ok => resp.data.unwrap_or_else(|| json!({ "backends": [] })),
                _ => json!({ "backends": [] }),
            };
            let pool = PeerPool::load_or_create(&ctx.data_dir, &ctx.pool_name)
                .map_err(|e| e.to_string())?;
            let remote_hosts: Vec<Value> = pool
                .peers
                .iter()
                .map(|p| {
                    json!({
                        "endpoint_id": p.endpoint_id,
                        "alias": p.alias,
                        "state": p.state,
                        "models": if p.allowed_models.is_empty() { vec!["*".to_string()] } else { p.allowed_models.clone() },
                    })
                })
                .collect();

            Ok(json!({
                "local_backends": backends,
                "pooled_hosts": remote_hosts,
            }))
        }
        "vant_node_health" => {
            let ollama_no_cloud = std::env::var("OLLAMA_NO_CLOUD")
                .map(|v| v == "1")
                .unwrap_or(false);
            let policy = SystemPolicy::load_default();
            let proxy_addr = format!("127.0.0.1:{}", ctx.proxy_port);
            let proxy_reachable = tokio::time::timeout(
                std::time::Duration::from_millis(250),
                tokio::net::TcpStream::connect(&proxy_addr),
            )
            .await
            .map(|r| r.is_ok())
            .unwrap_or(false);

            Ok(json!({
                "proxy_address": format!("http://{}", proxy_addr),
                "proxy_reachable": proxy_reachable,
                "ollama_no_cloud": ollama_no_cloud,
                "system_policy": {
                    "disable_public_relays": policy.disable_public_relays,
                    "block_cloud_fallback": policy.block_cloud_fallback,
                    "pinned_relays": policy.pinned_relays,
                    "allowed_model_formats": policy.allowed_model_formats,
                    "max_token_ttl_seconds": policy.max_token_ttl_seconds,
                }
            }))
        }
        "vant_create_invite" => {
            if !ctx.allow_mutations {
                return Err(
                    "vant_create_invite is disabled; restart 'vant mcp --allow-mutations' to enable"
                        .to_string(),
                );
            }
            let models: Vec<String> = args
                .get("models")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let ttl_secs = args
                .get("ttl_secs")
                .and_then(|v| v.as_u64())
                .unwrap_or(3600)
                .clamp(60, 86400);
            let max_concurrent = args
                .get("max_concurrent")
                .and_then(|v| v.as_u64())
                .unwrap_or(2)
                .clamp(1, 32) as u32;

            let resp = query_vantd_ipc(
                &ctx.ipc_socket,
                &IpcRequest::Invite {
                    models,
                    ttl_secs,
                    max_concurrent,
                    rpm: 60,
                    renewable: false,
                },
            )
            .await?;
            if resp.ok {
                Ok(resp.data.unwrap_or_default())
            } else {
                Err(resp.error.unwrap_or_else(|| "invite failed".to_string()))
            }
        }
        other => Err(format!("Unknown MCP tool '{}'", other)),
    }
}

pub async fn run_mcp_stdio<R, W>(
    mut reader: R,
    mut writer: W,
    ctx: McpContext,
) -> Result<(), std::io::Error>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).await?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let req: JsonRpcRequest = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(e) => {
                let err_resp = JsonRpcResponse {
                    jsonrpc: "2.0",
                    id: Value::Null,
                    result: None,
                    error: Some(JsonRpcError {
                        code: -32700,
                        message: format!("Parse error: {}", e),
                    }),
                };
                let mut out = serde_json::to_string(&err_resp).unwrap_or_default();
                out.push('\n');
                writer.write_all(out.as_bytes()).await?;
                writer.flush().await?;
                continue;
            }
        };

        let Some(id) = req.id else {
            // JSON-RPC notifications (e.g. notifications/initialized) do not receive responses.
            continue;
        };

        let resp = match req.method.as_str() {
            "initialize" => JsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: Some(json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "vant-mcp",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                })),
                error: None,
            },
            "tools/list" => JsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: Some(json!({
                    "tools": tool_definitions(ctx.allow_mutations)
                })),
                error: None,
            },
            "tools/call" => {
                let name = req
                    .params
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let args = req
                    .params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));

                match execute_tool(name, &args, &ctx).await {
                    Ok(val) => JsonRpcResponse {
                        jsonrpc: "2.0",
                        id,
                        result: Some(json!({
                            "content": [{
                                "type": "text",
                                "text": serde_json::to_string_pretty(&val).unwrap_or_default()
                            }]
                        })),
                        error: None,
                    },
                    Err(msg) => JsonRpcResponse {
                        jsonrpc: "2.0",
                        id,
                        result: None,
                        error: Some(JsonRpcError {
                            code: -32602,
                            message: msg,
                        }),
                    },
                }
            }
            other => JsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: None,
                error: Some(JsonRpcError {
                    code: -32601,
                    message: format!("Method not found: {}", other),
                }),
            },
        };

        let mut out = serde_json::to_string(&resp).unwrap_or_default();
        out.push('\n');
        writer.write_all(out.as_bytes()).await?;
        writer.flush().await?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::BufReader;

    #[tokio::test]
    async fn mcp_initialize_tools_list_and_call_roundtrip() {
        let dir = std::env::temp_dir().join(format!("vant-mcp-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"vant_node_health\",\"arguments\":{}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"vant_create_invite\",\"arguments\":{}}}\n"
        );

        let reader = BufReader::new(input.as_bytes());
        let mut output: Vec<u8> = Vec::new();

        let ctx = McpContext {
            data_dir: dir.clone(),
            ipc_socket: dir.join("missing.sock"),
            proxy_port: 11434,
            pool_name: "default".to_string(),
            allow_mutations: false,
        };

        run_mcp_stdio(reader, &mut output, ctx).await.unwrap();
        let text = String::from_utf8(output).unwrap();
        let lines: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .collect();

        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0]["id"], 1);
        assert_eq!(lines[0]["result"]["serverInfo"]["name"], "vant-mcp");

        // tools/list without --allow-mutations must omit vant_create_invite.
        let tool_names: Vec<&str> = lines[1]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert!(tool_names.contains(&"vant_pool_status"));
        assert!(tool_names.contains(&"vant_list_models"));
        assert!(tool_names.contains(&"vant_node_health"));
        assert!(!tool_names.contains(&"vant_create_invite"));

        // vant_node_health succeeds and returns JSON text.
        assert_eq!(lines[2]["id"], 3);
        let health_text = lines[2]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(health_text.contains("ollama_no_cloud"));

        // vant_create_invite fails when allow_mutations is false.
        assert_eq!(lines[3]["id"], 4);
        assert_eq!(lines[3]["error"]["code"], -32602);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
