#!/bin/bash
# Runs one config under the game guard. Usage: go.sh <cfg.json> [timeout-s]
# Env: SCREEN_SHARE_FFMPEG (the ffmpeg.exe under test, required), MEDIAMTX_EXE (only for mode "mediamtx").
pwsh -NoProfile -File "$HOME/bin/game-running.ps1" | grep -q FREE || { echo "BUSY: not running"; exit 3; }
: "${SCREEN_SHARE_FFMPEG:?set SCREEN_SHARE_FFMPEG to the ffmpeg.exe under test}"
export SCREEN_SHARE_FFMPEG MEDIAMTX_EXE
cd "$(dirname "$0")"
timeout "${2:-150}" node run.mjs "$1" 2>&1 | tail -3
node summarize.mjs "$(node -e "const c=JSON.parse(require('fs').readFileSync(process.argv[1]));console.log(process.env.TEMP+'/i74/out/'+c.name+'.json')" "$1")"
