#!/usr/bin/env bash
set -euo pipefail

REPO="${VANT_REPO:-John-Varghese-EH/Vant}"
VERSION="${VANT_VERSION:-latest}"
INSTALL_DIR="${VANT_INSTALL_DIR:-/usr/local/bin}"

OS="$(uname -s | tr '[:upper:]' '[:lower:]')"
ARCH="$(uname -m)"

case "${OS}/${ARCH}" in
  linux/x86_64|linux/amd64)
    TARGET="x86_64-unknown-linux-gnu"
    ;;
  linux/aarch64|linux/arm64)
    TARGET="aarch64-unknown-linux-gnu"
    ;;
  darwin/x86_64)
    TARGET="x86_64-apple-darwin"
    ;;
  darwin/arm64)
    TARGET="aarch64-apple-darwin"
    ;;
  *)
    echo "Unsupported platform: ${OS}/${ARCH}" >&2
    exit 1
    ;;
esac

ARCHIVE="vant-${TARGET}.tar.gz"
if [ "${VERSION}" = "latest" ]; then
  BASE_URL="https://github.com/${REPO}/releases/latest/download"
else
  BASE_URL="https://github.com/${REPO}/releases/download/${VERSION}"
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "${TMP_DIR}"' EXIT

echo "Downloading ${ARCHIVE} from ${BASE_URL}..."
curl -fsSL "${BASE_URL}/${ARCHIVE}" -o "${TMP_DIR}/${ARCHIVE}"
curl -fsSL "${BASE_URL}/SHA256SUMS.txt" -o "${TMP_DIR}/SHA256SUMS.txt"

EXPECTED_HASH="$(grep " ${ARCHIVE}$" "${TMP_DIR}/SHA256SUMS.txt" | awk '{print $1}')"
if [ -z "${EXPECTED_HASH}" ]; then
  echo "Checksum entry for ${ARCHIVE} not found in SHA256SUMS.txt" >&2
  exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
  ACTUAL_HASH="$(sha256sum "${TMP_DIR}/${ARCHIVE}" | awk '{print $1}')"
else
  ACTUAL_HASH="$(shasum -a 256 "${TMP_DIR}/${ARCHIVE}" | awk '{print $1}')"
fi

if [ "${EXPECTED_HASH}" != "${ACTUAL_HASH}" ]; then
  echo "SHA-256 verification failed!" >&2
  echo "  Expected: ${EXPECTED_HASH}" >&2
  echo "  Actual:   ${ACTUAL_HASH}" >&2
  exit 1
fi

tar -xzf "${TMP_DIR}/${ARCHIVE}" -C "${TMP_DIR}"

if [ -w "${INSTALL_DIR}" ]; then
  install -m 755 "${TMP_DIR}/vant" "${INSTALL_DIR}/vant"
  install -m 755 "${TMP_DIR}/vantd" "${INSTALL_DIR}/vantd"
else
  sudo install -m 755 "${TMP_DIR}/vant" "${INSTALL_DIR}/vant"
  sudo install -m 755 "${TMP_DIR}/vantd" "${INSTALL_DIR}/vantd"
fi

echo "Installed vant and vantd to ${INSTALL_DIR}"
