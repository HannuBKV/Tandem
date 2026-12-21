#!/usr/bin/env bash
# Build an Ubuntu .deb for Tandem into dist/.
#
#   scripts/build-deb.sh
#
# Requires: cargo, dpkg-deb. Outputs dist/tandem_<version>_<arch>.deb.
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$(pwd)"

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)"
ARCH="$(dpkg --print-architecture)"
STAGE="dist/stage-tandem_${VERSION}_${ARCH}"
OUT="dist/tandem_${VERSION}_${ARCH}.deb"

echo "==> Building release binary"
cargo build --release

rm -rf "$STAGE"
mkdir -p "$STAGE/DEBIAN" \
         "$STAGE/usr/bin" \
         "$STAGE/usr/share/applications" \
         "$STAGE/usr/share/icons/hicolor/scalable/apps" \
         "$STAGE/usr/share/metainfo" \
         "$STAGE/usr/share/doc/tandem"

install -m 0755 target/release/tandem "$STAGE/usr/bin/tandem"
install -m 0644 packaging/dev.tandem.Tandem.desktop \
    "$STAGE/usr/share/applications/dev.tandem.Tandem.desktop"
install -m 0644 packaging/dev.tandem.Tandem.svg \
    "$STAGE/usr/share/icons/hicolor/scalable/apps/dev.tandem.Tandem.svg"
install -m 0644 packaging/dev.tandem.Tandem.metainfo.xml \
    "$STAGE/usr/share/metainfo/dev.tandem.Tandem.metainfo.xml"
install -m 0644 README.md "$STAGE/usr/share/doc/tandem/README.md"
install -m 0644 LICENSE.md "$STAGE/usr/share/doc/tandem/LICENSE.md"
install -m 0644 packaging/copyright "$STAGE/usr/share/doc/tandem/copyright"

INSTALLED_SIZE="$(du -sk "$STAGE" | cut -f1)"

cat > "$STAGE/DEBIAN/control" <<EOF
Package: tandem
Version: $VERSION
Section: utils
Priority: optional
Architecture: $ARCH
Installed-Size: $INSTALLED_SIZE
Depends: libc6, libgtk-4-1, libadwaita-1-0, libvte-2.91-gtk4-0, libglib2.0-0t64, libgdk-pixbuf-2.0-0
Recommends: gvfs-backends, ripgrep, poppler-utils, gstreamer1.0-tools
Maintainer: Hannu <hannu@localhost>
Description: dual-pane file manager for GNOME
 A native GTK4 and Libadwaita file manager with two independent panes,
 tabs, previews, a per-tab terminal, file operations with conflict
 handling, and session restore.
EOF

dpkg-deb --root-owner-group --build "$STAGE" "$OUT"
rm -rf "$STAGE"
echo "==> Wrote $ROOT/$OUT"
