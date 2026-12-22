# The Release zip holds one program: the App, which carries FFmpeg inside itself

*Update (2026-12-22): since ADR 0008, after 0.8.2, the App no longer runs elevated.*

ADR 0002's sibling layout ends here (issue #78, the last step of the spec in issue #72). Since ADR 0005 `ffmpeg.exe` is LGPL v2.1 or later, since ADR 0006 there is no MediaMTX, and since issue #77 a release build carries the pinned `ffmpeg.exe` inside itself and unpacks it to `%LOCALAPPDATA%\Live6ix\bin\ffmpeg.exe`. So the zip of every release after v0.7.0 holds `live6ix-open.exe` and nothing else that runs: beside it only Live6ix's license with its additional permission, the third-party notices, FFmpeg's license and the pointer to FFmpeg's Corresponding Source. It stays a zip, and not the bare exe, so that those texts travel with the program, and because the zip is what the App's update downloads.

What follows from it:

- **The App doesn't run an `ffmpeg.exe` that sits beside it.** It runs the one `SCREEN_SHARE_FFMPEG` names, which is how the Broadcaster replaces the library as LGPL v2.1 asks, and otherwise the one it carries. A sibling that won, as it did until now, would be one an older zip left behind, never updated again, or a stranger's that happened to share the folder, run by an App that is elevated. Only a build that carries none (a debug build, the e2e's) still runs the sibling.
- **The update takes `live6ix-open.exe` out of the zip and swaps that one file.** `update::swap` no longer has several files to roll back together.
- **A release goes out only with FFmpeg inside the App.** `app/build.rs` embeds nothing but the exe `app/ffmpeg/ffmpeg.exe.sha256` pins and leaves that hash in the App as text; `scripts/release.mjs` refuses to sign an App that doesn't hold the pin.
- **No bridge from 0.7.0 and before.** The Apps of 0.6.1 to 0.7.0 take an `ffmpeg.exe` out of the zip too (0.6.1 a `mediamtx.exe` as well) and refuse a zip without it: "Couldn't update (ffmpeg.exe is not in the zip)", with the link to the release, and nothing changes on disk. 0.6.0 looks for the App as `Live6ix.exe` and already couldn't take 0.6.1. Rafael decided on 2026-12-21 to give them no zip of their own and no placeholder files, as v0.7.0's zip had for 0.6.x: nobody had downloaded those versions yet. Their Broadcaster downloads the new zip by hand, once.
- **An older zip's files stay where they are.** An `ffmpeg.exe` an older zip left in the folder stays there, unused: the App removes only what its own update leaves. v0.7.0's cleanup of 0.6.x's `mediamtx.exe` is gone with the placeholder it was for.

Smart App Control and antivirus now judge one downloaded file. The `ffmpeg.exe` the App unpacks is still a second unsigned program on disk, judged when it runs, at a path that stays the same across updates.
