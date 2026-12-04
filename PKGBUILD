# Maintainer: John Varghese (J0X) <johnvarghese.work@gmail.com>
pkgname=vant
pkgver=0.1.0
_srcver=0.1.0
pkgrel=1
pkgdesc="Encrypted P2P Distributed GPU & AI Compute Mesh"
arch=('x86_64' 'aarch64')
url="https://github.com/John-Varghese-EH/Vant"
license=('GPL-3.0-or-later')
depends=(
  'webkit2gtk-4.1'
  'gtk3'
  'libappindicator-gtk3'
  'librsvg'
  'dbus'
  'hicolor-icon-theme'
)
optdepends=(
  'ollama: local LLM inference engine'
  'cloudflared: ephemeral Cloudflare Quick Tunnels'
  'docker: one-click App Store AI services'
)
makedepends=(
  'rust'
  'cargo'
  'nodejs'
  'npm'
  'pkgconf'
)
options=('!lto')
source=("$pkgname-$pkgver.tar.gz::$url/archive/refs/tags/v$_srcver.tar.gz")
sha256sums=('SKIP')

_find_src_dir() {
  if [ -d "$srcdir/$pkgname-$_srcver" ]; then
    echo "$srcdir/$pkgname-$_srcver"
  elif [ -d "$srcdir/Vant-$_srcver" ]; then
    echo "$srcdir/Vant-$_srcver"
  elif [ -d "$srcdir/GhostCompute-$_srcver" ]; then
    echo "$srcdir/GhostCompute-$_srcver"
  else
    find "$srcdir" -maxdepth 1 -mindepth 1 -type d | head -n 1
  fi
}

build() {
  local src_dir
  src_dir="$(_find_src_dir)"
  cd "$src_dir"

  npm ci --no-audit --no-fund
  npm run build

  cd src-tauri
  cargo build --release --locked
}

package() {
  local src_dir
  src_dir="$(_find_src_dir)"
  cd "$src_dir"

  local bin_path="src-tauri/target/release/vant"
  if [ ! -f "$bin_path" ]; then
    bin_path="src-tauri/target/release/ghost-compute"
  fi
  install -Dm755 "$bin_path" "$pkgdir/usr/bin/vant"

  install -Dm644 packaging/linux/com.vant.app.desktop "$pkgdir/usr/share/applications/com.vant.app.desktop"
  install -Dm644 packaging/linux/com.vant.app.metainfo.xml "$pkgdir/usr/share/metainfo/com.vant.app.metainfo.xml"
  install -Dm644 src-tauri/icons/128x128.png "$pkgdir/usr/share/icons/hicolor/128x128/apps/com.vant.app.png"
  install -Dm644 src-tauri/icons/128x128@2x.png "$pkgdir/usr/share/icons/hicolor/256x256/apps/com.vant.app.png"
  install -Dm644 src-tauri/icons/icon.png "$pkgdir/usr/share/icons/hicolor/512x512/apps/com.vant.app.png"

  if [ -f LICENSE ]; then
    install -Dm644 LICENSE "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
  fi
}
