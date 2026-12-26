#!/usr/bin/env bash
set -euo pipefail

BUNDLE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
INSTALL_BIN_DIR="${INSTALL_BIN_DIR:-/usr/local/bin}"
SYSTEMD_DIR="${SYSTEMD_DIR:-/etc/systemd/system}"
POLICY_DIR="${POLICY_DIR:-/etc/vant}"

echo "Verifying offline bundle checksums..."
(cd "${BUNDLE_DIR}" && sha256sum -c SHA256SUMS.txt)

echo "Installing vant and vantd to ${INSTALL_BIN_DIR}..."
install -m 0755 "${BUNDLE_DIR}/bin/vantd" "${INSTALL_BIN_DIR}/vantd"
install -m 0755 "${BUNDLE_DIR}/bin/vant" "${INSTALL_BIN_DIR}/vant"

echo "Installing enterprise MDM policy to ${POLICY_DIR}/policy.toml..."
mkdir -p "${POLICY_DIR}"
install -m 0644 "${BUNDLE_DIR}/policy/policy.enterprise.toml" "${POLICY_DIR}/policy.toml"

if [ -d "${SYSTEMD_DIR}" ]; then
  echo "Installing systemd unit to ${SYSTEMD_DIR}/vantd.service..."
  install -m 0644 "${BUNDLE_DIR}/systemd/vantd.service" "${SYSTEMD_DIR}/vantd.service"
fi

echo "Offline installation complete."
