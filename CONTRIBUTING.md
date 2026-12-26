# Contributing to Vant

Thank you for contributing to Vant.

## Cargo Workspace Architecture

Vant v2 is organized as a modular Cargo workspace:

```text
vant/
├── Cargo.toml                  # Workspace root and shared dependencies
├── crates/
│   ├── vant-core/              # Identity, Noise-XX, SAS pairing, scoped tokens, policy engine
│   ├── vant-net/               # Transport trait abstraction (Noise/WS, iroh QUIC, mDNS)
│   ├── vant-proxy/             # Localhost API gateway (Ollama/OpenAI/Anthropic) & hardening
│   ├── vant-runtime/           # Inference backend manager (Ollama, vLLM, SGLang, llama-server)
│   ├── vant-daemon/            # Headless `vantd` service binary (zero GUI dependencies)
│   └── vant-cli/               # `vant` CLI binary (serve, invite, connect, env, status)
└── apps/
    └── vant-desktop/           # Thin Tauri v2 desktop UI communicating with `vantd`
```

## Local Development

Run all headless workspace checks and tests without requiring desktop WebView system libraries:

```bash
cargo check --workspace --exclude vant-desktop
cargo test --workspace --exclude vant-desktop
cargo clippy --workspace --exclude vant-desktop
```

To build or test the desktop application (`apps/vant-desktop`):

```bash
npm install
npm run build
cargo check -p vant-desktop
```

## Pull Request Checklist

- All workspace crates compile cleanly with `cargo check --workspace --exclude vant-desktop`.
- Unit and integration tests pass with `cargo test --workspace --exclude vant-desktop`.
- No hardcoded secrets, mock/stub return data, or unguarded `todo!()` in production paths.
- Security-sensitive changes (transport, tokens, proxy middleware) include unit tests covering rejection paths.
- Documentation and comments are concise and free of AI filler.

## Commit Conventions

Use short, imperative commit messages scoped to the affected crate or area:

- `vant-core: add scoped token expiration validation`
- `vant-proxy: enforce Host header check for DNS rebinding`
- `docs: update Tier 2 MIG setup in SECURITY.md`
