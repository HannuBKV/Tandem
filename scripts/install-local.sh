#!/usr/bin/env bash
# Install Tandem for the current user so it appears in the Ubuntu app grid
# (no sudo): release binary in ~/.local/bin, desktop entry, icon, metainfo.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build --release

install -Dm755 target/release/tandem "$HOME/.local/bin/tandem"
install -Dm644 packaging/dev.tandem.Tandem.desktop \
  "$HOME/.local/share/applications/dev.tandem.Tandem.desktop"
install -Dm644 packaging/dev.tandem.Tandem.svg \
  "$HOME/.local/share/icons/hicolor/scalable/apps/dev.tandem.Tandem.svg"
install -Dm644 packaging/dev.tandem.Tandem.metainfo.xml \
  "$HOME/.local/share/metainfo/dev.tandem.Tandem.metainfo.xml"

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$HOME/.local/share/applications" >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -q -t "$HOME/.local/share/icons/hicolor" >/dev/null 2>&1 || true
fi

echo "Installed Tandem:"
echo "  binary:  $HOME/.local/bin/tandem"
echo "  launcher: $HOME/.local/share/applications/dev.tandem.Tandem.desktop"
echo "  icon:    $HOME/.local/share/icons/hicolor/scalable/apps/dev.tandem.Tandem.svg"
