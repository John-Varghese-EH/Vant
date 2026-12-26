<div align="center">

  <a href="https://github.com/John-Varghese-EH/Vant">
    <img src="public/logo.png" alt="Vant Logo" width="88" height="88" style="border-radius: 20px; margin-bottom: 8px;" />
  </a>

  <h1>Vant</h1>

  <p><strong>Zero-VPN, Scoped Remote GPU Sharing and Coding-Agent Gateway</strong></p>

  <p>
    Expose your workstation GPU over an end-to-end encrypted tunnel to a lightweight laptop.<br />
    No port forwarding, no VPN, and scoped local loopback compatibility for Claude Code, Codex CLI, OpenCode, and Ollama clients.
  </p>

  <p>
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache_2.0-8b5cf6.svg" alt="License: Apache 2.0" /></a>
    <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-Cargo_Workspace-dea584.svg" alt="Rust Cargo Workspace" /></a>
    <a href="https://noiseprotocol.org/"><img src="https://img.shields.io/badge/Tunnel-Noise_XX_+_ChaCha20-10b981.svg" alt="Noise-XX Encryption" /></a>
    <a href="https://tauri.app/"><img src="https://img.shields.io/badge/Desktop-Tauri_v2-24c8db.svg" alt="Desktop App Tauri v2" /></a>
  </p>

</div>

---

## Overview

Running large local models requires dedicated VRAM, wall power, and thermal headroom. Vant separates the compute host from the developer workstation:

1. **Host Node (`vantd` / Server Role):** Runs alongside your local inference engine (Ollama, vLLM, SGLang, or `llama-server`) on an RTX, ROCm, or Apple Silicon machine.
2. **Client Node (`vant` / Client Role):** Runs on your laptop and binds a local HTTP gateway on `127.0.0.1:11434`. Coding agents and editors talk to localhost while requests traverse an encrypted Noise-XX tunnel.
3. **Scoped & Reversible:** Only explicit inference routes are exposed. External tool configurations modified for local routing are backed up and automatically reverted when Vant disconnects or exits.

---

## Workspace Architecture

Vant v2 is structured as a modular Rust Cargo workspace with a thin Tauri desktop client:

```text
vant/
├── Cargo.toml                  # Workspace root with shared dependencies
├── crates/
│   ├── vant-core/              # Cryptographic identity, Noise-XX, SAS pairing, scoped tokens, policy
│   ├── vant-net/               # Transport trait abstraction (Noise/WebSocket, iroh P2P QUIC, mDNS)
│   ├── vant-proxy/             # Localhost API gateway (Ollama/OpenAI/Anthropic) and hardening middleware
│   ├── vant-runtime/           # Inference backend manager (Ollama, vLLM, SGLang, llama-server)
│   ├── vant-daemon/            # Headless `vantd` service binary (zero GUI dependencies)
│   └── vant-cli/               # `vant` CLI binary (serve, invite, connect, env, status)
└── apps/
    └── vant-desktop/           # Thin Tauri v2 desktop UI communicating with `vantd`
```

---

## Quickstart

### Build the Headless Workspace

```bash
git clone https://github.com/John-Varghese-EH/Vant.git
cd Vant
cargo test --workspace --exclude vant-desktop
cargo build --release -p vant-daemon -p vant-cli
```

### Run on Your GPU Host

```bash
vantd --host 127.0.0.1:8384
# Or inspect status and manage invites via CLI
vant status
```

### Run on Your Client Laptop

```bash
# Connect to a host and start the local loopback gateway on 127.0.0.1:11434
vant connect <host-address>
vant env claude
```

### Desktop App (`apps/vant-desktop`)

```bash
npm install
npm run tauri build
```

---

## Supported Integrations

Vant provides scoped localhost endpoints (`http://127.0.0.1:11434`) and reversible launcher helpers for:

- **Claude Code (`claude`):** Translates `/v1/messages` to the connected backend and sets onboarding flags with automatic backup/restore on exit.
- **OpenAI Codex CLI (`codex`):** Translates `/v1/responses` (including tool calls and streaming deltas) and merges `~/.codex/config.toml` non-destructively.
- **OpenCode, Aider, Cursor, & Continue:** Standard OpenAI-compatible (`/v1/*`) and Ollama (`/api/*`) endpoints.

---

## Security Architecture

- **Mutual Cryptographic Identity:** Ed25519 identity keys with Noise-XX (`Curve25519 + ChaCha20-Poly1305 + BLAKE2s`) transport encryption and Short Authentication String (SAS) verification during pairing.
- **Localhost Hardening:** Strict `Host` header validation to block DNS rebinding, zero implicit trust for loopback IPs on admin endpoints, and an explicit inference-route allowlist.
- **Hardware Trust Tiers:** Documented in [SECURITY.md](SECURITY.md).

---

## Experimental / Future Capabilities

The following components are experimental and decoupled from the core remote-GPU sharing path:

- **Distributed LAN Layer Splitting (`prima.cpp`):** Experimental multi-machine model sharding over LAN.
- **Media / Container Recipes:** Optional Docker Compose templates (such as ComfyUI) for local workstation orchestration.

---

## Documentation

- [SECURITY.md](SECURITY.md) - Vulnerability disclosure, 3-Tier Hardware Trust Matrix, and localhost protections
- [CONTRIBUTING.md](CONTRIBUTING.md) - Workspace layout, development workflow, and PR checklist
- [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) - Contributor Covenant v2.1
- [CHANGELOG.md](CHANGELOG.md) - Release and architecture changelog

---

## Author & License

Created by **John Varghese (J0X)**.

Licensed under the **Apache License, Version 2.0**. See [LICENSE](LICENSE) for details.
