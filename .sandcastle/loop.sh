#!/usr/bin/env bash
# The Sandcastle loop: one ticket after another, stacking PRs without waiting for merges.
# When nothing is eligible (dependency without a PR, or on different stacks),
# waits 10 min and looks again. Stops when the queue is empty or on error.
# Runs on the VPS under the systemd unit sandcastle@live6ix-local (vps-agents repo); stop it
# through the unit, not with pkill. AGENTS.md, "Sandcastle loop"
set -u
repo=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo"
export PATH=$HOME/.local/bin:$PATH
log=${SANDCASTLE_LOG:-$(dirname "$repo")/sandcastle-loop-$(basename "$repo").log}
waiting=
while true; do
  git checkout -q main && git pull -q --ff-only
  # niced: agents, cargo and the suite share 2 vCPU with the VPS's live services
  out=$(nice -n 19 npx tsx .sandcastle/main.mts 2>&1); rc=$?
  if [ $rc -ne 0 ]; then
    printf '%s\n' "$out" | grep -v -E '^\s+at |npm notice' | tail -8 >>"$log"
    echo "$(date -Is) END: main.mts failed (rc=$rc)" >>"$log"; break
  fi
  if printf '%s' "$out" | grep -q 'No open ticket'; then
    echo "$(date -Is) END: queue empty" >>"$log"; break
  fi
  if printf '%s' "$out" | grep -q 'No eligible ticket'; then
    [ -n "$waiting" ] || { echo "$(date -Is) nothing eligible; waiting for merges" >>"$log"; waiting=1; }
    sleep 600; continue
  fi
  waiting=
  printf '%s\n' "$out" | grep -E '^Ticket #|^PR opened|^PR create failed|^Done:|^Agent made no|Suite' | sed "s/^/$(date -Is) /" >>"$log"
done
