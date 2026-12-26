# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed
- Pivoted project license from GPL-3.0 to Apache-2.0.
- Refactored monolithic `src-tauri` layout into a modular Cargo workspace (`vant-core`, `vant-net`, `vant-proxy`, `vant-runtime`, `vant-daemon`, `vant-cli`, and `apps/vant-desktop`).
- Rewrote `README.md` to focus on zero-VPN, scoped remote GPU sharing and coding-agent gateway workflows.

### Added
- `SECURITY.md` with vulnerability disclosure SLA, 3-Tier Hardware Isolation & Trust Matrix, and localhost security commitments.
- `CONTRIBUTING.md` and `CODE_OF_CONDUCT.md` (Contributor Covenant v2.1).
- `vant-core`: Cryptographic identity, Noise-XX handshake/session, SAS pairing, scoped access tokens, and policy engine.
- `vant-net`: Transport abstraction for Noise/WebSocket, future iroh QUIC, and mDNS discovery.
- `vant-proxy`: Localhost API gateway with DNS rebinding protection and strict inference-route allowlisting.
- `vant-runtime`: Inference backend descriptors and process/HTTP management for Ollama, vLLM, SGLang, and `llama-server`.
- `vant-daemon`: Headless `vantd` service binary with zero GUI dependencies.
- `vant-cli`: Standalone `vant` CLI binary (`serve`, `invite`, `connect`, `env`, `status`).
