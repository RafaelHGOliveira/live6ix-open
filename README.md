# live6ix-open

A fully local version of live6ix, meant to be published with its source: a single Windows `.exe` that captures your screen, encodes it on your own GPU and serves the stream to your friends' browsers straight from your PC, with no VPS, no account and nothing hosted by the author. It is source-available, not open source: see License below. The decisions behind v1 live in this repo's GitHub issues, starting from the map issue labelled `wayfinder:map`.

Windows 10 or 11, 64-bit, only. Viewers need nothing but a browser. **v1 can't run where Smart App Control is on**: check before you download (below).

## Install and first run

1. Download the zip, `Live6ix-<version>.zip`, from the [latest release](https://github.com/RafaelHGOliveira/live6ix-open/releases/latest).
2. Right-click it, **Extract All…**, and pick a folder of your own, such as `Documents\Live6ix`. Keep the files together: `live6ix-open.exe` needs `ffmpeg.exe` and `mediamtx.exe` next to it.
3. Open `live6ix-open.exe`. Windows shows **"Windows protected your PC"**: click **More info**, then **Run anyway**. Live6ix is unsigned (below), so Windows shows this for every new version.
4. Windows asks whether to let an app from an unknown publisher make changes to your device: click **Yes**. Live6ix runs as administrator, to give its encoder priority on the GPU.
5. Windows Firewall asks twice, once for `live6ix-open.exe` and once for `mediamtx.exe`, when they first open their ports. **Allow both**, on private and public networks: the App answers your friends' browsers, and MediaMTX sends them the video. Blocking either one means friends can't watch.
6. The App's window (the Card) and the Host page in your browser open by themselves, and the App checks your screens, sound, encoders and network with nothing to answer. The Host page starts with your first monitor chosen: press **Start**, then send the link with the **Copy** button, on the Card or the Host page.

## v1 is unsigned, and what that costs

v1 has no code-signing certificate: the free services don't take this project, and a paid certificate costs more than v1 can justify. So:

- **Every** new version shows "Windows protected your PC" once: **More info**, then **Run anyway**.
- **Smart App Control blocks v1.** On a PC where Smart App Control is on (Windows Security → App & browser control → Smart App Control), Windows blocks `live6ix-open.exe` and its `ffmpeg.exe` and `mediamtx.exe`, with no way to allow them. v1 can't run there.
- **Antivirus may warn.** Some antivirus flag new unsigned programs, and may quarantine `ffmpeg.exe` or `mediamtx.exe`. If one goes missing, the Card says so; extract the zip again, and if your antivirus keeps removing it, restore it there and allow it, if you trust this release.

## Who can watch

The App tries to reach friends anywhere by itself. For a few seconds after it opens, and again when your network changes, the Card and the Host page say "Checking who can watch…" and show no link yet. Then they tell you who can watch, with the link to send and one next step:

- "Friends anywhere can watch": Copy the link and send it to your friends.
- "Friends anywhere can try; some networks may not connect": Send the link. If a friend can't connect, ask them to switch between Wi-Fi and mobile data.
- "Only people on this Wi-Fi can watch": Send the link to people on this Wi-Fi. To reach friends elsewhere, try again from another internet connection.

## Clips

With Replay on, the App keeps the last minutes of your screen in memory, and saving a Clip writes an MP4 to the `Live6ix` folder in your Videos folder (wherever Windows keeps it). The Host page lets you choose another folder.

## Updates

At launch, the App reads this repo's update notice on GitHub (the `updates` branch), and contacts nothing else for updates but the release on GitHub that notice names. When there is one, the Card says "A new version is ready: … (you have …)." with **Update** and **Not now**. Update downloads the release's whole zip, checks it against a signature only the author can make, replaces `live6ix-open.exe`, `ffmpeg.exe` and `mediamtx.exe`, and opens the new version. If any of the three can't be replaced, all three stay as they were. The new exes are unsigned too, so Windows may show "Windows protected your PC" again.

## When something goes wrong

What the App says, where "…" is a folder, a version or a reason it fills in:

- "ffmpeg.exe is missing from the App's folder (…). Extract the whole Live6ix zip again; if it goes missing again, your antivirus may be removing it." The same for "mediamtx.exe is missing from the App's folder (…). Extract the whole Live6ix zip again; if it goes missing again, your antivirus may be removing it.", and "ffmpeg.exe and mediamtx.exe are missing from the App's folder (…). Extract the whole Live6ix zip again; if it goes missing again, your antivirus may be removing it."
- "The Host page could not start on 127.0.0.1: …" or "The viewer link could not start: …": a security program blocked it, or (for the viewer link, on port 8190) another program holds the port. Close the other copy of Live6ix if one is open, then open it again.
- "Something went wrong: …": the App hit a bug and stopped. Open it again; if it happens again, report it with that line.
- "That window or monitor is gone. Pick another source." and "The captured window or monitor is gone. Pick another source.": choose a source again on the Host page.
- "Turn on Transmit or Replay.": both are off on the Host page; turn one on.
- "The captured window is gone. Pick another source.", on the Host page: the same, from FFmpeg.
- "The video encoder could not start. Pick another codec, or close what else uses the GPU encoder." (with the encoder's name when FFmpeg gives it) and "FFmpeg stopped with an error. See the FFmpeg log below.": the Host page shows FFmpeg's log under the line.
- "The local MediaMTX stopped: …": MediaMTX, which sends the video to your friends, quit; the App starts it again with the stream.
- "MediaMTX did not start: …", "MediaMTX failed: …", "MediaMTX exited without any output.", "MediaMTX did not answer in 5 s." or "MediaMTX did not answer in 5 s: …" or "No free port for MediaMTX: …", after Start (on the Card as "! Error: …"): nothing went on air. An antivirus may have blocked or removed `mediamtx.exe`. Allow it (or extract the zip again), then press Start again.
- "FFmpeg failed: …" on the Card: the Host page says what happened in one line, with FFmpeg's log under it.
- "Upload can't keep up: frames are being dropped. Lower the bitrate."
- "The bitrate didn't change on the air (…): restarting the stream": friends reconnect by themselves.
- "Encoder can't keep up: frames are being dropped. Lower the FPS or the resolution, or close what is using the GPU."
- "Encoding on the CPU (libx264): expect high CPU use.": no GPU encoder passed the App's check.
- "This Windows does not allow separating sound by app: the entire PC sound will go out." and "Couldn't isolate …'s sound; the whole PC's sound goes on air": your friends hear everything your PC plays.
- "The chosen microphone isn't connected: nothing from it goes on air.": plug it back in, or pick another on the Host page.
- Saving a Clip: "Nothing new to save" (nothing new since the last Clip), "Failed: disk full", or "Failed: …" with the reason; nothing is lost from the Replay, so you can save again. Choosing the Clips folder: "Failed: that folder's path is too long" or "Failed: couldn't keep that folder".
- On the Host page, "Server connection lost. Reconnecting…" and "The app lost connection. Waiting for it to return…": the page and the App reconnect by themselves; if the App was closed, open it again. "Stream ended or invalid link.": the Live ended, or this Host page is from an earlier one; open the Host page again from the Card.
- "Couldn't update (…). Download it at https://github.com/RafaelHGOliveira/live6ix-open/releases/latest": nothing changed; download the new zip by hand.
- "Updated to … but couldn't restart (…). Open the app again."

## Notes for v1

- **What the zip holds.** Each release's zip holds, side by side in one folder: the App `live6ix-open.exe`, its two sibling programs `ffmpeg.exe` and `mediamtx.exe`, Live6ix's license `LICENSE.md` with its `ADDITIONAL-PERMISSION.md`, the third-party notices `THIRD-PARTY-NOTICES.md`, FFmpeg's own license `FFMPEG-LICENSE.txt`, and `FFMPEG-SOURCE.txt`, which points to FFmpeg's source (on its own release of this repo; for 0.6.0, on the same release as the zip). Unzip the whole zip into any folder and run `live6ix-open.exe` from there: it needs the other two programs next to it.
- **Kick and Ban.** From the Host page's room list, Kick takes a Viewer out now, and reloading the page brings them back. Ban keeps them out for the rest of the Live, matched by their internet address (IP) and a mark kept in their browser. It is easy to dodge: someone who changes network (mobile data instead of the Wi-Fi) and browser (or opens a private window) gets past it. A Ban also blocks anyone else who joins from the same internet connection, such as the same home network.
- **License.** Free to use for anything, monetized streams included; not to be sold. Live6ix is source-available, not open source: the [PolyForm Noncommercial License 1.0.0](LICENSE.md) with an [additional permission](ADDITIONAL-PERMISSION.md) to run it, changed or not, for any purpose, while distributing it for a commercial purpose (selling it, charging for access, bundling it with something sold) needs a separate license from the author. Contributions are welcome under a [Contributor License Agreement](CLA.md) that keeps the author the only one who licenses and sells Live6ix: see [CONTRIBUTING.md](CONTRIBUTING.md). `ffmpeg.exe` with its patches and build scripts (GPL), `mediamtx.exe` (MIT), the Slint badge and the vendored noble-secp256k1 (MIT) are not covered by it and keep their own licenses. FFmpeg's complete source, `ffmpeg-source.tar`, is on a release of its own in this repo, one for each FFmpeg build (a pre-release named `ffmpeg-<its version>-<its hash>`), and the zip's `FFMPEG-SOURCE.txt` points to it with its SHA-256 (0.6.0, the first release, carries it next to its zip instead); `THIRD-PARTY-NOTICES.md` lists everything else Live6ix ships, with its license.
- **Made with Slint.** The App's window is built with [Slint](https://slint.dev), under its Royalty-free License 2.0, which asks for this badge:

  <a href="https://slint.dev"><picture><source media="(prefers-color-scheme: dark)" srcset="server/public/made-with-slint-dark.svg"><img alt="#MadeWithSlint" src="server/public/made-with-slint-light.svg"></picture></a>

## Support

<a href="https://buymeacoffee.com/rafaelh9six"><img src="https://cdn.buymeacoffee.com/buttons/v2/default-yellow.png" alt="Buy Me a Coffee" height="42"></a>
<a href="https://ko-fi.com/rafaelh9six"><img src="https://storage.ko-fi.com/cdn/kofi2.png?v=3" alt="Support me on Ko-fi" height="42"></a>
