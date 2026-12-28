---
layout: home

hero:
  name: Vant v2
  text: Zero-VPN, Scoped Remote GPU Sharing
  tagline: End-to-end encrypted P2P compute over iroh QUIC for coding agents, multi-host GPU pools, and distributed llama.cpp inference.
  actions:
    - theme: brand
      text: 60-Second Quickstart
      link: /getting-started
    - theme: alt
      text: Architecture
      link: /architecture

features:
  - title: Direct P2P over QUIC
    details: Built on iroh with UDP hole-punching, LAN mDNS discovery, and self-hostable enterprise relays.
  - title: Scoped & Rotatable Auth
    details: Permanent Ed25519 node identities separated from TTL-bound, model-scoped AccessTokens with instant revocation.
  - title: Hardened Coding-Agent Gateway
    details: Localhost DNS-rebinding defense, per-install bearer tokens, and full Anthropic/OpenAI/Ollama streaming translation.
---
