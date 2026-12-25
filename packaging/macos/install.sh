#!/bin/bash
# Builds Ferrum (or takes `bin/ferrum` of a downloaded release) and installs it as a macOS app + `ferrum` terminal command.
#
#   packaging/macos/install.sh
#
# Result:
#   ~/Applications/Ferrum.app   (Spotlight, Launchpad, Dock, Finder "Open With")
#   ~/.local/bin/ferrum         (CLI: `ferrum .`, `ferrum file.rs`)
# Override with FERRUM_APP_DIR / FERRUM_BIN_DIR.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
app_dir="${FERRUM_APP_DIR:-$HOME/Applications}"
bin_dir="${FERRUM_BIN_DIR:-$HOME/.local/bin}"
app="$app_dir/Ferrum.app"
version=$(grep -m1 '^version' "$repo/Cargo.toml" | cut -d'"' -f2)

built="$repo/bin/ferrum"
if [ ! -x "$built" ]; then
  if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
  if ! xcode-select -p >/dev/null 2>&1; then
    echo "ferrum: the Command Line Tools are missing: run 'xcode-select --install' and try again" >&2
    exit 1
  fi
  if ! command -v cargo >/dev/null 2>&1; then
    echo "ferrum: Rust is missing: install it from https://rustup.rs and try again" >&2
    exit 1
  fi
  echo "==> building release (the first build takes a while)"
  (cd "$repo" && cargo build --release --locked -p app)
  built="${CARGO_TARGET_DIR:-$repo/target}/release/app"
fi

echo "==> rendering icon"
tmp=$(mktemp -d)
icns="$tmp/ferrum.icns"
"$built" --render-icon "$tmp/icon.png"
mkdir "$tmp/ferrum.iconset"
for s in 16 32 128 256 512; do
  sips -z $s $s "$tmp/icon.png" --out "$tmp/ferrum.iconset/icon_${s}x${s}.png" >/dev/null
  sips -z $((s * 2)) $((s * 2)) "$tmp/icon.png" --out "$tmp/ferrum.iconset/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$tmp/ferrum.iconset" -o "$icns"

echo "==> assembling $app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$built" "$app/Contents/MacOS/ferrum"
cp "$icns" "$app/Contents/Resources/ferrum.icns"
sed "s/@VERSION@/$version/g" "$here/Info.plist" > "$app/Contents/Info.plist"
codesign --force --deep --sign - "$app" >/dev/null 2>&1 || true
# register with Launch Services so Spotlight / Open With pick it up now
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$app" || true
mdimport "$app" >/dev/null 2>&1 || true  # index for Spotlight right away

# Notifications for Claude in Ferrum (~/.claude/hooks/notify.sh) show the
# icon and name of the app that posts them: a terminal-notifier copy
# branded as Ferrum.
src=""
for c in /opt/homebrew/opt/terminal-notifier/terminal-notifier.app \
         /usr/local/opt/terminal-notifier/terminal-notifier.app \
         "$app_dir/Claude Code Notifier.app"; do
  [ -x "$c/Contents/MacOS/terminal-notifier" ] && { src="$c"; break; }
done
if [ -n "$src" ]; then
  notifier="$app_dir/Ferrum Notifier.app"
  echo "==> assembling $notifier"
  rm -rf "$notifier"
  cp -R "$src" "$notifier"
  rm -f "$notifier/Contents/Resources/"*.icns
  cp "$icns" "$notifier/Contents/Resources/ferrum.icns"
  pb=/usr/libexec/PlistBuddy
  plist="$notifier/Contents/Info.plist"
  $pb -c "Set :CFBundleIdentifier dev.ferrum.notifier" "$plist"
  $pb -c "Set :CFBundleIconFile ferrum" "$plist"
  $pb -c "Set :CFBundleName Ferrum" "$plist"
  $pb -c "Set :CFBundleDisplayName Ferrum" "$plist" 2>/dev/null || $pb -c "Add :CFBundleDisplayName string Ferrum" "$plist"
  codesign --force --deep --sign - "$notifier" >/dev/null 2>&1 || true
  /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$notifier" || true
else
  echo "    note: terminal-notifier not found (brew install terminal-notifier) — Claude notifications keep their icon"
fi
rm -rf "$tmp"

echo "==> installing $bin_dir/ferrum"
mkdir -p "$bin_dir"
install -m 755 "$here/ferrum-cli.sh" "$bin_dir/ferrum"
install -m 755 "$here/../ferrum-mv.py" "$bin_dir/ferrum-mv"
case ":$PATH:" in
  *":$bin_dir:"*) ;;
  *) echo "    note: $bin_dir is not in PATH" ;;
esac

echo "done: open Ferrum from Spotlight, or run: ferrum ."
