#!/usr/bin/env bash
# Build an Ubuntu 26.04 (resolute) amd64 .deb for mi-hyperconnect from the local
# release build. The release binary links against GLIBC_2.43, so it must be
# built on Ubuntu 26.04 and packaged with matching minimum dependencies.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
VERSION="$(awk '/^\[workspace\.package\]/{f=1; next} /^\[/{f=0} f && /^version[[:space:]]*=/{gsub(/["[:space:]]/, "", $3); print $3; exit}' "$REPO_ROOT/Cargo.toml")"
PKG="mi-hyperconnect"
ARCH="amd64"
DEB_VERSION="${DEB_VERSION:-${VERSION}-1~ubuntu26.04}"
BIN="${BIN:-$REPO_ROOT/target/x86_64-unknown-linux-gnu/release/mi-hyperconnect}"
PLUGIN_BIN="${PLUGIN_BIN:-$REPO_ROOT/target/x86_64-unknown-linux-gnu/release/mi-mirror-linux}"
DIST="${DIST:-$REPO_ROOT/dist}"
STAGE="$DIST/deb-stage/$PKG"
OUT_DIR="$DIST"
git_ident() {
    local name email
    name="$(git -C "$REPO_ROOT" config user.name 2>/dev/null || true)"
    email="$(git -C "$REPO_ROOT" config user.email 2>/dev/null || true)"
    if [ -n "$name" ] && [ -n "$email" ]; then
        printf '%s <%s>' "$name" "$email"
    else
        printf 'Mi HyperConnect Lite Contributors <noreply@example.com>'
    fi
}
MAINTAINER="${MAINTAINER:-$(git_ident)}"
LOGO="$REPO_ROOT/docs/images/logo.svg"

command -v dpkg-deb >/dev/null || { echo "dpkg-deb is required" >&2; exit 1; }
[ -x "$BIN" ] || { echo "release binary not found: $BIN" >&2; exit 1; }
[ -x "$PLUGIN_BIN" ] || { echo "mirror plugin binary not found: $PLUGIN_BIN" >&2; exit 1; }
[ -n "$VERSION" ] || { echo "cannot parse workspace version from Cargo.toml" >&2; exit 1; }

reported="$("$BIN" --version | awk '{print $NF}')"
if [ "$reported" != "$VERSION" ]; then
    echo "binary version '$reported' does not match Cargo.toml version '$VERSION'" >&2
    exit 1
fi

need_glibc="$(objdump -T "$BIN" | grep -oE 'GLIBC_[0-9]+\.[0-9]+' | sed 's/GLIBC_//' | sort -Vu | tail -1)"
plugin_glibc="$(objdump -T "$PLUGIN_BIN" | grep -oE 'GLIBC_[0-9]+\.[0-9]+' | sed 's/GLIBC_//' | sort -Vu | tail -1)"
if [ -n "$plugin_glibc" ] && dpkg --compare-versions "$plugin_glibc" gt "$need_glibc"; then
    need_glibc="$plugin_glibc"
fi

rm -rf "$STAGE"
mkdir -p "$STAGE/DEBIAN" \
    "$STAGE/usr/bin" \
    "$STAGE/usr/share/applications" \
    "$STAGE/usr/share/icons/hicolor/scalable/apps" \
    "$STAGE/usr/share/doc/$PKG"

install -m 0755 "$BIN" "$STAGE/usr/bin/$PKG"
install -m 0755 "$PLUGIN_BIN" "$STAGE/usr/bin/mi-mirror-linux"
install -m 0644 "$REPO_ROOT/packaging/ubuntu/mi-hyperconnect.desktop" "$STAGE/usr/share/applications/$PKG.desktop"
install -m 0644 "$LOGO" "$STAGE/usr/share/icons/hicolor/scalable/apps/$PKG.svg"

for size in 32 48 64 128 256 512; do
    dir="$STAGE/usr/share/icons/hicolor/${size}x${size}/apps"
    mkdir -p "$dir"
    rsvg-convert -w "$size" -h "$size" "$LOGO" -o "$dir/$PKG.png"
    chmod 0644 "$dir/$PKG.png"
done

install -m 0644 "$REPO_ROOT/LICENSE" "$STAGE/usr/share/doc/$PKG/LICENSE"
install -m 0644 "$REPO_ROOT/THIRD_PARTY_NOTICES.md" "$STAGE/usr/share/doc/$PKG/THIRD_PARTY_NOTICES.md"
install -m 0644 "$REPO_ROOT/CHANGELOG.md" "$STAGE/usr/share/doc/$PKG/CHANGELOG.md"
install -m 0644 "$REPO_ROOT/README.md" "$STAGE/usr/share/doc/$PKG/README.md"

cat > "$STAGE/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
exit 0
EOF
cp "$STAGE/DEBIAN/postinst" "$STAGE/DEBIAN/postrm"
chmod 0755 "$STAGE/DEBIAN/postinst" "$STAGE/DEBIAN/postrm"

installed_size="$(du -sk "$STAGE" | awk '{print $1}')"
cat > "$STAGE/DEBIAN/control" <<EOF
Package: $PKG
Version: $DEB_VERSION
Architecture: $ARCH
Maintainer: $MAINTAINER
Installed-Size: $installed_size
Depends: libc6 (>= $need_glibc), libgcc-s1, libgl1, libegl1, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libwayland-egl1, libwayland-cursor0, libdbus-1-3, libxcb1, libxcb-icccm4, libxcb-image0, libxcb-keysyms1, libxcb-randr0, libxcb-render0, libxcb-render-util0, libxcb-shape0, libxcb-shm0, libxcb-sync1, libxcb-xfixes0, libxcb-xkb1, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxrandr2, libxinerama1, libxrender1, libfontconfig1, libfreetype6, libasound2t64, libavcodec62, libavformat62, libavutil60, libswscale9, libswresample6
Recommends: wl-clipboard, xdg-desktop-portal
Section: net
Priority: optional
Homepage: https://github.com/Aurum807/mi-hyperconnect-lite
Description: Native Xiaomi HyperConnect file transfer and clipboard sync (Rust)
 Mi HyperConnect Lite is an independent, third-party Rust implementation of
 Xiaomi HyperConnect / Lyra interoperability for Linux. It discovers Xiaomi
 phones and tablets on the LAN via mDNS, exchanges files bidirectionally
 over encrypted MiExpress TCP, and syncs the system clipboard without
 running Electron or any Xiaomi proprietary binaries.
 .
 This package is a locally built Ubuntu 26.04 (resolute) amd64 build of
 upstream v$VERSION (https://github.com/Aurum807/mi-hyperconnect-lite).
EOF

desktop-file-validate "$STAGE/usr/share/applications/$PKG.desktop"

(
    cd "$STAGE"
    find usr -type f -print0 | sort -z | xargs -0 md5sum > DEBIAN/md5sums
    chmod 0644 DEBIAN/md5sums
)

mkdir -p "$OUT_DIR"
DEB="$OUT_DIR/${PKG}_${DEB_VERSION}_${ARCH}.deb"
dpkg-deb --build --root-owner-group "$STAGE" "$DEB" >/dev/null
( cd "$OUT_DIR" && sha256sum "$(basename "$DEB")" > "${PKG}_${DEB_VERSION}_${ARCH}.deb.sha256" )

echo "built: $DEB"
dpkg-deb --info "$DEB" | sed -n '1,25p'
