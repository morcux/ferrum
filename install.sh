#!/bin/sh
# Installs or updates Ferrum for the current user, on macOS and Linux:
#
#   curl -fsSL https://raw.githubusercontent.com/morcux/ferrum/main/install.sh | sh
#
# Takes the latest release; where there is none for this machine, builds from
# source (installing Rust through rustup if needed).
# FERRUM_FROM_SOURCE=1 always builds, FERRUM_NO_MODIFY_PATH=1 leaves the shell
# profile alone.
set -eu

REPO="${FERRUM_REPO:-morcux/ferrum}"
BASE="${FERRUM_RELEASES:-https://github.com/$REPO/releases/latest/download}"
SOURCE="${FERRUM_SOURCE:-https://github.com/$REPO.git}"

say() { echo "ferrum: $*"; }
die() {
  echo "ferrum: $*" >&2
  exit 1
}

from_release() {
  say "downloading $name"
  curl -fsSL "$BASE/$name.tar.gz" -o "$tmp/$name.tar.gz" 2>/dev/null || return 1
  curl -fsSL "$BASE/$name.tar.gz.sha256" -o "$tmp/$name.tar.gz.sha256" || die "the release has no checksum"
  if command -v sha256sum >/dev/null 2>&1; then
    (cd "$tmp" && sha256sum -c "$name.tar.gz.sha256" >/dev/null) || die "the download is damaged, try again"
  else
    (cd "$tmp" && shasum -a 256 -c "$name.tar.gz.sha256" >/dev/null) || die "the download is damaged, try again"
  fi
  tar -C "$tmp" -xzf "$tmp/$name.tar.gz"
  "$tmp/$name/packaging/$os/install.sh"
}

from_source() {
  command -v git >/dev/null 2>&1 || die "git is needed to build from source"
  if [ -f "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
  if ! command -v cargo >/dev/null 2>&1; then
    say "installing Rust (rustup)"
    curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs -o "$tmp/rustup.sh"
    sh "$tmp/rustup.sh" -y --profile minimal --default-toolchain none
    . "$HOME/.cargo/env"
  fi
  say "getting the source"
  git clone --quiet --depth 1 "$SOURCE" "$tmp/source"
  "$tmp/source/packaging/$os/install.sh"
}

add_to_path() {
  bin_dir="${FERRUM_BIN_DIR:-$HOME/.local/bin}"
  case ":$PATH:" in
    *":$bin_dir:"*) return ;;
  esac
  [ -z "${FERRUM_NO_MODIFY_PATH:-}" ] || return 0
  case "${SHELL:-}" in
    */zsh) profile="${ZDOTDIR:-$HOME}/.zshrc" ;;
    */bash) profile="$HOME/.bashrc" ;;
    *)
      say "add $bin_dir to your PATH to use the ferrum command"
      return
      ;;
  esac
  line="export PATH=\"$bin_dir:\$PATH\""
  if ! grep -qsF "$line" "$profile"; then
    printf '\n%s\n' "$line" >>"$profile"
    say "added $bin_dir to PATH in $profile (open a new terminal)"
  fi
}

# in a function, so that a half-downloaded script does nothing
main() {
  case "$(uname -s)" in
    Darwin) os=macos ;;
    Linux) os=linux ;;
    *) die "only macOS and Linux are supported" ;;
  esac
  case "$(uname -m)" in
    arm64 | aarch64) arch=arm64 ;;
    x86_64 | amd64) arch=x86_64 ;;
    *) arch=other ;;
  esac
  name="ferrum-$os-$arch"
  command -v curl >/dev/null 2>&1 || die "curl is needed"
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT

  if [ -n "${FERRUM_FROM_SOURCE:-}" ]; then
    from_source
  elif ! curl -fsIL "$BASE/$name.tar.gz" >/dev/null 2>&1; then
    say "no release for this machine, building from source"
    from_source
  else
    from_release || die "the installation failed"
  fi
  add_to_path
  command -v npm >/dev/null 2>&1 ||
    say "the Claude panel and some language servers need Node.js: https://nodejs.org"
}

main
