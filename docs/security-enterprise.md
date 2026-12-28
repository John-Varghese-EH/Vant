# Security & Enterprise

## 3-Tier Hardware Isolation Matrix

- **Tier 1 (Personal & Trusted Circle)**: Consumer RTX/ROCm/Apple Silicon; E2EE `iroh` QUIC + scoped `AccessToken` + route allowlist. The host operator sits inside the VRAM trust boundary.
- **Tier 2 (Enterprise Internal)**: Org-owned Linux GPU servers; self-hosted `iroh-relay`, OIDC/SSO federation (`vant login --oidc`), and optional NVIDIA MIG UUID isolation.
- **Tier 3 (Regulated / Zero-Trust)**: Hopper/Blackwell Confidential Computing GPUs + Intel TDX / AMD SEV-SNP verified via `vant connect --require-tee-attestation` before any prompt bytes leave the client.

## Localhost CVE Hardening

- **DNS Rebinding Defense**: Rejects any `Host` header other than `127.0.0.1:<port>`, `localhost:<port>`, or `[::1]:<port>` with `403 Forbidden`.
- **CSRF Defense**: Rejects non-localhost `Origin` headers with `403 Forbidden`.
- **Per-Install Bearer Token**: 256-bit random `vant_sk_...` key stored with `0600` permissions.
- **Strict Host Allowlist**: Blocks remote mutating routes (`/api/create`, `/api/delete`, `/api/pull`, `/api/push`) and enforces `OLLAMA_NO_CLOUD=1`.

## MDM Policy & Self-Hosted Relay

Deploy `/etc/vant/policy.toml` (Linux/macOS) or `C:\ProgramData\Vant\policy.toml` (Windows) using `deploy/enterprise-relay/policy.enterprise.toml` to pin corporate relays, disable public relays, and cap token TTLs. Self-host `iroh-relay` using `deploy/enterprise-relay/docker-compose.yml` or the Helm chart under `deploy/enterprise-relay/helm/`.
