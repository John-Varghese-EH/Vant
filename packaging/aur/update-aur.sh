#!/usr/bin/env bash
set -euo pipefail

TAG="${1:-}"
if [ -z "$TAG" ]; then
  echo "Usage: $0 vX.Y.Z"
  exit 1
fi

VERSION="${TAG#v}"
TARBALL_URL="https://github.com/John-Varghese-EH/Vant/archive/refs/tags/v${VERSION}.tar.gz"
TMP_TAR="$(mktemp /tmp/vant-XXXXXX.tar.gz)"
trap 'rm -f "$TMP_TAR"' EXIT

curl -fsSL "$TARBALL_URL" -o "$TMP_TAR"
SHA256="$(sha256sum "$TMP_TAR" | awk '{print $1}')"

python3 - "$VERSION" "$SHA256" << 'PYEOF'
import re, sys
ver, sha = sys.argv[1], sys.argv[2]

with open("PKGBUILD", "r", encoding="utf-8") as f:
    pb = f.read()
pb = re.sub(r"^pkgver=.*", f"pkgver={ver}", pb, flags=re.M)
pb = re.sub(r"^_srcver=.*", f"_srcver={ver}", pb, flags=re.M)
pb = re.sub(r"^sha256sums=.*", f"sha256sums=('{sha}')", pb, flags=re.M)
with open("PKGBUILD", "w", encoding="utf-8") as f:
    f.write(pb)

with open(".SRCINFO", "r", encoding="utf-8") as f:
    si = f.read()
si = re.sub(r"^(\tpkgver = ).*", rf"\g<1>{ver}", si, flags=re.M)
si = re.sub(
    r"^(\tsource = )vant-.*::https://github\.com/John-Varghese-EH/Vant/archive/refs/tags/v.*\.tar\.gz",
    rf"\g<1>vant-{ver}.tar.gz::https://github.com/John-Varghese-EH/Vant/archive/refs/tags/v{ver}.tar.gz",
    si,
    flags=re.M,
)
si = re.sub(r"^(\tsha256sums = ).*", rf"\g<1>{sha}", si, flags=re.M)
with open(".SRCINFO", "w", encoding="utf-8") as f:
    f.write(si)
PYEOF

echo "Updated PKGBUILD and .SRCINFO to v${VERSION} (${SHA256})"
