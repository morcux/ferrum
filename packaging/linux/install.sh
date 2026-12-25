#!/bin/sh
# Builds Ferrum and installs it for the current user on Linux (no root).
#
#   packaging/linux/install.sh
#
# Result:
#   ~/.local/lib/ferrum/ferrum                        the app
#   ~/.local/bin/ferrum                               CLI: `ferrum .`, `ferrum file.rs`
#   ~/.local/share/applications/dev.ferrum.editor.desktop   app menu, "Open With"
#   ~/.local/share/icons/hicolor/*/apps/dev.ferrum.editor.png
# Override with FERRUM_LIB_DIR / FERRUM_BIN_DIR / XDG_DATA_HOME.
# Re-run to update; packaging/linux/uninstall.sh removes it again.
set -eu

here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
lib_dir="${FERRUM_LIB_DIR:-$HOME/.local/lib/ferrum}"
bin_dir="${FERRUM_BIN_DIR:-$HOME/.local/bin}"
data_dir="${XDG_DATA_HOME:-$HOME/.local/share}"
app_id=dev.ferrum.editor

# ---- build requirements ----------------------------------------------------
if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
missing=""
command -v cargo >/dev/null 2>&1 || missing="$missing rust"
command -v cc >/dev/null 2>&1 || missing="$missing cc"
command -v pkg-config >/dev/null 2>&1 || missing="$missing pkg-config"
if command -v pkg-config >/dev/null 2>&1; then
  for lib in fontconfig xcb xkbcommon xkbcommon-x11; do
    pkg-config --exists "$lib" || missing="$missing $lib"
  done
fi
if [ -n "$missing" ]; then
  echo "ferrum: missing build requirements:$missing" >&2
  echo >&2
  if command -v apt-get >/dev/null 2>&1; then
    echo "  sudo apt install build-essential pkg-config libfontconfig-dev libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev" >&2
  elif command -v dnf >/dev/null 2>&1; then
    echo "  sudo dnf install gcc gcc-c++ make pkgconf-pkg-config fontconfig-devel libxcb-devel libxkbcommon-devel libxkbcommon-x11-devel" >&2
  elif command -v pacman >/dev/null 2>&1; then
    echo "  sudo pacman -S --needed base-devel fontconfig libxcb libxkbcommon libxkbcommon-x11" >&2
  elif command -v zypper >/dev/null 2>&1; then
    echo "  sudo zypper install gcc gcc-c++ make pkg-config fontconfig-devel libxcb-devel libxkbcommon-devel libxkbcommon-x11-devel" >&2
  else
    echo "  install a C/C++ toolchain, pkg-config and the development packages of: fontconfig, libxcb, libxkbcommon, libxkbcommon-x11" >&2
  fi
  case "$missing" in
    *" rust"*) echo "  Rust: curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh   (the pinned toolchain installs itself)" >&2 ;;
  esac
  exit 1
fi

echo "==> building release (the first build takes a while)"
(cd "$repo" && cargo build --release --locked -p app)
built="${CARGO_TARGET_DIR:-$repo/target}/release/app"

echo "==> installing $lib_dir/ferrum"
mkdir -p "$lib_dir" "$bin_dir"
# a new file, then rename: a running Ferrum keeps its old binary
install -m 755 "$built" "$lib_dir/ferrum.new"
mv -f "$lib_dir/ferrum.new" "$lib_dir/ferrum"

echo "==> installing icons and $data_dir/applications/$app_id.desktop"
for s in 48 64 128 256 512; do
  dir="$data_dir/icons/hicolor/${s}x${s}/apps"
  mkdir -p "$dir"
  "$lib_dir/ferrum" --render-icon "$dir/$app_id.png" "" "$s"
done
mkdir -p "$data_dir/applications"
sed "s|@CLI@|$bin_dir/ferrum|g" "$here/ferrum.desktop" > "$data_dir/applications/$app_id.desktop"
# refresh the menu / icon caches where the tools exist
update-desktop-database "$data_dir/applications" >/dev/null 2>&1 || true
gtk-update-icon-cache -q -t "$data_dir/icons/hicolor" >/dev/null 2>&1 || true

echo "==> installing $bin_dir/ferrum"
sed "s|@BIN@|$lib_dir/ferrum|g" "$here/ferrum-cli.sh" > "$bin_dir/ferrum.new"
chmod 755 "$bin_dir/ferrum.new"
mv -f "$bin_dir/ferrum.new" "$bin_dir/ferrum"
install -m 755 "$here/../ferrum-mv.py" "$bin_dir/ferrum-mv"
case ":$PATH:" in
  *":$bin_dir:"*) ;;
  *) echo "    note: $bin_dir is not in PATH" ;;
esac

echo "done: open Ferrum from the app menu, or run: ferrum ."
