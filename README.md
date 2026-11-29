# live6ix-local

A fully local version of live6ix, meant to be published with its source: a single Windows `.exe` that captures your screen, encodes it on your own GPU and serves the stream to your friends' browsers straight from your PC, with no VPS, no account and nothing hosted by the author. The project is in its planning phase, and its license is still being decided. The open decisions on the way to a v1 spec live in this repo's GitHub issues, starting from the map issue labelled `wayfinder:map`.

## Notes for v1

- **Unsigned exe.** v1 ships without a code-signing certificate. On first launch Windows shows "Windows protected your PC": click **More info**, then **Run anyway**. On PCs where Smart App Control is on, Windows blocks the app (and its `ffmpeg.exe`) with no way to allow it, so v1 can't run there. Some antivirus may also warn.
- **License.** PolyForm Noncommercial 1.0.0, with a CLA for contributions. `ffmpeg.exe` with its patches and build scripts (GPL), `mediamtx.exe` (MIT) and the Slint badge are not covered by it and keep their own licenses.
