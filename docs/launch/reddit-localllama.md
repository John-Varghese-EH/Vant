# Run Claude Code / Codex CLI on a thin laptop using your home GPU (Zero VPN, Apache-2.0)

Repository: https://github.com/John-Varghese-EH/Vant

If you have an RTX/ROCm workstation or Apple Silicon Mac Studio at home and carry a thin laptop on battery, Vant lets you run terminal coding agents locally on the laptop while all inference executes on your home GPU.

## What Vant v2 Does

1. **Headless Host Daemon (`vantd`)**: Runs alongside Ollama, vLLM, SGLang, `llama-server`, or LM Studio. Automatically routes model requests to whichever healthy engine serves the model (prioritizing vLLM/SGLang/`llama-server` for concurrent requests).
2. **Zero-VPN Encrypted Tunnel (`iroh` QUIC)**: Hole-punches direct P2P UDP connections when possible, falls back to relays when behind strict NAT, and supports self-hosted relays or LAN-only mode.
3. **Coding-Agent Protocol Gateway (`vant-proxy`)**:
   - Exposes `127.0.0.1:11434` with DNS-rebinding protection and a per-install `vant_sk_*` bearer token.
   - Translates Anthropic `/v1/messages` (including SSE `tool_use` and `tool_result` JSON deltas) to OpenAI/Ollama backends so Claude Code works out of the box.
4. **Reversible Dotfile Setup (`vant env`)**:
   - `vant env claude --dry-run` previews changes without touching disk.
   - `vant env claude --apply` saves a timestamped backup before editing `~/.claude.json`.
   - `vant env restore claude` reverts the exact original file.
5. **Experimental Split-Compute (`llama.cpp` RPC over QUIC)**:
   - Run `vant worker --rpc-port 50052` on a secondary GPU machine and `vant serve --split-workers <invite>` on the coordinator to bridge `llama-server --rpc` over authenticated `/vant/rpc/2` QUIC streams.

## Quickstart

```bash
# Host rig
vantd --relay default --lan-discovery true
vant invite --models qwen2.5-coder:32b --ttl 4h --max-concurrent 2

# Client laptop
vant connect vant://<ticket>
vant env claude --dry-run
```

Apache-2.0 licensed, pure Rust headless core (`vantd` + `vant`), plus an optional thin Tauri v2 desktop companion (`apps/vant-desktop`).
