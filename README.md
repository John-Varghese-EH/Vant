<div align="center">

  <a href="https://github.com/John-Varghese-EH/Vant">
    <img src="public/logo.png" alt="Vant Logo" width="88" height="88" style="border-radius: 20px; margin-bottom: 8px;" />
  </a>

  <h1>Vant</h1>

  <p><strong>Zero-VPN, Scoped Remote GPU Sharing and Coding-Agent Gateway</strong></p>

  <p>
    Expose your workstation GPU over an end-to-end encrypted <code>iroh</code> QUIC tunnel to a lightweight laptop.<br />
    No port forwarding, no VPN, and scoped local loopback compatibility for Claude Code, Codex CLI, Cursor, and OpenCode.
  </p>

  <p>
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache_2.0-8b5cf6.svg" alt="License: Apache 2.0" /></a>
    <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-Cargo_Workspace-dea584.svg" alt="Rust Cargo Workspace" /></a>
    <a href="https://iroh.computer/"><img src="https://img.shields.io/badge/Tunnel-iroh_QUIC_P2P-10b981.svg" alt="iroh QUIC P2P" /></a>
    <a href="https://tauri.app/"><img src="https://img.shields.io/badge/Desktop-Tauri_v2-24c8db.svg" alt="Desktop App Tauri v2" /></a>
  </p>

  <br />

  <img src="docs/vant-demo.gif" alt="Vant 30-second CLI and P2P QUIC Demo" width="100%" />

</div>

---

## Install

### Linux / macOS (`curl` with SHA-256 verification)

```bash
curl -fsSL https://raw.githubusercontent.com/John-Varghese-EH/Vant/main/deploy/install/install.sh | bash
```

### Homebrew (macOS / Linux)

```bash
brew install --formula deploy/install/homebrew/vant.rb
```

### Windows (`winget`)

```powershell
winget install --manifest deploy/install/winget/JohnVarghese.Vant.yaml
```

### Docker (`vantd` headless server)

```bash
docker build -f deploy/docker/Dockerfile -t vantd:local .
docker run -d --name vantd --network host -v vant-data:/var/lib/vant vantd:local
```

---

## Architecture

```mermaid
flowchart LR
    subgraph ClientLaptop["Client Laptop"]
        CLI["vant CLI / vant-desktop"]
        Agent["Coding Agents (Claude Code / Codex / Cursor)"]
        Proxy["vant-proxy (127.0.0.1:11434)"]
        Agent --> Proxy
        CLI --> Proxy
    end

    subgraph Transport["iroh QUIC P2P (Direct UDP / Custom Relay)"]
        QUIC["b\"/vant/compute/2\" & b\"/vant/rpc/2\""]
    end

    subgraph HostRig["GPU Workstation"]
        Daemon["vantd (Local UDS/Pipe IPC + Audit)"]
        Runtime["vant-runtime (vLLM / SGLang / llama-server / Ollama)"]
        Daemon --> Runtime
    end

    Proxy <==> QUIC
    QUIC <==> Daemon
```

---

## Workspace Crates

```text
vant/
├── Cargo.toml                  # Workspace root with shared dependencies
├── crates/
│   ├── vant-core/              # Ed25519 identity, Noise-XX, scoped AccessToken, MDM policy, telemetry
│   ├── vant-net/               # iroh P2P QUIC transport, self-hostable relay, mDNS LAN discovery
│   ├── vant-proxy/             # Hardened localhost proxy, DNS-rebinding/CSRF guards, Anthropic SSE translator
│   ├── vant-runtime/           # BackendRegistry (vLLM/SGLang/llama-server/Ollama), quotas, llama.cpp RPC split
│   ├── vant-daemon/            # Headless `vantd` service binary with 0600 UDS / Named Pipe IPC
│   └── vant-cli/               # `vant` CLI binary (serve, invite, revoke, connect, worker, env, status)
└── apps/
    └── vant-desktop/           # Thin Tauri v2 companion app communicating with `vantd` over local IPC
```

---

## Quickstart

### 1. Start the Host Daemon (`vantd`)

```bash
vantd --relay default --lan-discovery true --audit-log ~/.vant/audit.ndjson
```

### 2. Issue a Scoped Invite

```bash
vant invite --models qwen2.5-coder:32b --ttl 4h --max-concurrent 4 --renewable
```

### 3. Connect & Configure Coding Agents Safely

```bash
vant connect vant://<invite-ticket>
vant env claude --dry-run
vant env claude --apply
# Revert anytime:
vant env restore claude
```

### 4. Benchmark P2P vs Local Loopback

```bash
./scripts/bench-p2p.sh qwen2.5-coder:32b
```

---

## Good First Issues

Contributions are welcome across modular crate boundaries:

- **`vant-core`**: Add extra OTLP resource attributes or custom policy rules in `policy.rs` and `telemetry.rs`.
- **`vant-net`**: Extend `PeerEndpoint` diagnostics and path-change event reporting in `iroh_transport.rs`.
- **`vant-proxy`**: Add OpenAI Responses API tool-call edge-case fixtures to `tests/conformance.rs`.
- **`vant-runtime`**: Add GPU VRAM telemetry probes for ROCm (`rocm-smi`) and Apple Silicon (`sysctl`) in `split.rs`.
- **`vant-cli`**: Add shell completion generation (`clap_complete`) for zsh, bash, and fish.

See [CONTRIBUTING.md](CONTRIBUTING.md) and [SECURITY.md](SECURITY.md) for development setup and threat model details.

---

## License

Created by **John Varghese (J0X)** and released under the **Apache License, Version 2.0**. See [LICENSE](LICENSE).
