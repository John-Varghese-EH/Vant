# Coding Agents & Native MCP

Vant exposes a hardened loopback gateway on `127.0.0.1:11434` and a native JSON-RPC 2.0 Model Context Protocol (MCP) server.

## Opt-In Reversible Configuration (`vant env`)

Preview changes without touching disk:

```bash
vant env claude --dry-run
```

Export ephemeral shell variables:

```bash
eval "$(vant env claude --shell bash)"
```

Apply config after saving a timestamped backup, or restore at any time:

```bash
vant env claude --apply
vant env restore claude
```

Supported targets: `claude`, `codex`, `cursor`, `opencode`.

## Native MCP Server (`vant mcp`)

Launch Vant's stdio MCP server so coding agents can inspect pool state and health:

```bash
vant mcp
```

Read-only tools exposed by default:

- `vant_pool_status`: live pool peers, states, weights, and concurrency limits.
- `vant_list_models`: models served across local backends and pooled hosts.
- `vant_node_health`: local proxy reachability, `OLLAMA_NO_CLOUD=1`, and MDM policy overrides.

Pass `--allow-mutations` to enable `vant_create_invite` for generating scoped `vant://` tickets.
