#!/usr/bin/env bash
# Builds LazyPoe2 for Linux (Hyprland) and installs it for this user:
#   ~/.local/bin/lazypoe2, an app launcher entry, and its icon.
#
#   scripts/linux/install.sh
set -euo pipefail

cd "$(dirname "$0")/../.."

for tool in grim tesseract hyprctl; do
  command -v "$tool" >/dev/null || echo "warning: $tool not found (needed at runtime)" >&2
done

npm install --no-audit --no-fund
npx tauri build --no-bundle

install -Dm755 src-tauri/target/release/lazy-poe2 "$HOME/.local/bin/lazypoe2"
install -Dm644 src-tauri/icons/128x128.png "$HOME/.local/share/icons/hicolor/128x128/apps/lazypoe2.png"
install -Dm644 /dev/stdin "$HOME/.local/share/applications/lazypoe2.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=LazyPoe2
Comment=Path of Exile 2 crafting overlay
Exec=$HOME/.local/bin/lazypoe2
Icon=lazypoe2
Categories=Game;Utility;
Terminal=false
EOF

echo "Installed: $HOME/.local/bin/lazypoe2 (launch LazyPoe2 from the app launcher)"
