#!/usr/bin/env bash
set -euo pipefail

REPO="${VANT_REPO:-John-Varghese-EH/Vant}"

if ! command -v gh >/dev/null 2>&1; then
  echo "GitHub CLI (gh) is required. Install from https://cli.github.com/" >&2
  exit 1
fi

create_issue() {
  local title="$1"
  local body="$2"
  gh issue create \
    --repo "${REPO}" \
    --title "${title}" \
    --body "${body}" \
    --label "good first issue"
}

create_issue \
  "vant-cli: Add Fish/Zsh/Bash shell completions via clap_complete" \
  "Add a \`vant completions <shell>\` subcommand in \`crates/vant-cli\` using \`clap_complete\` to generate completions for bash, zsh, and fish."

create_issue \
  "vant-cli: Add --json output flag to vant status and vant invite" \
  "Support \`--json\` on \`vant status\` and \`vant invite\` in \`crates/vant-cli/src/main.rs\` for machine-readable CI and scripting workflows."

create_issue \
  "vant-cli: Add vant doctor diagnostic command" \
  "Implement \`vant doctor\` to check reachable local inference runtimes (\`BackendRegistry\`), UDP NAT behavior, and whether \`OLLAMA_NO_CLOUD=1\` is set."

create_issue \
  "vant-core: Add Prometheus per-model request latency histogram" \
  "Extend \`MetricsRegistry\` in \`crates/vant-core/src/telemetry.rs\` with per-model latency histogram buckets exposed on \`/metrics\`."

create_issue \
  "vant-cli: Add Windsurf and OpenCode presets to vant env" \
  "Expand \`crates/vant-cli/src/env.rs\` to support Windsurf alongside Claude Code, Codex CLI, Cursor, and OpenCode with \`--dry-run\`, \`--apply\`, and \`restore\`."

create_issue \
  "vant-cli: Add QR code terminal rendering to vant invite --qr" \
  "Add an optional \`--qr\` flag to \`vant invite\` in \`crates/vant-cli\` using \`qr2term\` so users can scan \`vant://\` tickets directly from mobile or companion devices."

create_issue \
  "deploy: Add Windows Service installer script under deploy/windows/" \
  "Create a PowerShell installer/uninstaller script under \`deploy/windows/\` that registers \`vantd.exe\` as a Windows Service with automatic restart."

create_issue \
  "vant-cli: Add vant bench subcommand for TTFT and throughput" \
  "Port the logic from \`scripts/bench-p2p.sh\` into a native \`vant bench\` subcommand in \`crates/vant-cli\` measuring TTFT and tokens/sec."

create_issue \
  "vant-desktop: Persist dark/light theme preference across restarts" \
  "Persist the Obsidian/Light appearance toggle in \`apps/vant-desktop/src/App.tsx\` using \`localStorage\` and system \`prefers-color-scheme\` fallback."

create_issue \
  "deploy: Add Nix flake (flake.nix) for reproducible headless vantd builds" \
  "Add a root \`flake.nix\` providing \`packages.vantd\`, \`packages.vant\`, and a \`devShell\` with Rust toolchain and \`cargo-deny\`."

echo "Seeded 10 good first issues on ${REPO}."
