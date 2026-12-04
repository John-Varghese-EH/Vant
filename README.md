<div align="center">

  <a href="https://github.com/John-Varghese-EH/GhostCompute">
    <img src="public/logo.png" alt="Vant Logo" width="88" height="88" style="border-radius: 20px; margin-bottom: 8px;" />
  </a>

  <h1>Vant</h1>

  <p><strong>P2P GPU compute mesh for local LLMs and terminal coding agents.</strong></p>

  <p>
    Turn your home GPU workstation or gaming PC into a private inference server for your laptop.<br />
    Zero cloud bills. Zero port forwarding. Full drop-in compatibility with Claude Code, Cursor, and Ollama.
  </p>

  <p>
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPLv3-8b5cf6.svg" alt="License: GPL v3" /></a>
    <a href="https://tauri.app/"><img src="https://img.shields.io/badge/Desktop-Tauri_v2-24c8db.svg" alt="Built with Tauri v2" /></a>
    <a href="https://react.dev/"><img src="https://img.shields.io/badge/Frontend-React_19_+_Tailwind_v4-61dafb.svg" alt="Frontend React 19" /></a>
    <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Backend-Rust_Tokio-dea584.svg" alt="Backend Rust Async" /></a>
    <a href="https://noiseprotocol.org/"><img src="https://img.shields.io/badge/Tunnel-Noise_XX_+_ChaCha20-10b981.svg" alt="Security Noise Protocol" /></a>
    <a href="https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/"><img src="https://img.shields.io/badge/Relay-Cloudflare_Quick_Tunnel-f38020.svg" alt="Cloudflare Tunnel" /></a>
  </p>

  <br />

  <img src="public/Vant_banner.gif" alt="Vant Banner and Animation" width="100%" style="border-radius: 14px; box-shadow: 0 20px 50px rgba(0, 0, 0, 0.7); margin-bottom: 20px;" />

</div>

---

## Why Vant?

Running 70B models and heavy diffusion pipelines locally takes dedicated VRAM. Carrying an 8-pound gaming laptop with a 90-minute battery and jet-engine fans defeats the point of portability, while hosted cloud APIs bill you by the token and inspect your proprietary source code.

Vant solves this by splitting the workload across two machines you already own:

1. **Your GPU rig stays at home:** Plugged into wall power and ethernet, running your RTX or Radeon card with maximum memory bandwidth.
2. **Your lightweight laptop goes with you:** Silent, all-day battery life, running anywhere in the world.
3. **Transparent local loopback:** Vant runs a local proxy on `127.0.0.1:11434` on your laptop. Coding agents (Claude Code, Cursor, Aider, OpenCode) connect as if the GPU were local. All prompts and completions travel over an end-to-end encrypted Noise-XX tunnel.

<br />

<div align="center">
  <img src="docs/screenshots/vant-ui.png" alt="Vant Host Console Overview" width="100%" style="border-radius: 12px; box-shadow: 0 16px 40px rgba(0, 0, 0, 0.5); border: 1px solid rgba(255, 255, 255, 0.1);" />
  <p><em>Vant Host Console: Quick Connect, Cloudflare Tunnel Hub, live host telemetry, and active sessions.</em></p>
</div>

| Setup & Role Selection | Distributed LAN Cluster (`prima.cpp`) |
|:---:|:---:|
| <img src="docs/screenshots/vant-setup.png" alt="Vant Setup Wizard" width="100%" /> | <img src="docs/screenshots/vant-cluster.png" alt="Vant Distributed LAN Cluster" width="100%" /> |
| **Client Studio (Chat)** | **Local Runtime & Coding Agent Integrations** |
| <img src="docs/screenshots/vant-client.png" alt="Vant Client Studio" width="100%" /> | <img src="docs/screenshots/vant-integrations.png" alt="Vant Integrations & Proxy" width="100%" /> |

---

## Two Roles, One Single Binary

Vant ships as a single portable binary in Rust and Tauri that runs in either mode:

| Capability | Server Role (Host Rig) | Client Role (Laptop) |
|:---|:---|:---|
| **Target Hardware** | NVIDIA RTX desktop, AMD ROCm workstation, or home server | MacBook, ThinkPad, Surface, or any travel laptop |
| **Silicon Used** | CUDA, ROCm, DirectML, and host DDR5 RAM for layer offloading | Minimal CPU usage; runs only the encrypted tunnel client |
| **Inference Engines** | Ollama, LM Studio, Jan, ComfyUI, Docker compose services | No Ollama installation required on client |
| **Loopback Proxy** | Listens on port `8384` for tunnel connections | Serves `127.0.0.1:11434` and `/v1` locally |
| **Networking** | Auto LAN discovery (mDNS) or zero-config Cloudflare Quick Tunnel | One-click pairing with Short Authentication String (SAS) |

---

## Quickstart

### 1. Installation

Download the pre-built installer from [Releases](https://github.com/John-Varghese-EH/GhostCompute/releases) or build from source:

```bash
# Clone the repository
git clone https://github.com/John-Varghese-EH/GhostCompute.git
cd GhostCompute

# Install dependencies and build
npm install
npm run tauri build
```

### 2. On Your GPU Rig (Server)

Launch Vant and click **Server (Host)**, or run headlessly from your terminal:

```bash
vant serve
```

Vant outputs a pairing URL and a 6-digit PIN. Your Cloudflare Quick Tunnel starts automatically with zero router port forwarding.

### 3. On Your Client Laptop

Launch Vant, select **Client**, and paste the pairing link (or click your host in **Nearby Discovery**).

Once paired, your laptop has a local loopback server on `127.0.0.1:11434` connected directly to your GPU rig.

---

## CLI & Agent Launcher

Vant works directly from the command line as a drop-in manager:

```bash
# Start the background proxy daemon
vant serve

# List models installed on the remote GPU host
vant ls

# Run a model interactively in terminal
vant run qwen2.5-coder:32b

# Launch Claude Code configured to use your remote GPU
vant launch claude --model qwen2.5-coder:32b

# Create model alias for tools that require specific prefixes
vant cp qwen2.5-coder:32b claude-3-5-sonnet

# Inspect active models in VRAM and active context sizes
vant ps
```

---

## Supported Integrations

Vant includes pre-built configs and launchers for all major developer tools:

### Terminal Coding Agents
- **Claude Code (`claude`):** Auto-injects `ANTHROPIC_BASE_URL=http://127.0.0.1:11434` and marks onboarding complete in `~/.claude.json`.
- **OpenAI Codex CLI (`codex`):** Backs up and writes provider settings to `~/.codex/config.toml`.
- **OpenCode & Droid CLI:** Automatic base URL binding and model alias mapping.
- **Aider, DeepSeek CLI, Hermes, and OpenClaw:** Instant command presets with copyable shell flags for Bash, PowerShell, and CMD.

### IDEs and Editors
- **Cursor & Windsurf:** Point OpenAI Base URL to `http://127.0.0.1:11434/v1` with key `sk-vant`.
- **VS Code (Continue.dev / Twinny):** Native Ollama provider pointing to `http://127.0.0.1:11434`.
- **Desktop Apps:** 1-click config injection for Claude Desktop and ChatGPT Desktop.

---

## Security Architecture

```mermaid
flowchart LR
    subgraph ClientLaptop["Client Laptop (Coffee Shop / Travel)"]
        IDE["Coding Agent\n(Claude Code / Cursor)"]
        Proxy["Vant Local Proxy\n(127.0.0.1:11434)"]
        IDE --> Proxy
    end

    subgraph Tunnel["Encrypted Wire"]
        Noise["Noise-XX E2EE Tunnel\n(Curve25519 + ChaCha20-Poly1305)"]
    end

    subgraph HostPC["Host Workstation (Home)"]
        Daemon["Vant Daemon Core"]
        GPU["NVIDIA CUDA / AMD ROCm\n(Ollama / LM Studio)"]
        Daemon --> GPU
    end

    Proxy <==> Noise
    Noise <==> Daemon
```

- **Noise-XX Handshake:** Mutual cryptographic verification using Curve25519, ChaCha20-Poly1305, and BLAKE2s. Relays only forward raw encrypted ciphertext and cannot inspect request headers or model outputs.
- **Short Authentication String (SAS):** Generates matching confirmation words on both screens during pairing to prevent active man-in-the-middle attacks.
- **No Inbound Open Ports:** Cloudflare Quick Tunnel initiates outbound TLS connections from your host. No public IP address or port forwarding is required.

---

## Repository Social Preview

For GitHub repository maintainers, the official 1280x640 OpenGraph card is located at:
- File path: `.github/social-preview.png` (also mirrored at `public/vant-social-preview.png`)

To set it on GitHub:
1. Navigate to **Settings** > **General**.
2. Scroll to **Social preview** and click **Edit** > **Upload an image**.
3. Select `.github/social-preview.png`.

---

## Technical Specifications

| Component | Technology |
|:---|:---|
| **Desktop Framework** | Tauri v2 (Rust 2021 edition) |
| **Frontend UI** | React 19, TypeScript, Tailwind CSS v4, Lucide Icons |
| **Tunnel Protocol** | WebSocket over TLS + Noise-XX authenticated handshake |
| **Relay Backend** | Cloudflare Quick Tunnels (`cloudflared`) |
| **Local Proxy Protocol** | Ollama Native (`/api/*`), OpenAI (`/v1/*`), Anthropic (`/v1/messages`) |
| **Supported OS** | Linux (Ubuntu, Fedora, Arch), Windows 10/11 (64-bit), macOS (Apple Silicon / Intel) |

---

## Author & License

Built by **John Varghese (J0X)**.

- **GitHub:** [@John-Varghese-EH](https://github.com/John-Varghese-EH)
- **LinkedIn:** [John Varghese](https://linkedin.com/in/John--Varghese)

Released under the **GPL-3.0 License**. See [LICENSE](LICENSE) for details.
