#!/usr/bin/env bash
set -euo pipefail

VERSION="${1:-2.0.0}"
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
OUT_DIR="${ROOT_DIR}/dist-airgap"
STAGE_DIR="${OUT_DIR}/vant-airgap-${VERSION}"
ARCHIVE="${OUT_DIR}/vant-airgap-${VERSION}-linux-x86_64.tar.gz"

rm -rf "${STAGE_DIR}"
mkdir -p "${STAGE_DIR}/bin" "${STAGE_DIR}/systemd" "${STAGE_DIR}/policy"

echo "Building headless vantd and vant release binaries..."
cargo build --release --manifest-path "${ROOT_DIR}/Cargo.toml" -p vant-daemon -p vant-cli

cp "${ROOT_DIR}/target/release/vantd" "${STAGE_DIR}/bin/vantd"
cp "${ROOT_DIR}/target/release/vant" "${STAGE_DIR}/bin/vant"
cp "${ROOT_DIR}/deploy/systemd/vantd.service" "${STAGE_DIR}/systemd/vantd.service"
cp "${ROOT_DIR}/deploy/enterprise-relay/policy.enterprise.toml" "${STAGE_DIR}/policy/policy.enterprise.toml"
cp "${ROOT_DIR}/deploy/airgap/install-offline.sh" "${STAGE_DIR}/install-offline.sh"
chmod +x "${STAGE_DIR}/bin/vantd" "${STAGE_DIR}/bin/vant" "${STAGE_DIR}/install-offline.sh"

cat <<'EOF' > "${STAGE_DIR}/AIRGAP_RELAY.txt"
Offline iroh-relay container image packaging:
1. On an internet-connected build host:
   docker pull n0computer/iroh-relay:latest
   docker save n0computer/iroh-relay:latest | gzip > iroh-relay-image.tar.gz
2. On the air-gapped target host:
   docker load < iroh-relay-image.tar.gz
   docker compose -f deploy/enterprise-relay/docker-compose.yml up -d
EOF

(cd "${STAGE_DIR}" && sha256sum bin/vantd bin/vant systemd/vantd.service policy/policy.enterprise.toml install-offline.sh > SHA256SUMS.txt)
tar -czf "${ARCHIVE}" -C "${OUT_DIR}" "vant-airgap-${VERSION}"

echo "Air-gapped bundle created: ${ARCHIVE}"
