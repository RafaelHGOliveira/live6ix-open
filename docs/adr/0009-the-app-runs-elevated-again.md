# A release App runs elevated again

Rafael's decision of 2026-12-24, which replaces ADR 0008. Only 0.8.4 ran unelevated. From 0.8.5 on a release build embeds `requireAdministrator` again: Windows asks at every launch, and FFmpeg gets the REALTIME GPU scheduling class, or HIGH if that is refused. Debug builds stay unelevated, so agents and the e2e start without a prompt, and `scripts/release.mjs` refuses to sign an App that doesn't ask for it.

Why: when a game holds the GPU at 100 %, the capture can wait behind it, and the stream drops frames. The 1440p90 Live that dropped to 25 to 42 fps in motion already had HIGH. What REALTIME gains over HIGH is still judged by use, never measured.

What it costs is what ADR 0008 said, and it is accepted:

- The process that answers HTTP, WebSocket, SDP, STUN, DTLS and SCTP from anyone who finds its ports is an administrator's. A bug in one of those parsers would hand over the PC, not only the user's account.
- `ffmpeg.exe` runs as administrator from a folder any program of the user can write to. The App checks its hash when it opens, not at each run.
- An unsigned exe that asks for administrator rights looks worse to an antivirus.
- **The update from 0.8.4 can't restart the App.** An unelevated App can't start an exe that requires administrator rights (error 740), so 0.8.4 swaps the exe, says "Updated to … but couldn't restart (…). Open the app again." and stays open on the old version. Closing it and opening it again finishes the update. It happens once: every other version, before or after, is elevated already. The release's notes say so.

The same heavy game measured with and without elevation would reopen this. The first alternative then is a small elevated helper that only sets the GPU class.
