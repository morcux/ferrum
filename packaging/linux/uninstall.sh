#!/bin/sh
# Removes what packaging/linux/install.sh installed. Settings
# (~/.config/ferrum) and language servers (~/.local/share/ferrum) stay.
set -eu

lib_dir="${FERRUM_LIB_DIR:-$HOME/.local/lib/ferrum}"
bin_dir="${FERRUM_BIN_DIR:-$HOME/.local/bin}"
data_dir="${XDG_DATA_HOME:-$HOME/.local/share}"
app_id=dev.ferrum.editor

rm -f "$lib_dir/ferrum" "$bin_dir/ferrum" "$bin_dir/ferrum-mv" "$data_dir/applications/$app_id.desktop"
rmdir "$lib_dir" 2>/dev/null || true
for s in 48 64 128 256 512; do
  rm -f "$data_dir/icons/hicolor/${s}x${s}/apps/$app_id.png"
done
update-desktop-database "$data_dir/applications" >/dev/null 2>&1 || true
gtk-update-icon-cache -q -t "$data_dir/icons/hicolor" >/dev/null 2>&1 || true
echo "ferrum removed (kept: ~/.config/ferrum, ~/.local/share/ferrum)"
