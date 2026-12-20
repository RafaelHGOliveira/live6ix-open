#!/bin/bash
# Runs the given config files one after another, each only when the PC is free of games (retries on BUSY).
for c in "$@"; do
  c="$(realpath "$c")"
  echo "######## $c"
  while :; do
    pwsh -NoProfile -File "$HOME/bin/game-running.ps1" -WaitFree >/dev/null 2>&1
    out="$("$(dirname "$0")/go.sh" "$c" 2>&1 | cut -c1-900)"
    case "$out" in BUSY*) sleep 20; continue;; esac
    echo "$out"; break
  done
done
