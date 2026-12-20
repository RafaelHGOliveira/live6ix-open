#!/bin/bash
# Round 1: the distributed LGPL ffmpeg.exe. Waits for the PC to be free of games before the build and between runs.
cd "$(dirname "$0")/.."
export SCREEN_SHARE_FFMPEG="${SCREEN_SHARE_FFMPEG:?}"
export MEDIAMTX_EXE="${MEDIAMTX_EXE:?}"
harness/batch.sh harness/cfg/r1-h264-1v.json harness/cfg/r1-h265-1v.json harness/cfg/r1-av1-1v.json harness/cfg/r1-h264-openh264-1v.json harness/cfg/r1-h264-5v.json harness/cfg/r1-h264-5v-bwe20.json harness/cfg/r1-h264-loss.json harness/cfg/r1-h264-firefox.json harness/cfg/r1-av1-firefox.json harness/cfg/r1-h264-5v-bwe10.json harness/cfg/r1-mtx-h264-5v.json
