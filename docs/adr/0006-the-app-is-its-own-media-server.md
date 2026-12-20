# The App is its own media server: str0m in RTP mode instead of `mediamtx.exe`

The App no longer ships or starts MediaMTX. FFmpeg's `rtp` muxer (a `tee` of two outputs) sends the video and the Opus to two UDP ports on 127.0.0.1, and `app-core/src/media/` reads them and forwards each RTP packet, as it is, to every Viewer's str0m `Rtc`. That leaves one program for the Windows Firewall to ask about (it asked twice before), one process to start and supervise, and no MediaMTX config, secret, port probe, orphan cleanup or watchdog. ADR 0002's siblings are now only `ffmpeg.exe`; the update swaps two files.

It follows the spike (issue #74): in RTP mode str0m plays H.264, H.265 (where the browser offers it) and AV1, with Opus, to 5 Viewers at 1080p60, at less than half of MediaMTX's CPU. Decisions that came with it:

- **No bandwidth estimation.** The spike's pacer held every Viewer at 7 to 8 fps on a 10 Mbps stream, so each packet goes out as it is written. A keyframe is a burst on the uplink; how that behaves on a congested Wi-Fi was not measured.
- **RTP mode, not str0m's packetizers.** FFmpeg already packetized H.264, H.265 and AV1; str0m's own are not on the path. The payload types follow the codec on air, so a Restart that switches codec needs no new negotiation: every peer registers all three codecs and the answer holds each one the browser offers.
- **AV1 is registered with each offer's own `profile`, `level-idx` and `tier`.** str0m 0.26 matches the level exactly and registers 5; Firefox offers 9.
- **A Viewer starts at a keyframe.** It waits for the next start of one (SPS or IDR for H.264, VPS or IRAP for H.265, a new coded video sequence for AV1). Its joining, a PLI and a FIR ask FFmpeg for one through the `-control` channel's `keyframe` command, at most one a second for all of them; an FFmpeg that answers `error` (the build before the command) is not asked again, and the 2 s GOP serves.
- **Audio and video share one wall clock.** FFmpeg's timestamps start at a random value per stream, so the sender reports map each stream's RTP time to the wall clock through the shortest transit time of the last 10 s, which ignores a keyframe's bunched, late packets.
- **One peer per Viewer on the Punched path.** The data channel and the media are in the one offer, over one ICE connection, and the media flows to the peer once its Viewer is in the room past the Name gate, which is what the WHEP token used to prove (`rendezvous.js` version 2). A Restart leaves the peer, the room and the RTP timeline where they were.
- **One UDP port for every Path.** 8189 (taken: any free one), IPv4 and IPv6, with a host candidate on each LAN address, the server-reflexive one from STUN and the Mapped or IPv6 path's public address. The hub runs as long as the App, not as long as a Live: the Punched path needs its port with nothing on air.

**Open for the first release without it:** an App from before this change takes three files out of the update zip and refuses one that has no `mediamtx.exe` ("mediamtx.exe is not in the zip"), leaving everything as it was. Those Apps can't update to this release by themselves until a release for them carries a `mediamtx.exe` (any file by that name) beside the other two, or the Broadcaster downloads the zip by hand.

What is left to try on a real network: a remote Viewer, Wi-Fi under load, and a long soak.
