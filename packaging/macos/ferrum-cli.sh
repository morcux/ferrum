#!/bin/sh
# ferrum [path] — open a folder or file in Ferrum, like VS Code's `code`.
#   ferrum          launch / bring Ferrum to the front
#   ferrum .        open the current folder
#   ferrum file.rs  open a file (in the window whose folder contains it)
# Each Ferrum window is its own process listening on
# ~/.config/ferrum/instances/<pid>.sock; any of them routes the request (to
# the window that has the folder, or a new window). Otherwise the app starts.

APP="${FERRUM_APP:-$HOME/Applications/Ferrum.app}"
DIR="$HOME/.config/ferrum/instances"

if [ $# -eq 0 ]; then
  exec open -a "$APP"
fi

send() {
  for sock in "$DIR"/*.sock; do
    [ -S "$sock" ] || continue
    printf '%s\n' "$1" | nc -w 2 -U "$sock" 2>/dev/null && return 0
  done
  return 1
}

for target in "$@"; do
  if [ ! -e "$target" ]; then
    echo "ferrum: $target: no such file or directory" >&2
    exit 1
  fi
  dir=$(cd "$(dirname "$target")" && pwd -P)
  abs="$dir/$(basename "$target")"
  [ -d "$target" ] && abs=$(cd "$target" && pwd -P)

  req=$(printf '%s' "$abs" | /usr/bin/python3 -c 'import json,sys; print(json.dumps({"open": sys.stdin.read()}))' 2>/dev/null) ||
    req="{\"open\":\"$abs\"}"
  send "$req" && continue
  # not running: start it with this path
  open -n -a "$APP" --args "$abs"
  # further paths go through its socket once it is up
  i=0
  while ! ls "$DIR"/*.sock >/dev/null 2>&1 && [ $i -lt 50 ]; do sleep 0.1; i=$((i + 1)); done
done
