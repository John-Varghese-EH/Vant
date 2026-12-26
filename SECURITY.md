# Security Policy

## Reporting a Vulnerability

If you discover a security vulnerability in Vant, please report it privately rather than opening a public GitHub issue.

- **Contact:** Open a private Security Advisory on [GitHub](https://github.com/John-Varghese-EH/Vant/security/advisories/new) or email `johnvarghese.work@gmail.com`.
- **Acknowledgment SLA:** Within 48 hours of receipt.
- **Triage & Initial Assessment:** Within 5 business days.
- **Fix & Coordinated Disclosure:** Critical vulnerabilities are patched within 14 days when feasible, with credit given to the reporter unless anonymity is requested.

Please include reproduction steps, affected crate or binary version, and impact details.

---

## 3-Tier Hardware Isolation & Trust Matrix

Vant separates network encryption from GPU memory isolation. Operators must choose the deployment tier that matches their threat model:

| Tier | Deployment Profile | Transport & Auth | Hardware / VRAM Trust Boundary |
|:---|:---|:---|:---|
| **Tier 1: Personal & Trusted Circle** | Consumer NVIDIA RTX, AMD ROCm, or Apple Silicon workstation shared with your own laptop or trusted peers. | Noise-XX E2EE (`Curve25519 + ChaCha20-Poly1305 + BLAKE2s`), Short Authentication String (SAS) pairing, scoped access tokens, and strict inference-route allowlist. | **Host operator sits inside the VRAM trust boundary.** Prompts and KV caches exist in plaintext inside the host GPU driver and inference process memory. |
| **Tier 2: Enterprise Internal** | Organization-owned Linux GPU servers shared across engineering teams. | Self-hosted `iroh-relay` (or private internal transport), OIDC/SSO identity binding, scoped per-team tokens, and audit logging. | Optional **NVIDIA MIG** (Multi-Instance GPU) or **HAMi** vGPU partitioning to isolate tenant VRAM and compute slices. |
| **Tier 3: Regulated / Zero-Trust** | Datacenter Hopper/Blackwell GPUs handling regulated or multi-tenant workloads. | Mutual E2EE + hardware-rooted session binding. | **Intel TDX / AMD SEV-SNP** confidential VMs with NVIDIA Confidential Computing and remote TEE attestation before releasing model weights or prompts. |

---

## Localhost & Gateway Security Commitments

Vant binds a local HTTP gateway on `127.0.0.1:11434` on client machines. Because localhost listeners are targets for browser-based attacks, `vant-proxy` enforces:

1. **DNS Rebinding Protection:** Requests with a `Host` header other than `localhost`, `127.0.0.1`, `[::1]`, or `*.localhost` (with optional port) are rejected with `403 Forbidden`.
2. **No Loopback-IP Admin Trust:** Originating from `127.0.0.1` or `::1` never grants implicit administrative privileges. Management and control-plane actions require explicit scoped bearer tokens and are never exposed on the inference gateway port.
3. **Strict Inference-Route Allowlisting:** Only explicit inference and model-discovery endpoints (`/api/tags`, `/api/show`, `/api/ps`, `/api/chat`, `/api/generate`, `/api/version`, `/v1/models`, `/v1/chat/completions`, `/v1/responses`, `/v1/messages`, `/v1/messages/count_tokens`, `/v1/images/generations`) are accepted. Unlisted paths return `404 Not Found`.
4. **Reversible External Configs:** When Vant modifies external developer tool configs (such as `~/.claude.json` or `~/.codex/config.toml`), original files are backed up idempotently and restored automatically on disconnect or exit.

---

## Verifying Release Integrity

Every tagged Vant release publishes `SHA256SUMS.txt`, CycloneDX (`vant-sbom.cdx.json`) and SPDX (`vant-sbom.spdx.json`) SBOMs, keyless Sigstore Cosign signatures (`.sig` and `.pem`), and SLSA build provenance attestations.

1. **Verify SHA-256 Checksum:**

```bash
sha256sum -c SHA256SUMS.txt --ignore-missing
```

2. **Verify Cosign Signature:**

```bash
cosign verify-blob \
  --certificate SHA256SUMS.txt.pem \
  --signature SHA256SUMS.txt.sig \
  --certificate-identity-regexp "^https://github\.com/John-Varghese-EH/Vant/" \
  --certificate-oidc-issuer "https://token.actions.githubusercontent.com" \
  SHA256SUMS.txt
```

3. **Verify SLSA Build Provenance:**

```bash
gh attestation verify vant-x86_64-unknown-linux-gnu.tar.gz --repo John-Varghese-EH/Vant
```
