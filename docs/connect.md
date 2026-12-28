---
title: Connect to a Vant GPU Host
description: Client-side connection hub for Vant iroh P2P invites, CLI commands, GPU pools, and coding agents.
---

<script setup>
import ConnectPortal from './.vitepress/components/ConnectPortal.vue'
</script>

# Connect to a Vant GPU Host

This page runs **100% client-side** in your browser. Invite tickets passed in the URL `#ticket=` fragment are never transmitted to GitHub Pages or any external server.

<ConnectPortal />

## 4. Configure Coding Agents (Reversible)

Once connected, point Claude Code, Codex CLI, Cursor, or OpenCode at your hardened local gateway (`127.0.0.1:11434`):

```bash
vant env claude --apply
vant env codex --apply
# Restore original dotfiles anytime:
vant env restore claude
```

## 5. Enterprise OIDC / SSO (Zero-Ticket)

If your organization uses Okta, Microsoft Entra ID, or Keycloak:

```bash
vant login --oidc https://sso.corp.example.com
```
