# Deprecated Vant Components

This directory archives legacy transports and subsystems that have been removed from Vant's default `vantd`, `vant-cli`, and `vant-desktop` builds.

## Lifecycle & Support Policy

1. **Isolation:** Crates under `deprecated/` are excluded from the root `Cargo.toml` workspace and are never compiled into default release binaries.
2. **No New Features:** Deprecated components receive only critical build or security fixes when practical and are not guaranteed compatibility with future Vant v2 releases.
3. **Migration:** Each archived module documents its replacement in Vant v2 and a concrete migration path.

## Index

| Component | Replacement in Vant v2 | Status | Location |
|:---|:---|:---|:---|
| Cloudflare Tunnel (`cloudflared`) | `iroh` P2P QUIC + self-hostable `iroh-relay` (`vant-net`) | Archived (opt-in standalone crate) | [cloudflare-tunnel/](cloudflare-tunnel/README.md) |
