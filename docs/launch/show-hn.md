# Show HN: Vant - Zero-VPN, scoped P2P GPU sharing over QUIC (iroh) for local coding agents

Repository: https://github.com/John-Varghese-EH/Vant  
License: Apache-2.0

Hi HN,

I built Vant (`vantd` + `vant`) to use a workstation GPU from a lightweight travel laptop without opening router ports, configuring a VPN, or sending source code to third-party APIs.

## Why we moved off Cloudflare Quick Tunnels to `iroh` QUIC

Vant v1 spawned `cloudflared` Quick Tunnels (`*.trycloudflare.com`). In practice, Quick Tunnels suffered from rate limits, ephemeral URLs on every restart, edge idle timeouts during long prompt prefills, and zero LAN bypass when both machines were on the same Wi-Fi.

Vant v2 replaces this with `iroh` QUIC P2P (`b"/vant/compute/2"`):
- **Persistent Node Identity**: Ed25519 signing keys live in the OS keyring (`0600` file fallback), giving the host a permanent `EndpointId` across reboots.
- **Direct P2P + Self-Hostable Relay**: Devices on the same LAN discover each other via mDNS and hole-punch directly over UDP. Corporate deployments can pin self-hosted `iroh-relay` URLs or disable public relays via `/etc/vant/policy.toml`.

## Separating Node Identity from Scoped Access

Leaking an invite never compromises the host permanently. `vant invite` issues a `vant://` ticket embedding an Ed25519-signed `AccessToken` (`vant2.<payload>.<sig>`) with:
- Explicit `allowed_models`
- `expires_at` TTL
- `max_concurrent` stream limit and `rpm_limit`
- Instant revocation via `vant revoke <token_id>`, which terminates active QUIC streams immediately.

## Hardening `127.0.0.1:11434`

Localhost inference listeners are frequent targets for browser-based attacks. `vant-proxy` enforces:
1. Strict `Host` header validation (`127.0.0.1:<port>`, `localhost:<port>`, `[::1]:<port>` only; returns `403` to block DNS rebinding).
2. Explicit localhost `Origin` checks (no `Access-Control-Allow-Origin: *`).
3. A per-install 256-bit local bearer token (`vant_sk_...`, `0600`) instead of static placeholder keys.
4. Stripping `X-Forwarded-For` / `X-Real-IP` and enforcing a strict inference-route allowlist on the host (blocking `/api/create`, `/api/delete`, `/api/pull`, `/api/push`).
5. An opt-in `vant env` workflow (`--dry-run`, `--shell`, `--apply`, `restore`) plus OpenAI <-> Anthropic `/v1/messages` SSE tool-call translation.

## Benchmarks (`scripts/bench-p2p.sh`)

Run `./scripts/bench-p2p.sh <model>` on your hardware and replace the placeholders below before posting:

| Path | TTFT (ms) | Total (ms) | Est. tok/s |
|:---|---:|---:|---:|
| Local Loopback (`127.0.0.1`) | `<MEASURED>` | `<MEASURED>` | `<MEASURED>` |
| `iroh` Direct P2P (LAN) | `<MEASURED>` | `<MEASURED>` | `<MEASURED>` |
| `iroh` Relayed (WAN) | `<MEASURED>` | `<MEASURED>` | `<MEASURED>` |

Feedback on the `iroh` framing, localhost hardening middleware, and `llama.cpp` RPC split-compute path (`b"/vant/rpc/2"`) is very welcome.
