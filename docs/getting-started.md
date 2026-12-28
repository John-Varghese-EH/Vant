# Getting Started

Get a remote GPU host sharing inference with a thin laptop in 60 seconds.

## Install Vant

### Linux and macOS (curl)

```bash
curl -fsSL https://raw.githubusercontent.com/John-Varghese-EH/Vant/main/deploy/install/install.sh | sh
```

### Homebrew (macOS / Linux)

```bash
brew install John-Varghese-EH/tap/vant
```

### Windows (winget)

```powershell
winget install JohnVarghese.Vant
```

### Docker (Headless Daemon)

```bash
docker build -f deploy/docker/Dockerfile -t vantd:2.0.0 .
docker run --rm -p 11434:11434 vantd:2.0.0
```

## 1. Start the GPU Host

On the machine running Ollama, vLLM, SGLang, `llama-server`, or LM Studio:

```bash
vant serve --backend auto
```

This prints your permanent `EndpointId` and starts the `vantd` background listener on `b"/vant/compute/2"`.

## 2. Issue a Scoped Invite

Create a time-limited, model-scoped ticket:

```bash
vant invite --models qwen3.8-27b --ttl 4h --max-concurrent 2 --rpm 60
```

## 3. Connect from Your Laptop

```bash
vant connect vant://<ticket>
```

Check active status or revoke access at any time:

```bash
vant status
vant revoke <token_id>
```
