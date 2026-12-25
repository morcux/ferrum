#!/bin/sh
# Packs a built Ferrum into dist/ferrum-<os>-<arch>.tar.gz for a GitHub release.
# The archive has the binary as bin/ferrum next to packaging/, whose install
# scripts then skip the build.
set -eu

repo="$(cd "$(dirname "$0")/.." && pwd)"
case "$(uname -s)" in
  Darwin) os=macos ;;
  *) os=linux ;;
esac
case "$(uname -m)" in
  arm64 | aarch64) arch=arm64 ;;
  *) arch=x86_64 ;;
esac
name="ferrum-$os-$arch"

(cd "$repo" && cargo build --release --locked -p app)
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/$name/bin" "$repo/dist"
cp "${CARGO_TARGET_DIR:-$repo/target}/release/app" "$tmp/$name/bin/ferrum"
strip "$tmp/$name/bin/ferrum"
if [ "$os" = macos ]; then codesign --force --sign - "$tmp/$name/bin/ferrum"; fi
cp -R "$repo/packaging" "$repo/Cargo.toml" "$repo/LICENSE" "$tmp/$name/"
cp "$repo/crates/app/assets/NOTICE.md" "$tmp/$name/"
tar -C "$tmp" -czf "$repo/dist/$name.tar.gz" "$name"
cd "$repo/dist"
if command -v sha256sum >/dev/null 2>&1; then
  sha256sum "$name.tar.gz" >"$name.tar.gz.sha256"
else
  shasum -a 256 "$name.tar.gz" >"$name.tar.gz.sha256"
fi
echo "dist/$name.tar.gz"
