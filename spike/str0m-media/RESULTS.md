# Spike #74 results log (str0m 0.26.0 in-process media, throwaway)

Every round is appended as it finishes. Digests of each run are in `harness/results/<round>/<name>.txt`
(produced by `harness/summarize.mjs` from the run's JSON), configs in `harness/cfg/<name>.json`.
Run one: `SCREEN_SHARE_FFMPEG=<ffmpeg.exe> harness/go.sh harness/cfg/<name>.json` (waits for no game: it refuses on BUSY).

Common setup: Windows 11, NVIDIA GPU (NVENC), capture = `gfxcapture` of a moving test window (`motion.html`,
1920x1080), 60 fps, 10 Mbps CBR, GOP 2 s (120 frames), no B-frames, Opus 128 kbit/s from a generated tone,
FFmpeg `rtp` muxer to loopback UDP (video 5004, audio 5006, `pkt_size=1100`), the spike (`src/main.rs`) in RTP mode,
real browsers via Playwright (Chromium and Edge headless, Firefox headless with a temp profile), each page one
`RTCPeerConnection` that POSTs its offer to `/whep`. "Measured" = a number in the run's JSON from the browser's
`getStats()`, a pixel check of the `<video>`, or the server's `/stats`.

## Round 0 — recovered from the previous session (2026-12-19, 10:47-12:40 local)

The previous agent's runs were not lost: their JSON was still in `%TEMP%\i74\out`. Digests copied to
`harness/results/round0/`. Caveats, so none of this is read as stronger than it is:

- FFmpeg used was **not** the distributed LGPL build: it was `ffmpeg.exe` of the previous Release bundle
  (SHA-256 `545988b1b211351dcafaa2b0f3135aabe4c29a7f62f7c943339a5258e8fbe78b`, 10 MB, `n9.0.2-22-g46d8f462ee-screen-share`,
  the GPLv3 build with libx264; only NVENC was used, so the RTP bitstream path is the same). Round 1 repeats the key runs with the LGPL build.
- The MediaMTX baseline was `mediamtx.exe` of that bundle (pin `app/mediamtx.json` v1.21.1; exe SHA-256 `7de0b5c1060f716cc813c6fab302c938f1fe7faccbd92eba6567f3bf18c9054e`).
- A file in `%TEMP%\i74\out` is the **last** run with that name; earlier attempts (before spike code fixes) were overwritten,
  and the batch logs show some early failing attempts (H.265 and AV1 with freezes before the AV1 `level-idx` and keyframe-gating fixes).
  The digests below are from the last, good runs.
- Windows only, one machine, localhost: no real network path, so no real-network congestion behavior is measured.

### Codec playback, 1 viewer (RTP from FFmpeg NVENC, 1080p60 10 Mbps, GOP 2 s)

| Codec | Browser | Result (browser `getStats`, last 5 s window) |
|---|---|---|
| H.264 (NVENC baseline, packetization-mode=1) | Edge (headless) | 60.0 fps decoded, 0 lost, 0 freezes, jitter-buffer 22 ms, Opus level 0.41 (`h264-edge`) |
| H.264 | Firefox (headless) | 1240 frames, 60 fps, 0 lost, 0 freezes, Opus received (`h264-firefox`, from the page's own reports) |
| H.264 | Chromium | 60 fps, 0 lost, 0 freezes (`spike-h264-1v`) |
| H.265 / HEVC (`hevc_nvenc` main) | Chromium | 60.1 fps, 0 lost, 0 freezes, jb 17.5 ms, `video/H265` (`h265-chromium`) |
| H.265 | Edge (headless and headed) | **not testable here**: Edge's offer carries no H.265 (`kept: 0`), the m-line is not negotiated (`h265-msedge*`) |
| H.265 | Firefox | **not supported by the browser**: its answer rejects the m-line (`m=video 0`), state `failed` (`h265-firefox`) |
| AV1 (`av1_nvenc`) | Chromium | 60.1 fps, 0 lost, 0 freezes, jb 17.8 ms, `level-idx=5` (`av1-chromium`) |
| AV1 | Edge | 60.1 fps, 0 lost, 0 freezes (`av1-msedge`) |
| AV1 | Firefox | 945 frames, 60 fps, 0 lost, 0 freezes; its offer says `level-idx=9` (`av1-firefox`) |
| Opus | all of the above | decoded and audible-level (`totalAudioEnergy` > 0, `audioLevel` 0.3-0.5) in every run that connected |

Finding behind the AV1 row: str0m 0.26.0 matches AV1 `level-idx` exactly (its own TODO says "less or equal") and its
built-in AV1 entry uses 5; Firefox offers 9, so its m-line was rejected. The spike therefore registers the AV1 codec
with the `profile`/`level-idx`/`tier` parsed from each offer (`av1_params()` in `main.rs`). H.265 needed no such work.
In RTP mode str0m does no depacketizing; the spike forwards FFmpeg's payloads unchanged, changing only SSRC, PT and sequence numbers.

### Keyframe gating and late join (4 viewers joining at 2, 10, 15, 20 s)

A viewer's stream starts at the next keyframe start (parameter sets / IDR / AV1 new sequence); packets before it are skipped
(`skipped_before_key`). The page's `firstFrame - connected` for the viewers that joined mid-stream:

| GOP | Join delays after DTLS connected (3 late viewers) | server |
|---|---|---|
| 2 s (`h264-join-gop2`) | 0.27 s, 1.29 s, 0.31 s | 4 key requests logged, 0 PLI, 0 FIR |
| 1 s (`h264-join-gop1`) | 0.46 s, 0.45 s, 0.39 s | 4 key requests logged, 0 PLI, 0 FIR |

Every later viewer decoded 60 fps from its first frame, no freezes. The "key requests" are the spike's own count of
"a viewer joined" events at the hook where a real design would call FFmpeg; no FFmpeg keyframe command exists (see the report).

### PLI/NACK under loss (`h264-loss`: 2 % media loss for 6 s at t=12 s, 10 % for 5 s at t=24 s, injected in the server's send path)

Browser: 716 packets lost, 1148 NACKs, 11 PLI, 4 freezes totalling 15.3 s over 40 s; the stream recovered each time and
ended at 60 fps. The server logged 12 key requests (viewer PLIs plus the join). So PLI does arrive through str0m as
`Event::KeyframeRequest`, and NACK resend works in RTP mode with `.nackable(true)`, but with GOP 2 s a PLI is answered
by the next scheduled keyframe, up to 2 s later, and the browser's freeze time is long. 10 % loss on 10 Mbps is harsher
than a real LAN, and no MediaMTX loss baseline was run.

### Server CPU and pacing, N viewers (1080p60 10 Mbps H.264, GOP 2 s)

CPU = process CPU time over the run / wall time, as a fraction of **one** core.

| Run | viewers | FFmpeg | spike (str0m) | MediaMTX baseline | Viewer outcome |
|---|---|---|---|---|---|
| `spike-h264-1v` / `mtx-h264-1v` | 1 | 9.0 % | **4.8 %** | 7.3 % | 60 fps both; spike jb 25 ms, MediaMTX jb 123 ms |
| `spike-h264-2v` / `mtx-h264-2v` | 2 | 8.6 % | **8.6 %** | 14.7 % | 60 fps both, 0 lost |
| `spike-h264-5v` / `mtx-h264-5v` | 5 | 9.4 % | **13.4 %** | 33.8 % | 60 fps all 5 in both; spike jb 18-19 ms, MediaMTX jb 46-62 ms |
| `spike-h264-5v-bwe` (str0m BWE on, cap 10 Mbps) | 5 | 8.9 % | 6.2 % | — | **8 fps** at every viewer, jb 235-283 ms: the pacer starved the stream |

Without BWE str0m sends each packet when the spike writes it (no pacing, line-rate bursts of a keyframe); that worked on
loopback with 5 viewers. With `enable_bwe(...)`, 10 Mbps source against a 10 Mbps starting/max estimate, the pacer throttled
all viewers to 8 fps. Run `r1-h264-5v-bwe20` (round 1) tests whether headroom fixes it.

Not run by the previous session (configs exist, no output): `h264-loss-rtx`, `soak-h264-3v`, `spike-h264-5v-bwe20`.
