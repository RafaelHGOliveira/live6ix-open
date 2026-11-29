# Embedding the media server, the pages and the signaling in one Windows exe

Research for [#6](https://github.com/RafaelHGOliveira/live6ix-local/issues/6), feeding the decision
[#12](https://github.com/RafaelHGOliveira/live6ix-local/issues/12). Date: 2026-11-29. Research only: nothing
here is decided.

Constraints taken as given (map, [#1](https://github.com/RafaelHGOliveira/live6ix-local/issues/1)): a
non-technical Broadcaster with no configuration; only public, free, anonymous outside infrastructure (STUN,
UPnP/NAT-PMP/PCP); one encoded stream whose packets are forwarded to each Viewer, no recoding; PolyForm
Noncommercial 1.0.0 provisional (license compatibility is [#8](https://github.com/RafaelHGOliveira/live6ix-local/issues/8)).

Paths written as `live6ix: <path>` are in the private repo `RafaelHGOliveira/live6ix` (read only).
Nothing was benchmarked or built for this note: the machine it was written on is a shared 2 vCPU VPS.
Figures are either measured by live6ix on Rafael's PC or the VPS, published by an upstream, or computed
from those and marked **derived**. What could not be checked is marked **unverified**.

## Summary

Options for the media server, ranked by fit to "next to a game, no VPS, one stream forwarded":

| # | Option | Exe size contribution | CPU per Viewer | Fan-out of one stream | License | Main cost |
|---|---|---|---|---|---|---|
| 1 | **MediaMTX as a child process** (live6ix Direct mode today) | **57.5 MB** `mediamtx.exe` v1.21.4 (28.8 MB zipped) | measured: ~4 to 5% of one desktop core per 10 Mbit/s Viewer (P1), 5.2% of one VPS vCPU per 16 Mbit/s Viewer (R5) | yes, but re-packetizes per Viewer | MIT | biggest file in the exe; its own HTTP server, pages and firewall prompt; still needs an HTTP server in the App for pages and signaling |
| 2 | **str0m inside the App** (Rust, sans-I/O) | not measured; **estimate** a few MB (unverified) | not published; no benchmark found | the App writes the loop (forward RTP or frames to N `Rtc`) | MIT OR Apache-2.0 | the fan-out, UDP loop, keyframe and NACK plumbing are App code |
| 3 | **webrtc-rs 0.21 inside the App** (Rust, async over a sans-I/O core) | not measured (unverified) | not published | App code, `PeerConnection` per Viewer | MIT/Apache-2.0 | API rewritten in 2026 (v0.20/0.21 line), still 0.x |
| 4 | **libdatachannel** (C++, from Rust through FFI) | **7.0 MB** prebuilt `datachannel.dll` v0.25.0 with OpenSSL static | not published | App code, one `PeerConnection` per Viewer | MPL-2.0 | C++ toolchain and FFI in a Rust App |
| 5 | **GStreamer webrtcsink / webrtcbin** | large runtime (unverified size) | n/a | `webrtcsink` **encodes per consumer** | LGPL / MPL-2.0 | breaks the no-recoding rule unless hand-built on `webrtcbin` |
| 6 | **FFmpeg WHIP muxer** | none extra (needs DTLS: Schannel on Windows) | n/a | **no**: one WHIP client session per output, H.264 + Opus only | LGPL/GPL | not a server; still one output per destination |
| 7 | **Google libwebrtc native** | large (unverified) | n/a | App code | BSD-3 | build system and size; not studied further |

Rest of the exe, from live6ix: the own minimal FFmpeg build is **11.4 MB** (`ffmpeg-f8853d0-15-1`, down
from 165 MB BtbN "full"); the Rust part was ~19.2 MB in 2026-10 with no release profile tuning. So a
live6ix-style layout lands near **88 MB** uncompressed (**derived**: 19.2 + 11.4 + 57.5), of which MediaMTX is
about two thirds; an in-process Rust stack would land near **30 to 35 MB** (**derived estimate**, str0m and
the HTTP server unmeasured).

CPU, the part that runs next to a game: the encoder on the GPU (NVENC) costs FFmpeg **3.7 to 5.2% of one
core** plus 26 to 40% of the GPU's encoder block (live6ix R4); forwarding costs about **5% of one core per
Viewer** at 10 to 16 Mbit/s in MediaMTX, linear from 1 to 9 Viewers (R5). Ten Viewers at 16 Mbit/s would be
**~57% of one core** on the VPS vCPU (**derived**: 4.9 + 10 x 5.2), well under one of a gaming PC's 12 to 16
logical cores; the home upload (bitrate x 1.46 per Viewer, R5) runs out long before the CPU does.

ADR 0006's two rejections, revisited: FFmpeg WHIP is still one output per destination (and now also known to
be H.264 + Opus only), so that rejection holds. The Rust WebRTC rejection ("packetizing, DTLS and ICE by
hand") is weaker in 2026: str0m and webrtc-rs both ship AV1, H.264, H.265 and Opus packetizers, DTLS and ICE.
What remains true is that the fan-out loop, the UDP I/O and the keyframe policy become App code. And with no
VPS, MediaMTX no longer saves the App from running an HTTP server: the App needs one for the Viewer page, the
Host page and the WHEP proxy either way.

## 1. Media server options

### 1a. Embedded MediaMTX (live6ix Direct mode)

**Maturity.** MediaMTX v1.21.4 was released 2026-11-15, 20 releases since 2026-01-01, 100+ commits in the
last 90 days, MIT
([releases](https://github.com/bluenviron/mediamtx/releases/tag/v1.21.4),
[license](https://github.com/bluenviron/mediamtx/blob/main/LICENSE)). live6ix embeds v1.21.1 (live6ix:
`app/src/bundled.rs`).

**Codecs.** WebRTC read supports AV1, VP9, VP8, H265, H264 video and Opus, G722, G711 audio
([docs/4-read/03-webrtc.md](https://github.com/bluenviron/mediamtx/blob/main/docs/4-read/03-webrtc.md)).
The docs warn that many browsers can't read H265 over WebRTC (Chrome only on Windows with a capable GPU) and
that no browser accepts H264 B-frames
([24-webrtc-specific-features.md](https://github.com/bluenviron/mediamtx/blob/main/docs/2-features/24-webrtc-specific-features.md)).

**ICE, DTLS-SRTP, ports.** MediaMTX's WebRTC is built on Pion (MIT,
[pion/webrtc](https://github.com/pion/webrtc); v4.2.29 and v5.0.0-rc.5 released 2026-11). It multiplexes
every session on one UDP port (`webrtcLocalUDPAddress`), can add STUN (`webrtcICEServers2`) and restrict host
candidates to named adapters (`webrtcIPsFromInterfacesList`)
([mediamtx.yml](https://github.com/bluenviron/mediamtx/blob/main/mediamtx.yml),
[24-webrtc-specific-features.md](https://github.com/bluenviron/mediamtx/blob/main/docs/2-features/24-webrtc-specific-features.md)).
One UDP port is convenient for a single UPnP mapping. live6ix's config (live6ix: `app-core/src/direct.rs`,
`local_config`) binds everything to loopback except WebRTC UDP, with a per-start secret for read and API
and no CORS origin.

**WHEP.** Native: `POST /<path>/whep`, answer `201` with `Location` (a secret only DELETE takes) and an
`ID` header (the id the API lists); live6ix verified they differ (live6ix: `docs/proofs/P1.md`,
`docs/protocol/mediamtx-whep-201.json`). MediaMTX lists the WHEP draft and WHIP RFC 9725 among its specs
([4-specifications.md](https://github.com/bluenviron/mediamtx/blob/main/docs/7-misc/4-specifications.md)).

**Fan-out cost, how it works.** For each reader MediaMTX sets up its own RTP encoder and calls it on every
access unit: `setupVideoTrack` creates `rtpav1.Encoder`, `rtph264.Encoder`, etc. inside the per-session
`FromStream`
([internal/protocols/webrtc/from_stream.go](https://github.com/bluenviron/mediamtx/blob/main/internal/protocols/webrtc/from_stream.go)).
So an RTSP ingest is depacketized once and re-packetized once per Viewer, then SRTP-encrypted per Viewer.
An open feature request asks to share the packetizer across sessions
([#4351](https://github.com/bluenviron/mediamtx/issues/4351)); another notes each RTP packet is one write
call ([#2914](https://github.com/bluenviron/mediamtx/issues/2914)). A 2025 high-CPU report (150 Viewers on
3 cores) turned out to be the mDNS candidate resolver, disabled by default since v1.20.1
([#4963](https://github.com/bluenviron/mediamtx/issues/4963),
[PR #6064](https://github.com/bluenviron/mediamtx/pull/6064)). The docs say the Go garbage collector is a
significant share of CPU with many readers and can be traded for memory with `GOGC`; their example (8 Mbit/s
to 100 RTMP destinations) went from ~70 MB to ~250 MB of memory for ~30% less CPU
([28-decrease-cpu-consumption.md](https://github.com/bluenviron/mediamtx/blob/main/docs/2-features/28-decrease-cpu-consumption.md)).

**Pages and custom endpoints.** MediaMTX's HTTP servers serve fixed, compiled-in pages
(`internal/servers/webrtc/read_index.html`, `publish_index.html`;
[tree](https://github.com/bluenviron/mediamtx/tree/main/internal/servers/webrtc)), WHEP/WHIP and the control
API. There is no option to serve arbitrary static files or add endpoints (none in
[mediamtx.yml](https://github.com/bluenviron/mediamtx/blob/main/mediamtx.yml); no build tags to drop
features in [1-compile.md](https://github.com/bluenviron/mediamtx/blob/main/docs/7-misc/1-compile.md)).
Two hooks let the App stay in charge without a fork: `authMethod: http` posts every publish/read/api request
to an App URL that answers allow or deny and can set `expireAt`
([05-authentication.md](https://github.com/bluenviron/mediamtx/blob/main/docs/2-features/05-authentication.md)),
and `webrtcAllowOrigins` would let a page served by the App on another port post WHEP straight to MediaMTX.
So MediaMTX **needs a front HTTP server** in the App for the Viewer page, the Host page and the App's own
endpoints, either proxying WHEP to MediaMTX on loopback (live6ix's model, minus the VPS) or exposing
MediaMTX's WebRTC HTTP port too.

**Size.** `mediamtx.exe` v1.21.4 for Windows amd64 is **57,548,800 bytes**, 28,846,750 bytes zipped
(release asset `mediamtx_v1.21.4_windows_amd64.zip`, downloaded and listed for this note). live6ix measured
v1.21.1 at 56,565,760 bytes (live6ix: `docs/REVISAO-DESEMPENHO-2026-10-12.md`). The binary carries no
Authenticode signature (certificate table size 0, checked on the release asset).

### 1b. WebRTC in Rust

**str0m.** Sans-I/O: the `Rtc` instance does no networking, the App feeds it UDP input and timeouts
([README](https://github.com/algesten/str0m)). Version 0.26.0 released 2026-11-22, 17 releases in 2026,
100+ commits in the last 90 days, MIT OR Apache-2.0
([crates.io](https://crates.io/crates/str0m)). Packetizers for AV1, H.264, H.265, H.266, VP8, VP9 and Opus
([src/packet](https://github.com/algesten/str0m/tree/main/src/packet); `H265Packetizer` in
[h265.rs](https://github.com/algesten/str0m/blob/main/src/packet/h265.rs)). ICE (including ICE lite),
DTLS, SRTP, NACK, TWCC and bandwidth estimation; no TURN client and no interface enumeration (README feature
table). An RTP mode forwards RTP packets instead of frames (README, "RTP mode"). Its example SFU
"multiplexes all traffic over one server UDP socket" (README). Crypto backends by feature: `aws-lc-rs`
(default), `rust-crypto`, `openssl`, and `wincrypto`, which uses Windows CNG with str0m's own DTLS
(`dimpl`) and so bundles no crypto library
([README, Crypto backends](https://github.com/algesten/str0m#crypto-backends),
[Cargo.toml](https://github.com/algesten/str0m/blob/main/Cargo.toml)). The maintainers say they mainly
test the server SFU use case, and peer-to-peer "has received less testing" (README, Project status). That
use case is the one here: the App is the server end of each Viewer's connection. No WHEP server is
included; WHEP is one HTTP POST of an SDP offer and one DELETE, which the App's HTTP server would answer by
calling str0m. No published CPU benchmark was found (**unverified**). Prior art: BitWHIP, a Rust WHIP/WHEP
CLI on str0m, last pushed 2024-11 ([bitwhip/bitwhip](https://github.com/bitwhip/bitwhip)).

**webrtc-rs.** Rewritten as an async layer over the sans-I/O `rtc` crate, Tokio or smol runtimes, v0.21.1
(2026-10-11; a v0.17.x maintenance line got 0.17.3 on 2026-11-07), MIT/Apache-2.0
([README](https://github.com/webrtc-rs/webrtc),
[v0.21.1](https://github.com/webrtc-rs/webrtc/releases/tag/v0.21.1),
[crates.io](https://crates.io/crates/webrtc)). The `rtc` core has payloaders for AV1, H.264, H.265, VP8, VP9
and Opus ([rtc-rtp/src/codec](https://github.com/webrtc-rs/rtc/tree/master/rtc-rtp/src/codec)), Apache-2.0,
94 commits in the last 90 days. The README links an architecture post of 2026-01-31 (not read). The API
churn (0.17, 0.20, 0.21 in one year) is a maintenance cost to weigh. No benchmark found (**unverified**).

**Newer.** `rustrtc` (MIT, active 2026-11) self-reports one-to-one benchmarks against webrtc-rs and Pion,
not a fan-out test ([restsend/rustrtc](https://github.com/restsend/rustrtc)); small project (118 stars).

### 1c. C and C++

**libdatachannel.** C++ with a C API, WebRTC media transport over SRTP, H.264, H.265, AV1, VP8 and VP9
packetizers, Opus, ICE through libjuice with "multiplexing connections on a single UDP port", DTLS through
OpenSSL, GnuTLS or Mbed TLS, libsrtp; MPL-2.0 since 0.18
([README](https://github.com/paullouisageneau/libdatachannel),
[include/rtc](https://github.com/paullouisageneau/libdatachannel/tree/master/include/rtc)). v0.25.0 released
2026-11-29, 10 releases in 2026. The prebuilt Windows x64 package's `datachannel.dll` is **7,004,160 bytes**
with OpenSSL linked statically
([v0.25.0 assets](https://github.com/paullouisageneau/libdatachannel/releases/tag/v0.25.0),
[BUILDING.md](https://github.com/paullouisageneau/libdatachannel/blob/master/BUILDING.md)). From a Rust App
this means FFI (the `datachannel` Rust bindings were not checked) and a C++ build in CI.

**GStreamer.** `webrtcsink` (gst-plugins-rs, MPL-2.0) runs an encoder per consumer: "encoding is not shared
between consumers"
([net/webrtc/README.md](https://gitlab.freedesktop.org/gstreamer/gst-plugins-rs/-/blob/main/net/webrtc/README.md)),
which contradicts the one-stream rule. It has WHIP and WHEP signallers, including a WHEP server signaller
([whep_signaller/server.rs](https://gitlab.freedesktop.org/gstreamer/gst-plugins-rs/-/blob/main/net/webrtc/src/whep_signaller/server.rs)).
A forward-only design would be hand-built on `webrtcbin` with a tee of encoded packets, and would ship the
GStreamer runtime (LGPL; size not measured, **unverified**).

**Google libwebrtc.** BSD-3, the browsers' stack ([webrtc.googlesource.com](https://webrtc.googlesource.com/src/));
libdatachannel's README calls it "bloated". Not studied further: size and build effort unverified.

**Go with Pion directly.** What MediaMTX uses, MIT. A minimal Go sidecar (like Broadcast Box, a Pion WHIP to
WHEP server that serves its own frontend, MIT, v2.1.1 on 2026-11-16,
[glimesh/broadcast-box](https://github.com/glimesh/broadcast-box)) would be smaller than MediaMTX but is a
second language and still a child process. Size unverified.

### 1d. FFmpeg's WHIP muxer and newer FFmpeg WebRTC

- The `whip` muxer is a WHIP **client**: it POSTs an SDP offer to a WHIP server and sends one session; it
  is marked "experimental", and the docs say to use "H.264 without B frames and Opus"
  ([doc/muxers.texi](https://github.com/FFmpeg/FFmpeg/blob/master/doc/muxers.texi)). The code says
  "Currently only supports video(h264) and audio(opus). Note that only baseline and constrained baseline
  profiles of h264 are supported"
  ([libavformat/whip.c](https://github.com/FFmpeg/FFmpeg/blob/master/libavformat/whip.c)). Broadcast Box's
  README says the same of FFmpeg WHIP (H.264 and Opus).
- It needs `dtls_protocol`, which `configure` can provide from OpenSSL, Schannel, GnuTLS or Mbed TLS
  ([configure](https://github.com/FFmpeg/FFmpeg/blob/master/configure), `whip_muxer_select`,
  `dtls_protocol_deps_any`). live6ix's own build has neither the muxer nor any TLS
  (`--enable-muxer='rtsp,rtp,null,image2pipe,tee,fifo,matroska,mp4'`, `--enable-protocol='pipe,file,tcp,udp,rtp'`
  in `buildconf.txt` of release `ffmpeg-f8853d0-15-1`).
- Newer work: on 2026-07-04 the common ICE/STUN, DTLS and SRTP code moved to `rtc.c` "for reuse by a future
  WHEP demuxer" ([commit 76fa189](https://github.com/FFmpeg/FFmpeg/commit/76fa18983e3849595fdc332bf9fa583d5fe7a147)).
  A WHEP demuxer is a reader (client), not a server. Nothing in FFmpeg master serves WHEP or accepts many
  peers.
- So it is **still one output per destination**: N Viewers would be N WHIP sessions in FFmpeg (via `tee`),
  each needing a WHIP server on the Viewer side, which a browser is not. The only fit is FFmpeg WHIP to a
  local server (MediaMTX or the App) over loopback, which brings back the server and limits codecs to H.264.
- For a Rust stack, FFmpeg can feed the App over loopback with what it already has: RTSP to the App, or
  plain RTP (one stream per `rtp` output: "Only one stream supported in the RTP muxer",
  [rtpenc.c](https://github.com/FFmpeg/FFmpeg/blob/master/libavformat/rtpenc.c)), so video and audio would
  be two outputs.

## 2. Exe size and CPU on the Broadcaster's PC

### Size

| Part | Bytes | Source |
|---|---:|---|
| live6ix exe, 2026-10 (BtbN FFmpeg + MediaMTX + Rust) | 240,944,640 (82 MB zstd per the own-FFmpeg spec) | live6ix: `docs/REVISAO-DESEMPENHO-2026-10-12.md`, `docs/superpowers/specs/2026-10-14-own-ffmpeg-build-design.md` |
| BtbN FFmpeg "full", replaced | 165,158,912 | same |
| live6ix own FFmpeg build `ffmpeg-f8853d0-15-1` | 11,366,400 | live6ix GitHub release asset; ADR 0010 |
| Rust part (Slint, windows, tokio, reqwest), no release profile | ~19,200,000 | live6ix: `docs/REVISAO-DESEMPENHO-2026-10-12.md` |
| MediaMTX v1.21.4 Windows amd64 | 57,548,800 (28,846,750 zipped) | [release](https://github.com/bluenviron/mediamtx/releases/tag/v1.21.4) |
| libdatachannel v0.25.0 `datachannel.dll` (OpenSSL static) | 7,004,160 | [release](https://github.com/paullouisageneau/libdatachannel/releases/tag/v0.25.0) |
| str0m, webrtc-rs, axum/hyper in a release build | not measured | **unverified**: the crate tarball of str0m 0.26.0 is 6.2 MB of source, which says nothing about code size |

Derived totals (uncompressed, before any zstd packing): live6ix-style layout ~88 MB; Rust in-process layout
~30 to 35 MB (estimate). Go and C binaries compress 2.5 to 3x with zstd per live6ix's review (an estimate
there, not measured).

### CPU and memory per Viewer

Measured by live6ix, MediaMTX, H.264:

| Run | Machine | Bitrate | Viewers: CPU of one core | Source |
|---|---|---|---|---|
| R5 | VPS 2 vCPU | 16 Mbit/s | 0: 4.9%, 3: 24.4%, 6: 38.0%, 9: 51.7%; **5.2% per Viewer**, linear | live6ix: `docs/proofs/R5.md` |
| P1 | Ryzen 7 5700X3D, 16 logical cores | 10 Mbit/s, loopback | 1: 4.1%, 3: 21.7%, 6: 28.2% (single 20 s samples, Edge decoding on the same PC) | live6ix: `docs/proofs/P1.md` |

- Wire factor: eth0 bytes were **1.45 to 1.48x** what MediaMTX reported sending (R5), unexplained beyond
  ~5% of headers; on a home line that is the real limit (Rafael's ~250 Mbit/s upload carried ~7 Viewers at
  16 Mbit/s inside 70%, live6ix: Direct mode spec, spike results).
- Scaling 1 to 10 Viewers is linear in R5 (per packet work: packetize, SRTP, one send per packet). R5 notes
  that "cost scales with bitrate" is an assumption not measured at 8 Mbit/s. Ten Viewers at 16 Mbit/s:
  ~57% of one vCPU (**derived**).
- Cross-check: LiveKit (Go, Pion) publishes a livestream run of 1 publisher to 3000 subscribers at 531 MB/s
  out on a 16-core c2-standard-16 at 92% CPU
  ([LiveKit benchmark](https://docs.livekit.io/transport/self-hosting/benchmark.md)). That is ~290 Mbit/s
  out per core (**derived**), the same order as R5's ~310 Mbit/s per vCPU (16 / 0.052, **derived**).
- SRTP's AES itself is a small share at these rates (10 Viewers x 16 Mbit/s = 20 MB/s); per-packet overhead
  (allocation, GC in Go, one syscall per packet, MediaMTX #2914) dominates. This is reasoning from the issues
  above, **not measured**. A Rust stack avoids the GC share MediaMTX's docs name, and a sans-I/O design lets
  the App batch sends; no published number shows how much that saves (**unverified**).
- Memory per Viewer: not measured by live6ix; MediaMTX's own example is ~70 MB for 100 RTMP outputs at
  default GC ([docs](https://github.com/bluenviron/mediamtx/blob/main/docs/2-features/28-decrease-cpu-consumption.md)).
  Treat per-Viewer memory as **unverified**.

### Encoder side (next to a game)

- NVENC, all on the GPU (`gfxcapture` scaling inside the capture): FFmpeg **3.7% of one core at 1440p60**,
  5.2% at 1080p60, with the GPU encoder block at 40% and 33% (RTX 4070 SUPER; live6ix: `docs/proofs/R4.md`).
  A CPU scale in the chain instead costs 62 to 122% of one core (same proof).
- AMF and QSV can't take `gfxcapture`'s D3D11 frames as they are; live6ix reads the frame back to memory as
  BGRA for them (live6ix: `docs/proofs/E1.md`). The CPU cost of that readback was not measured
  (**unverified**).
- x264: OBS's knowledge base recommends hardware encoders "as they take the workload off the CPU" and
  says modern ones give "very good quality video with minimal performance impact"
  ([OBS KB](https://obsproject.com/kb/hardware-encoding)). live6ix has no x264 CPU measurement; it is the
  fallback in the own build (ADR 0010).
- Order of magnitude (**derived**): on a gaming PC the forwarding at 10 Viewers (~half a core) is of the
  same size as or larger than the NVENC chain's CPU (~0.05 core), but small against 12 to 16 logical cores.
  The game-visible cost is more likely priority and scheduling (live6ix R9, open with a game) than raw CPU.

## 3. Pages and signaling inside the exe

What live6ix does today: the Viewer posts its WHEP offer to `live-control` on the VPS, which forwards it over
the App's WebSocket (`whep_offer`, `whep_answer`, `whep_delete`); the App posts it to MediaMTX on loopback
(live6ix: `docs/superpowers/specs/2026-10-08-direct-mode-design.md` section 2, `docs/protocol/whep_offer.json`,
`app-core/src/direct.rs`). The Host page also talks to the App through the VPS (`app-core/src/control.rs`:
`Command` and `Event` between the window or the session loop and live-control). Without the VPS, all three
(Viewer page, WHEP, Host page control) have to be served by the exe.

**HTTP server crates.** All permissive and current:
[axum](https://crates.io/crates/axum) 0.8.9 (MIT) on [hyper](https://crates.io/crates/hyper) 1.13.0 (MIT,
2026-11-23), [tower-http](https://crates.io/crates/tower-http) 0.7.1 (MIT), pages compiled in with
[rust-embed](https://crates.io/crates/rust-embed) 8.14.0 (MIT), WebSocket with
[tokio-tungstenite](https://crates.io/crates/tokio-tungstenite) 0.30.0 (MIT), which the App already uses
as a client. [tiny_http](https://crates.io/crates/tiny_http)'s last release is 0.12.0 of 2022-10. live6ix's
App already links tokio, rustls and tokio-tungstenite (live6ix: `app-core/Cargo.toml`), so axum/hyper is the
main addition.

**Endpoints the exe would serve (shape only, not a design).** Viewer page and assets; `POST`/`DELETE` WHEP
(answered by MediaMTX behind a loopback proxy, or by the in-process stack); a Viewer control socket if the
pages keep chat, counts or names; the Host page, which can be served on loopback only.

**Host page to App.** Served on `http://127.0.0.1:<port>`, the Host page is a secure context: MDN lists
`localhost` and `127.0.0.0/8` as potentially trustworthy
([Secure contexts](https://developer.mozilla.org/en-US/docs/Web/Security/Secure_Contexts)). The App's
window could also replace the Host page; that is a product question for #11. A loopback server needs its own
guard against other local pages (Origin/Host checks, a per-start secret), as live6ix already does for
MediaMTX (`apiAllowOrigins: []`, per-start `local` secret).

**TLS for Viewers.**

- Plain HTTP works for receiving: `RTCPeerConnection` is not on MDN's list of features restricted to secure
  contexts, while `getUserMedia`, the Screen Capture API and the Web Crypto API are
  ([features restricted to secure contexts](https://developer.mozilla.org/en-US/docs/Web/Security/Secure_Contexts/features_restricted_to_secure_contexts)).
  MediaMTX's own read page is served over `http://` by default
  ([07-web-browsers.md](https://github.com/bluenviron/mediamtx/blob/main/docs/4-read/07-web-browsers.md)).
  Over plain HTTP, the page and the SDP (with the DTLS fingerprint) are not protected in transit.
- A self-signed certificate shows a browser warning to every Viewer (not checked per browser here).
- Let's Encrypt issues IP address certificates since 2026-01-15, "valid for 160 hours", only under the
  `shortlived` profile ([Let's Encrypt](https://letsencrypt.org/2026/01/15/6day-and-ip-general-availability.html)).
  IP identifiers can only be validated by `http-01` or `tls-alpn-01`, never `dns-01`
  ([RFC 8738](https://www.rfc-editor.org/rfc/rfc8738)), so the exe would need port 80 or 443 reachable from
  the internet (a UPnP mapping) and renew at least every 6 days, and every public IP change needs a new
  certificate. Rust ACME clients: [instant-acme](https://crates.io/crates/instant-acme) 0.8.5 (Apache-2.0),
  [rustls-acme](https://crates.io/crates/rustls-acme) 0.15.4 (Apache-2.0 OR MIT); TLS with
  [rustls](https://crates.io/crates/rustls) 0.23 (Apache-2.0 OR ISC OR MIT), self-signed with
  [rcgen](https://crates.io/crates/rcgen) 0.14 (MIT OR Apache-2.0). Whether Let's Encrypt counts as "public,
  free, anonymous infrastructure" under #3 is Rafael's call; how often residential ISPs block inbound 80/443
  is **unverified**.
- MediaMTX itself can terminate TLS on its WebRTC HTTP port (`webrtcEncryption`, `webrtcServerKey`,
  `webrtcServerCert` in [mediamtx.yml](https://github.com/bluenviron/mediamtx/blob/main/mediamtx.yml)), but a
  front server in the App would hold the certificate anyway.

## 4. Process layout

**How live6ix does it.** Release builds carry `ffmpeg.exe` (and `mediamtx.exe` when built with
`MEDIAMTX_EMBED`) through `include_bytes!`, and write each once to `%LOCALAPPDATA%\screen-share` as
`<prefix>-<len>.exe`, written to a temp name and renamed, compared chunk by chunk, with older copies removed
(live6ix: `app/src/bundled.rs`, `app/build.rs`). Children run in a Job Object with
`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, so they die with the App (live6ix: `app/src/job.rs`). MediaMTX's config
is a per-start YAML holding the publish token and the `local` secret, deleted on stop, and orphans are
cleaned at next start (live6ix: `app-core/src/direct.rs`, `clean_orphans`). The release manifest asks for
elevation (`requireAdministrator`) for FFmpeg's realtime GPU class (live6ix: `app/build.rs`, ADR 0009).

**Layouts possible.**

| Layout | Processes | Listening executables (firewall prompts) | Notes |
|---|---|---|---|
| A. App + FFmpeg + MediaMTX (live6ix) | 3 | App (HTTP) and `mediamtx-<len>.exe` (WebRTC UDP, and HTTP if exposed) | proven in P1; two prompts, the MediaMTX one under an unfamiliar name |
| B. App with in-process WebRTC + FFmpeg | 2 | App only (HTTP and WebRTC UDP) | FFmpeg only talks to loopback |
| C. One process (FFmpeg as libraries) | 1 | App | out of this ticket's scope; the codec ticket decides FFmpeg; libav* linking changes the GPL picture (#8) |

**Firewall.** When an app listens without an allow rule, Windows prompts; an admin who answers No or
cancels gets block rules (one TCP, one UDP), a non-admin gets block rules "no matter what option is
selected", and rules are per full executable path, no wildcards
([Windows Firewall rules](https://learn.microsoft.com/en-us/windows/security/operating-system-security/network-security/windows-firewall/rules)).
live6ix's naming (`mediamtx-<len>.exe`) means a new path, so a new prompt, with each MediaMTX version
(live6ix: `docs/proofs/P2.md`, step 3). Whether a Viewer still connects after the prompt is dismissed (UDP
hole punching is outbound-initiated) is a P2 item never run (**unverified**). Every listening executable is
one more prompt for a non-technical Broadcaster.

**SmartScreen, Smart App Control, antivirus.** SmartScreen checks downloaded files by publisher and file
hash reputation; unsigned or self-signed files show "Windows protected your PC" and need "Run anyway", and
unsigned files start from zero reputation with every update; EV no longer bypasses it. Smart App Control on
Windows 11 "will block execution of unsigned files unless the file has a positive reputation", and its
"signature checks apply to all executable files, not just those downloaded from the Internet"
([SmartScreen reputation](https://learn.microsoft.com/windows/apps/package-and-deploy/smartscreen-reputation)).
So each unpacked child (`ffmpeg-<len>.exe`, `mediamtx-<len>.exe`) is a separate executable for those checks.
Neither the upstream `mediamtx.exe` v1.21.4 nor live6ix's own `ffmpeg.exe` carries an Authenticode signature
(checked: certificate table size 0). Go's FAQ says antivirus false positives on Go binaries are "a common
occurrence, especially on Windows" ([Go FAQ](https://go.dev/doc/faq)). No Microsoft document was found
that says antivirus treats "an exe that writes and runs exes" specially; that heuristic risk is
**unverified**.

## 5. ADR 0006 revisited

ADR 0006 (live6ix: `docs/adr/0006-direct-mode-has-no-relay-fallback.md`) and the Direct mode spec rejected:

1. **WebRTC written in Rust (str0m, webrtc-rs)**, "since packetizing, DTLS and ICE by hand is what MediaMTX
   already does". In 2026 neither library leaves those to the App: both ship AV1/H.264/H.265/Opus
   packetizers, ICE and DTLS-SRTP (section 1b). What the App would own is the session table, the UDP socket
   loop (str0m) or task per peer (webrtc-rs), forwarding of each RTP packet or frame to N sessions, the
   keyframe policy for a joining Viewer, and the WHEP endpoint. MediaMTX's R1 to R6 track record and the
   P1 fixture don't carry over.
2. **FFmpeg's WHIP muxer**, "one output per destination". Still true in FFmpeg master (section 1d), and it
   is also H.264 + Opus only. Holds.
3. New since 2026-10: with no VPS, the exe must serve the pages and signaling itself. With MediaMTX the App
   still needs an HTTP server in front (MediaMTX serves no custom pages or endpoints), so the choice is
   between "App HTTP server + MediaMTX child" and "App HTTP server + in-process WebRTC", not between "MediaMTX
   does everything" and "write everything". The other ADR 0006 points (STUN only, no relay) are #10's.

## Implications for ticket #12

Tradeoffs to decide on, not a recommendation:

- **MediaMTX child vs in-process Rust stack.** MediaMTX: proven in live6ix (P1, R5, fixtures, config,
  supervision code that exists), every codec, MIT, but 57.5 MB (about two thirds of a ~88 MB exe), a second
  listening executable (firewall prompt, unsigned, Go AV false positives), per-Viewer re-packetizing and GC.
  str0m or webrtc-rs: exe near 30 to 35 MB (estimate), one listening executable, one language, but new code
  for fan-out and keyframes, and no measured CPU figure yet. A prototype measuring str0m CPU per Viewer
  against P1's numbers would settle the CPU side.
- **CPU is not the binding limit** at 1 to 10 Viewers: ~5% of a core per Viewer measured for MediaMTX; the
  upload (bitrate x 1.46 per Viewer) is. Size and prompts may weigh more than CPU in the choice.
- **HTTP server in the App is needed in every option**: axum/hyper with embedded pages; what it proxies or
  answers depends on the media choice.
- **Where WHEP terminates**: an App proxy to MediaMTX on loopback (keeps MediaMTX's HTTP off the network)
  or MediaMTX's port exposed with CORS (one less hop, a second public HTTP surface). With an in-process
  stack the question disappears.
- **Ports to map with UPnP**: one TCP (HTTP) plus one UDP (all WebRTC sessions multiplexed) is possible with
  MediaMTX, str0m and libdatachannel alike; plus 80 or 443 if Let's Encrypt IP certificates are used.
- **TLS**: plain HTTP works for watching but leaves page and SDP unprotected; IP certificates need port 80
  or 443 reachable and a 6-day renewal; whether Let's Encrypt fits decision #3 is open. Feeds the security
  model note on the map.
- **Host page**: on loopback (secure context, needs an Origin/secret guard) or replaced by the App window.
- **Signing**: whichever layout, unsigned children multiply SmartScreen/Smart App Control exposure; fewer
  executables means fewer things to sign (cost and identity of signing are outside this ticket).
- **What of live6ix survives**: `bundled.rs`-style extraction, the Job Object, the MediaMTX config builder
  and the WHEP offer/answer handling apply to the MediaMTX path; the VPS control socket (`whep_offer` over
  WebSocket) is replaced by local HTTP in every option (feeds #14).

Open, not verified here: str0m and webrtc-rs code size and CPU per Viewer; Windows Firewall behavior when the
prompt is dismissed; memory per Viewer; AMF/QSV readback CPU; inbound 80/443 blocking by ISPs; how browsers
treat a self-signed Viewer page today.
