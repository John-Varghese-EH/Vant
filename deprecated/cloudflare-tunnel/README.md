# Legacy Cloudflare Tunnel Transport (`vant-legacy-cloudflare`)

This standalone crate preserves Vant v1's `cloudflared` WebSocket tunnel transport (both ephemeral Quick Tunnels and Named Tunnels) in isolation from the default Vant v2 workspace.

## Why This Was Deprecated

1. **External Binary & Lifecycle Fragility:** Requires downloading and supervising an external `cloudflared` child process.
2. **Quick Tunnel Limitations:** Unauthenticated `*.trycloudflare.com` tunnels are ephemeral, subject to Cloudflare rate limits, and enforce edge idle timeouts that interrupt long LLM prefills.
3. **No Direct P2P Upgrade:** All traffic transits Cloudflare's edge even when the host workstation and client laptop sit on the same LAN.

Vant v2 replaces this with native `iroh` QUIC P2P connections (`crates/vant-net`), automatic NAT hole-punching, LAN mDNS discovery, and self-hostable `iroh-relay` servers.

## When to Use This Module

Use `vant-legacy-cloudflare` only if:
- Your corporate or campus firewall blocks all outbound UDP (preventing QUIC hole-punching) and you cannot run a self-hosted `iroh-relay` over HTTPS/TCP.
- You already operate a Cloudflare Zero Trust Named Tunnel with a pinned domain and want to expose `vantd`'s Noise-XX WebSocket listener over `wss://`.

## Usage (Standalone Opt-In)

Build and test in isolation from the main workspace:

```bash
cd deprecated/cloudflare-tunnel
cargo test
```

For production Named Tunnels, start from [examples/named-tunnel-config.yml](examples/named-tunnel-config.yml) and avoid Quick Tunnels.

## Migration Path to Vant v2 (`iroh`)

1. Start your host daemon with `iroh` (default):
   `vantd --relay default --lan-discovery true`
2. For strict corporate VPCs or DMZs, deploy a self-hosted `iroh-relay` and pin it:
   `vantd --relay https://relay.internal.example.com`
3. Issue a capability-scoped `vant://` invite ticket:
   `vant invite --models qwen2.5-coder:32b --ttl 4h --renewable`
4. Connect from the client laptop:
   `vant connect vant://<ticket>`
