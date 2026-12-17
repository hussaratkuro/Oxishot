#!/usr/bin/env bash
# Builds Oxishot and installs it for this user so it shows up in rofi (and
# every other app launcher). The command name comes from Cargo.toml's `name`.
set -euo pipefail

project_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$project_dir"
name="$(sed -n 's/^name *= *"\(.*\)"/\1/p' Cargo.toml | head -1)"
export PATH="$HOME/.cargo/bin:$PATH"

cargo build --release
install -Dm755 "target/release/$name" "$HOME/.local/bin/$name"
install -Dm644 oxishot.png "$HOME/.local/share/icons/$name/$name.png"
mkdir -p "$HOME/.local/share/applications"
cat > "$HOME/.local/share/applications/$name.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Oxishot
GenericName=Screenshot
Comment=Capture a region, window or monitor and annotate it
Exec=$HOME/.local/bin/$name
TryExec=$HOME/.local/bin/$name
Icon=$HOME/.local/share/icons/$name/$name.png
Terminal=false
Categories=Graphics;Utility;
Keywords=screenshot;screen;capture;snip;annotate;print;
StartupNotify=true
StartupWMClass=$name
Actions=region;window;monitor;all;

[Desktop Action region]
Name=Capture a region
Exec=$HOME/.local/bin/$name region --edit --wait-ms 300

[Desktop Action window]
Name=Capture the focused window
Exec=$HOME/.local/bin/$name window --edit --wait-ms 300

[Desktop Action monitor]
Name=Capture this monitor
Exec=$HOME/.local/bin/$name monitor --edit --wait-ms 300

[Desktop Action all]
Name=Capture all monitors
Exec=$HOME/.local/bin/$name all --edit --wait-ms 300
EOF

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$HOME/.local/share/applications"
fi

echo "Installed $name in $HOME/.local/bin (rofi lists it as \"Oxishot\")"
echo "Bind a key to it, for example: oxishot region --copy --save"
