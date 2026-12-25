#!/bin/sh
# ferrum [path] — open a folder or file in Ferrum, like VS Code's `code`.
#   ferrum          launch / bring Ferrum to the front
#   ferrum .        open the current folder
#   ferrum file.rs  open a file (in the window whose folder contains it)
# Each Ferrum window is its own process listening on
# ~/.config/ferrum/instances/<pid>.sock; `ferrum-bin --open` passes the request
# to a running one (which routes it to the window that has the folder, or a
# new window). Otherwise the app starts.

BIN="${FERRUM_BIN:-@BIN@}"

if [ ! -x "$BIN" ]; then
  echo "ferrum: $BIN is missing; run packaging/linux/install.sh again" >&2
  exit 1
fi

# start the app detached from this terminal
launch() {
  if command -v setsid >/dev/null 2>&1; then
    setsid -f "$BIN" "$@" </dev/null >/dev/null 2>&1
  else
    nohup "$BIN" "$@" </dev/null >/dev/null 2>&1 &
  fi
}

if [ $# -eq 0 ]; then
  "$BIN" --open || launch
  exit 0
fi

for target in "$@"; do
  if [ ! -e "$target" ]; then
    echo "ferrum: $target: no such file or directory" >&2
    exit 1
  fi
  if [ -d "$target" ]; then
    abs=$(cd "$target" && pwd -P)
  else
    abs="$(cd "$(dirname "$target")" && pwd -P)/$(basename "$target")"
  fi
  "$BIN" --open "$abs" && continue
  # not running: start it with this path
  launch "$abs"
  # further paths go through its socket once it is up
  i=0
  while ! ls "$HOME/.config/ferrum/instances"/*.sock >/dev/null 2>&1 && [ $i -lt 50 ]; do sleep 0.1; i=$((i + 1)); done
done
