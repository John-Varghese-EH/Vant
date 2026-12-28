# Architecture

Vant v2 is structured as a modular Rust workspace with strict separation between transport, proxy security, inference runtimes, and desktop UI.

## P2P QUIC Transport (`vant-net`)

- Uses `iroh` over ALPN `b"/vant/compute/2"` with automatic UDP NAT hole-punching and direct P2P upgrade.
- Supports three relay modes: `Default` (public relays), `Custom` (self-hosted `iroh-relay` URLs), and `Disabled` (LAN-only).
- Optional mDNS LAN discovery connects peers on the same Wi-Fi/LAN with sub-millisecond latency.

## Identity vs. Access Credentials (`vant-core`)

- **Permanent `NodeIdentity`**: Ed25519 keypair persisted on disk, giving each host a stable `EndpointId` across reboots.
- **Rotatable `AccessToken`**: Short-lived, capability-scoped token carrying `token_id`, `allowed_models`, `expires_at`, `max_concurrent`, `rpm_limit`, and `renewable`.
- **Instant Revocation**: `RevocationStore` + `SessionManager` terminate active streams immediately on `vant revoke <token_id>`.

## Multi-Host Pool Scheduling (`vant-proxy`)

When pooling 2 to 20 GPU hosts with `vant pool add <invite_ticket>`, `PoolScheduler` routes each request using:

1. **Warm VRAM Locality**: Prefers peers with the requested model already in `loaded_models`.
2. **Queue Headroom**: Selects the lowest `active_requests / max_concurrent` utilization ratio.
3. **Network Latency**: Breaks ties using lowest `iroh` QUIC RTT.
4. **Pre-First-Token Failover**: Automatically marks peers `Degraded` on connection drops or `429`/`502`/`503` before the first SSE token and retries on the next healthy peer.
