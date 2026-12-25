# live6ix-open

A local version of live6ix, published with its source: a Windows app that captures your screen, encodes it on your own GPU (or CPU) and serves the stream to your friends' browsers straight from your PC, with no VPS, no account and no server of the author's. It is source-available, not open source: see License below. The decisions behind v1 live in this repo's GitHub issues, starting from the map issue labelled `wayfinder:map`.

Windows 10 or 11, 64-bit, only. Viewers need nothing but a browser. **v1 can't run where Smart App Control is on**: check before you download (below).

## Install and first run

1. Download the zip, `Live6ix-<version>.zip`, from the [latest release](https://github.com/RafaelHGOliveira/live6ix-open/releases/latest).
2. Right-click it, **Extract All…**, and pick a folder of your own, such as `Documents\Live6ix`. `live6ix-open.exe` is the whole App, and the only file in the zip.
3. Open `live6ix-open.exe`. Windows shows **"Windows protected your PC"**: click **More info**, then **Run anyway**. Live6ix is unsigned (below), so Windows shows this for every new version.
4. Windows asks whether to let an app from an unknown publisher make changes to your device: click **Yes**, every time you open it. Live6ix runs as administrator, to give its encoder priority on the GPU while a game uses it. On a Windows account that isn't an administrator's, this takes an administrator's password, and the App then keeps its settings, its log and your Clips in that administrator's folders.
5. Windows Firewall asks once, for `live6ix-open.exe`, when it first opens its ports. **Allow it**, on private and public networks: the App answers your friends' browsers and sends them the video. Blocking it means friends can't watch.
6. The App's window (the Card) and the Host page in your browser open by themselves, and the App checks your screens, sound, encoders and network with nothing to answer. The Host page starts with your first monitor chosen: press **Start**, then send the link with the **Copy** button, on the Card or the Host page.

## v1 is unsigned, and what that costs

v1 has no code-signing certificate: the free services don't take this project, and a paid certificate costs more than v1 can justify. So:

- **Every** new version shows "Windows protected your PC" once: **More info**, then **Run anyway**.
- **Smart App Control blocks v1.** On a PC where Smart App Control is on (Windows Security → App & browser control → Smart App Control), Windows blocks `live6ix-open.exe` and the `ffmpeg.exe` it carries, with no way to allow them. v1 can't run there.
- **Antivirus may warn.** Some antivirus flag new unsigned programs, and may quarantine `live6ix-open.exe` or the `ffmpeg.exe` it unpacks to `%LOCALAPPDATA%\Live6ix\bin`. The App writes that one again when it opens and finds it gone or changed; if your antivirus keeps removing or blocking it, the Card says so (below): allow it there, if you trust this release.

## Who can watch

The App tries to reach friends anywhere by itself. For a few seconds after it opens, and again when your network changes, the Card and the Host page say "Checking who can watch…" and show no link yet. Then they tell you who can watch, with the link to send and one next step:

- "Friends anywhere can watch": Copy the link and send it to your friends.
- "Friends anywhere can try; some networks may not connect": Send the link. If a friend can't connect, ask them to switch between Wi-Fi and mobile data.
- "Only people on this Wi-Fi can watch": Send the link to people on this Wi-Fi. To reach friends elsewhere, try again from another internet connection.

The App keeps checking while it is open. If your internet address changes during a live, the old link stops working and the Card and the Host page show a new one within a few minutes: send it to your friends again.

**Your IP address.** The video goes straight from your PC to each friend's browser, with no server in between, so your friends' browsers have to know your internet address (IP). As the Host page says: "Anyone with the link can find out your IP address. Send it only to people you trust." Your PC sees each Viewer's address too, but Viewers don't see each other's. To set the connection up, both sides ask public servers (STUN, and Nostr relays on some networks), which see their addresses but not the video, the names or the chat. On those networks the link opens a page on GitHub, which sees the address of whoever opens it.

## Encode on the GPU or the CPU

**Encode on**, in the Host page's Video settings, says which part of your PC compresses the video. **GPU** is the default and the right choice for most PCs. Choose **CPU** when the GPU is the busy part (a game at its limit, another program using the GPU's encoder, a driver that misbehaves) and the processor has room. Only the encoding moves: the GPU still captures the screen and resizes the picture, so it is relieved, not idle.

On the CPU:

- The codec is H.264, the only one the App makes there. The codec you had chosen comes back when you go back to **GPU**.
- A new bitrate on air restarts the stream, and your friends reconnect by themselves. Set it before you start.
- The App can't lower the bitrate by itself when your upload can't keep up, so that box is off.
- The stream can use more upload than the bitrate you set, most of all with a lot of movement.
- The processor works harder. If frames drop, lower the resolution or the FPS: the App never does it for you.

You can switch during a live: the link stays, and your friends reconnect by themselves. The App remembers the choice, and a Replay is encoded there too.

When only one of the two passes the App's check, the field is locked on it and says why: "No GPU encoder works on this PC." or "The CPU encoder doesn't work on this PC." Your saved choice stays, and applies again once that side passes.

## Clips

With Replay on, the App keeps the last minutes of your screen in memory, and saving a Clip writes an MP4 to the `Live6ix` folder in your Videos folder (wherever Windows keeps it). The Host page lets you choose another folder.

Closing the App while only Replay is on asks first: "Close Live6ix? The Replay minutes you haven't saved will be lost." A Clip you just saved is finished before the App closes, for up to 30 seconds.

## Updates

At launch, the App reads this repo's update notice on GitHub (the `updates` branch), and contacts nothing else for updates but the release on GitHub that notice names. When there is one, the Card says "A new version is ready: … (you have …)." with **Update** and **Not now**. Update downloads the release's whole zip, checks it against a signature only the author can make, replaces `live6ix-open.exe` with the one in it, and opens the new version. If it can't be replaced, it stays as it was. The new exe is unsigned too, so Windows may show "Windows protected your PC" again. Live6ix 0.7.0 and older can't take a newer zip this way, because they look in it for files it no longer holds: download the new zip instead.

## When something goes wrong

What the App says, where "…" is a folder, a version or a reason it fills in:

- "Live6ix couldn't unpack FFmpeg into …: …. Check that the folder isn't read-only; if it keeps failing, your antivirus may be blocking it.": the App couldn't write the FFmpeg it carries to `%LOCALAPPDATA%\Live6ix\bin` (see "Your own FFmpeg" below).
- "FFmpeg isn't at …, the file SCREEN_SHARE_FFMPEG names. Point it at your ffmpeg.exe, or remove it to use the FFmpeg Live6ix carries.": the `SCREEN_SHARE_FFMPEG` environment variable names a file that isn't there (see "Your own FFmpeg" below).
- "ffmpeg.exe is missing from the App's folder (…), and this build of Live6ix carries none. Put one there, or name yours in SCREEN_SHARE_FFMPEG.": only a build of your own made without FFmpeg says this. The `live6ix-open.exe` of a release always carries it.
- "The Host page could not start on 127.0.0.1: …", "The viewer link could not start: …" or "The video server could not start: …": a security program blocked it, or (for the viewer link, on port 8190) another program holds the port. Close the other copy of Live6ix if one is open, then open it again.
- "Something went wrong: …": the App hit a bug and stopped. Open it again; if it happens again, report it with that line.
- "That window or monitor is gone. Pick another source." and "The captured window or monitor is gone. Pick another source.": choose a source again on the Host page.
- "Turn on Transmit or Replay.": both are off on the Host page; turn one on.
- "The captured window is gone. Pick another source.", on the Host page: the same, from FFmpeg.
- "The video encoder could not start. Pick another codec, encode on the CPU, or close what else uses the GPU encoder." (with the encoder's name when FFmpeg gives it): the GPU's encoder failed. Do one of the three, then start again; for the CPU, choose it in **Encode on** (above). The stream stays stopped until you do: the App never moves to the CPU by itself.
- "The video encoder could not start. Pick another codec, or close what else uses the GPU encoder.": the same on a PC whose CPU encoder didn't pass the App's check.
- "The video encoder could not start. See the FFmpeg log below." (the CPU's encoder failed) and "FFmpeg stopped with an error. See the FFmpeg log below.": the Host page shows FFmpeg's log under the line.
- "FFmpeg failed: …" on the Card: the Host page says what happened in one line, with FFmpeg's log under it.
- "Upload can't keep up: frames are being dropped. Lower the bitrate."
- "The bitrate didn't change on the air (…): restarting the stream": friends reconnect by themselves.
- "The video server stopped (…): restarting the stream": the part of the App that sends the video to your friends hit an error and started again; friends reconnect by themselves. If it keeps happening, the stream ends with "The video server keeps stopping". "The video server stopped (…) and started again": the same while nothing was going out to friends (stopped, paused or with Replay only). There is nothing to do, and a Replay goes on.
- "Encoder can't keep up: frames are being dropped. Lower the FPS or the resolution, or close what is using the GPU."
- "Encoder can't keep up: frames are being dropped. Lower the FPS or the resolution, or close what is using the CPU.": the same while the CPU encodes.
- "Encoding on the CPU (libopenh264): expect high CPU use.": you chose **CPU** in **Encode on** (above), or no GPU encoder passed the App's check. You can still pick any resolution and FPS; if frames drop, lower them. With this encoder the App can't lower the bitrate by itself, and changing it on air reconnects your friends.
- "This Windows does not allow separating sound by app: the entire PC sound will go out." and "Couldn't isolate …'s sound; the whole PC's sound goes on air": your friends hear everything your PC plays.
- "The chosen microphone isn't connected: nothing from it goes on air.": plug it back in, or pick another on the Host page.
- Saving a Clip: "Nothing new to save" (nothing new since the last Clip), "Failed: disk full", or "Failed: …" with the reason; nothing is lost from the Replay, so you can save again. Choosing the Clips folder: "Failed: that folder's path is too long" or "Failed: couldn't keep that folder".
- On the Host page, "Server connection lost. Reconnecting…" and "The app lost connection. Waiting for it to return…": the page and the App reconnect by themselves; if the App was closed, open it again. "Stream ended or invalid link.": the Live ended, or this Host page is from an earlier one; open the Host page again from the Card.
- "Couldn't update (…). Download it at https://github.com/RafaelHGOliveira/live6ix-open/releases/latest": nothing changed; download the new zip by hand.
- "Updated to … but couldn't restart (…). Open the app again.": the new version is in place; close Live6ix and open it. Updating from 0.8.4 always ends this way, once: that version ran without administrator rights, and Windows doesn't let it open one that asks for them.

**Reporting a problem.** The App keeps a log, `%APPDATA%\live6ix-open\live6ix.log`, with the one of the time before in `live6ix.log.1`. It has what went wrong with the sound, the GPU or FFmpeg, and no link, name, chat message or anyone's IP address: attach it to your report. If your settings are gone, look for `config.json.bad` in the same folder: the App couldn't read that file, kept it and started over.

## Notes for v1

- **What the zip holds.** The App, `live6ix-open.exe`, and nothing else: unzip it into any folder and run it from there. It carries FFmpeg and the licenses inside itself, and when it opens it puts them in `%LOCALAPPDATA%\Live6ix`: the licenses in `%LOCALAPPDATA%\Live6ix\notices`, which has Live6ix's license `LICENSE.md` with its `ADDITIONAL-PERMISSION.md`, the third-party notices `THIRD-PARTY-NOTICES.md`, FFmpeg's own license `FFMPEG-LICENSE.txt`, and `FFMPEG-SOURCE.txt`, which points to FFmpeg's source. The zips up to 0.8.3 also held those files beside the App, and those up to 0.7.0 FFmpeg as a program of its own.
- **Your own FFmpeg.** FFmpeg is under the LGPL, and you can replace it with your own build. The App runs the `ffmpeg.exe` the `SCREEN_SHARE_FFMPEG` environment variable names (the full path to an exe; if it isn't there, the App says so rather than use another). Without that variable it runs the one it carries inside itself, which it unpacks to `%LOCALAPPDATA%\Live6ix\bin\ffmpeg.exe` (with its SHA-256 in `ffmpeg.exe.sha256`, rewritten whenever it differs). With or without it, the licenses and notices go in `%LOCALAPPDATA%\Live6ix\notices`. It doesn't run an `ffmpeg.exe` that sits next to `live6ix-open.exe`. To keep every feature, build yours from `ffmpeg-source.tar`, which carries the App's patches to FFmpeg.
- **Kick and Ban.** From the Host page's room list, Kick takes a Viewer out now, and reloading the page brings them back. Ban keeps them out for the rest of the Live, matched by their internet address (IP) and a mark kept in their browser. It is easy to dodge: someone who changes network (mobile data instead of the Wi-Fi) and browser (or opens a private window) gets past it. A Ban also blocks anyone else who joins from the same internet connection, such as the same home network.
- **License.** Free to use for anything, monetized streams included; not to be sold. Live6ix is source-available, not open source: the [PolyForm Noncommercial License 1.0.0](LICENSE.md) with an [additional permission](ADDITIONAL-PERMISSION.md) to run it, changed or not, for any purpose, while distributing it for a commercial purpose (selling it, charging for access, bundling it with something sold) needs a separate license from the author. Contributions are welcome under a [Contributor License Agreement](CLA.md) that keeps the author the only one who licenses and sells Live6ix: see [CONTRIBUTING.md](CONTRIBUTING.md). `ffmpeg.exe` with its patches and build scripts (LGPL v2.1 or later), the Slint badge and the vendored noble-secp256k1 (MIT) are not covered by it and keep their own licenses. FFmpeg's complete source, `ffmpeg-source.tar`, is on a release of its own in this repo, one for each FFmpeg build (a pre-release named `ffmpeg-<its version>-<its hash>`), and each release's notes and the App's `FFMPEG-SOURCE.txt` point to it (older releases such as 0.6.0 carried it next to the zip instead); `THIRD-PARTY-NOTICES.md` lists everything else Live6ix ships, with its license.
- **Made with Slint.** The App's window is built with [Slint](https://slint.dev), under its Royalty-free License 2.0, which asks for this badge:

  <a href="https://slint.dev"><picture><source media="(prefers-color-scheme: dark)" srcset="server/public/made-with-slint-dark.svg"><img alt="#MadeWithSlint" src="server/public/made-with-slint-light.svg"></picture></a>

## Support

<a href="https://buymeacoffee.com/rafaelh9six"><img src="https://cdn.buymeacoffee.com/buttons/v2/default-yellow.png" alt="Buy Me a Coffee" height="42"></a>
<a href="https://ko-fi.com/rafaelh9six"><img src="https://storage.ko-fi.com/cdn/kofi2.png?v=3" alt="Support me on Ko-fi" height="42"></a>
