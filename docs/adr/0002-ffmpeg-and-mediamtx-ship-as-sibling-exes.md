# FFmpeg and MediaMTX ship as sibling exes in the Release zip, not embedded in the App

*Update (2026-12-19): ADR 0005 builds FFmpeg as LGPL v2.1+ without `libx264`, so the GPL premise below no longer holds. The sibling layout stays until the later steps of that spec.*

*Update (2026-12-20, issue #76): ADR 0006 takes MediaMTX out: the App serves the media itself, in-process. The zip holds `live6ix-open.exe` and `ffmpeg.exe`, and the Windows Firewall asks once.*

live6ix embedded `ffmpeg.exe` and `mediamtx.exe` as bytes inside its own exe and unpacked them on first run. Live6ix ships them as separate files in the Release zip. The App is under PolyForm Noncommercial 1.0.0, and `ffmpeg.exe` (GPL v3 with `libx264`) is an aggregate only if it stays a separate program. Separate files are the reading of GPLv3 section 5 nobody contests, while embedding the bytes is contested (research #8, issue #4). The cost: three files that Smart App Control and antivirus each judge, two Windows Firewall prompts (the App and MediaMTX), and an updater that swaps more than one exe (issue #19).
