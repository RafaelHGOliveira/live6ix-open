#!/bin/bash
# Runs one config under the game guard. Usage: go.sh <cfg.json> [timeout-s]
pwsh -NoProfile -File "$HOME/bin/game-running.ps1" | grep -q FREE || { echo "BUSY: not running"; exit 3; }
export SCREEN_SHARE_FFMPEG="${SCREEN_SHARE_FFMPEG:-C:/Users/Rafael/AppData/Local/Temp/claude/b06ffa146f0d9f12/71e5d805-f3c9-485e-b85e-d253c606e481/scratchpad/ffpin/x/ffmpeg.exe}"
export MEDIAMTX_EXE="${MEDIAMTX_EXE:-C:/Users/Rafael/AppData/Local/Temp/claude/b06ffa146f0d9f12/71e5d805-f3c9-485e-b85e-d253c606e481/scratchpad/ffpin/x/mediamtx.exe}"
cd "$(dirname "$0")"
timeout "${2:-150}" node run.mjs "$1" 2>&1 | tail -3
node summarize.mjs "$(node -e "const c=JSON.parse(require('fs').readFileSync(process.argv[1]));console.log(process.env.TEMP+'/i74/out/'+c.name+'.json')" "$1")"
