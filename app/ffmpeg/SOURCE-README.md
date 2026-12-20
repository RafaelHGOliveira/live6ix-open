# Corresponding Source of Live6ix's ffmpeg.exe

This archive is the Corresponding Source (the complete corresponding machine-readable source code that GNU LGPL version 2.1, section 4, requires for distributing the executable) of the `ffmpeg.exe` in the Live6ix release zips whose `FFMPEG-SOURCE.txt` names the release this archive is on: FFmpeg built for Windows x64 with only the components Live6ix uses, with no GPL component, licensed as a whole under the LGPL version 2.1 or later. Its `LICENSE.txt` holds that license and the notices of the libraries linked in.

## Contents

- `sources/`: every source tarball the build uses, as fetched from upstream. `sources.txt` gives each one's URL and SHA-256.
  - FFmpeg at commit `46d8f462ee`, from github.com/FFmpeg/FFmpeg.
  - opus (with the model data its `autogen.sh` downloads), nv-codec-headers, the AMF headers and libvpl, at the commits BtbN/FFmpeg-Builds `9acad4a` pinned.
  - OpenH264 v2.7.0 (commit `1bca62311e`, from github.com/cisco/openh264): the CPU H.264 encoder, `libopenh264`.
- `gfxcapture-dup-frames.patch`: adds `dup_frames` to the `gfxcapture` filter, so a still Source keeps sending frames.
- `control-bitrate.patch`: adds the `-control` channel, which changes a running encoder's bitrate (a Reconfigure).
- `control-keyframe.patch`: adds the channel's `keyframe` command, which makes the next video frame a keyframe a new decoder can start at. It applies after `control-bitrate.patch`.
- `build.sh`: unpacks, patches, configures and builds everything into `out/ffmpeg.exe`.
- `fetch-sources.sh`: checks the tarballs in `sources/` against `sources.txt`, and downloads any that is missing.
- `pack-source.sh`: makes this archive.
- `container.txt`: the Debian forky container the build runs in, pinned by digest. `build.sh` installs the toolchain from Debian's snapshot archive at a fixed instant, so the same packages come in on every run.

## Rebuilding

On Linux with Docker and network access (the toolchain comes from snapshot.debian.org):

```sh
tar -xf ffmpeg-source.tar
cd ffmpeg-source
docker run --rm -v "$PWD:/src" -w /src -e FFBUILD_SOURCES=/src/sources "$(cat container.txt)" bash build.sh
sha256sum out/ffmpeg.exe
```

The build checks every tarball in `sources/` against its pinned SHA-256 before using it. The result is `out/ffmpeg.exe` with its `ffmpeg.exe.sha256`, `LICENSE.txt` and `buildconf.txt` (FFmpeg's configure line, then the toolchain's package versions). For the same SHA-256 as the released exe, keep the build's default scratch folder (`/tmp/ffbuild` in the container, without setting `FFBUILD_WORK`), because its path is part of the configure line the exe carries.
