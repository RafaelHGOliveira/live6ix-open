#!/bin/bash
# FFmpeg for the Windows app (spec 2026-10-14-own-ffmpeg-build-design.md section 6): win64, static,
# only the components the app's command lines use. Runs as root inside the container container.txt
# names (debian:forky: mingw-w64 12 has windows.graphics.capture.interop.h but no
# IGraphicsCaptureSession3, and gfxcapture needs both), as the CI does:
#   docker run --rm -v "$PWD:/repo" -w /repo "$(cat app/ffmpeg/container.txt)" bash app/ffmpeg/build.sh
# Sources are upstream's, at the URLs and sha256 of sources.txt (fetch-sources.sh). Output:
# app/ffmpeg/out/{ffmpeg.exe,LICENSE.txt,ffmpeg.exe.sha256,buildconf.txt} (LICENSE.txt: FFmpeg's LGPL
# v2.1, then the linked libraries' notices). No GPL component is linked (ADR 0005): configure runs
# without --enable-gpl and the build fails unless it reports "License: LGPL version 2.1 or later".
# FFBUILD_SOURCES: where downloads are kept between runs (the CI fills and caches it); FFBUILD_WORK:
# scratch. Its path ends up in the exe (-buildconf), so a byte-identical rebuild keeps the default.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
work=${FFBUILD_WORK:-/tmp/ffbuild}
src=${FFBUILD_SOURCES:-$work/sources}
prefix=$work/prefix
out=$here/out
host=x86_64-w64-mingw32
jobs=$(nproc)

# Reproducibility: the same packages on every run (forky is a testing suite, so its mirror moves:
# take it as Debian's snapshot archive kept it at this instant), a fixed clock for whatever reads
# SOURCE_DATE_EPOCH, and the same locale, time zone and umask.
snapshot=20261115T000000Z
export SOURCE_DATE_EPOCH=1794700800  # the snapshot instant, in seconds
export LC_ALL=C TZ=UTC
umask 022

export DEBIAN_FRONTEND=noninteractive
rm -f /etc/apt/sources.list.d/*
echo "deb [check-valid-until=no] http://snapshot.debian.org/archive/debian/$snapshot forky main" > /etc/apt/sources.list
apt-get -o Acquire::Retries=5 update -qq
apt-get -o Acquire::Retries=5 install -y -qq --no-install-recommends \
  gcc-mingw-w64-x86-64-posix g++-mingw-w64-x86-64-posix mingw-w64-tools binutils-mingw-w64-x86-64 \
  nasm cmake ninja-build make pkg-config autoconf automake libtool patch git xz-utils curl ca-certificates >/dev/null
# The posix thread model: gfxcapture runs its capture on a std::thread.
update-alternatives --set $host-gcc /usr/bin/$host-gcc-posix
update-alternatives --set $host-g++ /usr/bin/$host-g++-posix

rm -rf "$work/build" "$prefix" "$out"
mkdir -p "$src" "$work/build" "$prefix" "$out"

# Download (once) and check every source.
bash "$here/fetch-sources.sh" "$src"
# The one tarball of sources.txt whose name is $1-<commit or hash>.tar.gz.
tarball() {
  local f=("$src/$1"-[0-9a-f]*.tar.gz)
  [ ${#f[@]} = 1 ] && [ -f "${f[0]}" ] || { echo "FAIL: no single $1 tarball in $src"; exit 1; }
  echo "${f[0]}"
}

# An upstream archive (a GitHub or GitLab one: the tree under one root folder) into build/$1;
# any further arguments name the only paths to take from it, under that root.
unpack() {
  local dir=$1 f top
  f=$(tarball "$2")
  shift 2
  top=$(basename "$f" .tar.gz)
  mkdir -p "$work/build/$dir"
  tar -xzf "$f" -C "$work/build/$dir" --strip-components=1 --no-same-owner "${@/#/$top/}"
}

cat > "$work/toolchain.cmake" <<EOF
set(CMAKE_SYSTEM_NAME Windows)
set(CMAKE_SYSTEM_PROCESSOR x86_64)
set(CMAKE_C_COMPILER $host-gcc)
set(CMAKE_CXX_COMPILER $host-g++)
set(CMAKE_RC_COMPILER $host-windres)
set(CMAKE_FIND_ROOT_PATH /usr/$host $prefix)
set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)
set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)
EOF

# opus, as BtbN's 50-libopus.sh: first what its autogen.sh does, unpack the model data (which
# dnn/download_model.sh would download, here from sources.txt) and autoreconf.
unpack opus opus
(
  cd "$work/build/opus"
  tar -xzf "$(tarball opus_data)" --no-same-owner
  autoreconf -isf
  ./configure --host=$host --prefix="$prefix" --disable-shared --enable-static --disable-extra-programs --disable-doc
  make -j"$jobs"
  make install
)

# nv-codec-headers: the tree BtbN uses for FFmpeg 9 (master eddcea9e).
unpack ffnvcodec nv-codec-headers
make -C "$work/build/ffnvcodec" PREFIX="$prefix" install

# AMF: headers only, under include/AMF as FFmpeg expects.
unpack amf AMF amf/public/include LICENSE.txt
mkdir -p "$prefix/include"
cp -r "$work/build/amf/amf/public/include" "$prefix/include/AMF"

# libvpl (QSV), as BtbN's 50-onevpl.sh: its _MSC_VER fix, the static dispatcher, and -lstdc++ for
# whoever links it.
unpack libvpl libvpl
(
  cd "$work/build/libvpl"
  sed -i 's/^#if _MSC_VER < 1400$/#if defined(_MSC_VER) \&\& _MSC_VER < 1400/' libvpl/src/windows/mfx_dispatcher_defs.h
  cmake -S . -B build -GNinja -DCMAKE_TOOLCHAIN_FILE="$work/toolchain.cmake" -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_INSTALL_PREFIX="$prefix" -DCMAKE_INSTALL_BINDIR="$prefix/bin" -DCMAKE_INSTALL_LIBDIR="$prefix/lib" \
    -DBUILD_DISPATCHER=ON -DBUILD_DEV=ON -DBUILD_PREVIEW=OFF -DBUILD_TOOLS=OFF \
    -DBUILD_TOOLS_ONEVPL_EXPERIMENTAL=OFF -DINSTALL_EXAMPLE_CODE=OFF -DBUILD_SHARED_LIBS=OFF -DBUILD_TESTS=OFF
  ninja -C build -j"$jobs"
  ninja -C build install
  echo "Libs.private: -lstdc++" >> "$prefix/lib/pkgconfig/vpl.pc"
)

# OpenH264 (BSD 2-clause), the CPU H.264 encoder: its own Makefile, the mingw_nt platform, only the static
# library and its pkg-config file (FFmpeg's configure asks for "openh264 >= 1.3.0"). The Makefile's
# generate_version.sh asks git for a revision, and in this archive (no repository) falls back to "x".
unpack openh264 openh264
(
  cd "$work/build/openh264"
  make -j"$jobs" OS=mingw_nt ARCH=x86_64 CC=$host-gcc CXX=$host-g++ AR=$host-ar \
    PREFIX="$prefix" BUILDTYPE=Release USE_ASM=Yes USE_STACK_PROTECTOR=No install-static
)

# FFmpeg. --disable-everything --disable-autodetect, then by name what the app's command lines use
# (encoders.rs, transmitter/args.rs, thumbnail.rs), what fftools inserts on its own (scale, aformat,
# aresample, and trim/atrim for an output -t, which the proofs and tests use; the buffer sources and
# sinks are always built) and nothing else. Proof F3 is the authority on this list. FFmpeg's own
# threads are w32threads (mingw's default; BtbN uses pthreads).
unpack ffmpeg FFmpeg
(
  cd "$work/build/ffmpeg"
  # Without it, version.sh runs `git describe` on the repo it sits in.
  echo n9.0.2-22-g46d8f462ee > VERSION
  # gfxcapture's dup_frames (spec section 4): a still source keeps sending frames.
  patch -p1 < "$here/gfxcapture-dup-frames.patch"
  # -control (spec of issue #1, section 4): change a running encoder's bitrate, and amfenc follows it.
  patch -p1 < "$here/control-bitrate.patch"
  # -control keyframe (issue #76): the next video frame is a keyframe a new decoder can start at. It
  # builds on the patch above (the same channel, the same hand-over to the encoder thread).
  patch -p1 < "$here/control-keyframe.patch"
  PKG_CONFIG_LIBDIR=$prefix/lib/pkgconfig ./configure --prefix="$work/ffout" \
    --target-os=mingw32 --arch=x86_64 --cross-prefix=$host- --enable-cross-compile \
    --pkg-config=pkg-config --pkg-config-flags=--static \
    --extra-cflags="-I$prefix/include" --extra-ldflags="-L$prefix/lib -static -Wl,--no-insert-timestamp" \
    --disable-everything --disable-autodetect \
    --enable-static --disable-shared \
    --disable-ffplay --disable-ffprobe --disable-doc --disable-debug \
    --enable-w32threads --enable-d3d11va \
    --enable-libopus --enable-libopenh264 --enable-ffnvcodec --enable-nvenc --enable-amf --enable-libvpl \
    --enable-filter=gfxcapture,fps,select,setpts,asetpts,hwdownload,format,scale,aformat,aresample,anull,null,trim,atrim \
    --enable-encoder=h264_nvenc,hevc_nvenc,av1_nvenc,h264_amf,hevc_amf,av1_amf,h264_qsv,hevc_qsv,av1_qsv,libopenh264,libopus,mjpeg \
    --enable-decoder=pcm_f32le --enable-demuxer=wav,matroska \
    --enable-muxer=rtsp,rtp,null,image2pipe,tee,fifo,matroska,mp4 --enable-protocol=pipe,file,tcp,udp,rtp \
    --enable-parser=h264,hevc,av1,opus --enable-bsf=extract_extradata \
    --extra-version=screen-share | tee "$work/configure.txt"
  grep -q '^License: LGPL version 2.1 or later' "$work/configure.txt" || { echo "FAIL: license is not LGPL v2.1 or later"; exit 1; }
  # The encoders the app asks for are in, and x264 is not (ffmpeg.exe -encoders would say the same).
  for e in h264_nvenc hevc_nvenc av1_nvenc h264_amf hevc_amf av1_amf h264_qsv hevc_qsv av1_qsv libopenh264 libopus mjpeg; do
    grep -q "^#define CONFIG_$(echo "$e" | tr a-z A-Z)_ENCODER 1" config_components.h || { echo "FAIL: encoder $e is not enabled"; exit 1; }
  done
  grep -q '^#define CONFIG_LIBX264_ENCODER 0' config_components.h || { echo "FAIL: libx264 is not off"; exit 1; }
  grep -q '^#define CONFIG_GFXCAPTURE_FILTER 1' config_components.h || {
    # configure only lists the dependencies, not the one that failed: show its own checks.
    echo "== why gfxcapture is off (ffbuild/config.log)"
    ls -l /usr/$host/include/windows.graphics.capture.interop.h || true
    grep -n -E '^(check_|test_cxx|C\+\+|.*cxx17)' ffbuild/config.log | grep -iE 'cxx17|std=c\+\+17|thread|d3d11|GraphicsCapture' | head -40 || true
    grep -n -i -B3 -A30 -E 'check_(cxx|type|cpp|struct).*(CIGraphicsCaptureSession3|IGraphicsCaptureItemInterop)|IGraphicsCaptureItemInterop|CIGraphicsCaptureSession3' ffbuild/config.log | head -150 || true
    grep -n -i -A12 -E 'check_cxxflags|test_cxx.*17|cxx17' ffbuild/config.log | head -60 || true
    echo "FAIL: gfxcapture is not enabled (toolchain headers?)"; exit 1
  }
  grep -q dup_frames libavfilter/vsrc_gfxcapture.c || { echo "FAIL: the dup_frames patch is not in"; exit 1; }
  grep -q control_take_bitrate fftools/ffmpeg_enc.c || { echo "FAIL: the control-bitrate patch is not in"; exit 1; }
  grep -q control_take_keyframe fftools/ffmpeg_enc.c || { echo "FAIL: the control-keyframe patch is not in"; exit 1; }
  make -j"$jobs"
  make install
  cp COPYING.LGPLv2.1 "$out/LICENSE.txt"
  grep FFMPEG_CONFIGURATION config.h > "$out/buildconf.txt"
)
# LICENSE.txt: FFmpeg's LGPL v2.1, which covers the whole exe (nothing linked is GPL), then the notices
# of what is linked in with it, which BSD and MIT ask for next to the binary. GCC's libstdc++ and libgcc
# carry the GCC Runtime Library Exception, which asks for nothing.
notice() { printf '\n\n==== %s ====\n\n' "$1"; shift; cat "$@"; }
# winpthreads (gfxcapture's std::thread) and the CRT come from mingw-w64-x86-64-dev: its Debian copyright
# file holds the notices of every part of that runtime.
dpkg -S libwinpthread.a | grep -q '^mingw-w64-x86-64-dev:' || { echo "FAIL: libwinpthread.a is not from mingw-w64-x86-64-dev"; exit 1; }
{
  printf '\n\n==== Libraries linked into ffmpeg.exe with FFmpeg ====\n\n'
  printf 'opus (BSD 3-clause), OpenH264 (BSD 2-clause), libvpl (MIT), AMF headers (MIT), nv-codec-headers\n'
  printf '(MIT), the mingw-w64 runtime and winpthreads (ZPL 2.1, MIT and others), GCC'"'"'s libstdc++ and libgcc\n'
  printf '(GPL v3 with the GCC Runtime Library Exception).\n'
  printf 'Their notices follow.\n'
  notice 'opus' "$work/build/opus/COPYING"
  notice 'OpenH264' "$work/build/openh264/LICENSE"
  notice 'libvpl (Intel VPL dispatcher)' "$work/build/libvpl/LICENSE"
  notice 'AMF headers' "$work/build/amf/LICENSE.txt"
  # nv-codec-headers has no license file: each header opens with its notice (two different holders).
  notice 'nv-codec-headers' /dev/null
  for h in nvEncodeAPI.h dynlink_loader.h; do sed -n '1,/\*\//p' "$work/build/ffnvcodec/include/ffnvcodec/$h"; done
  notice "mingw-w64 runtime and winpthreads (Debian's copyright file of mingw-w64-x86-64-dev)" \
    /usr/share/doc/mingw-w64-x86-64-dev/copyright
} >> "$out/LICENSE.txt"
# Record the toolchain the snapshot gave this build.
dpkg-query -W 'gcc-mingw-w64*' 'g++-mingw-w64*' mingw-w64-x86-64-dev binutils-mingw-w64-x86-64 nasm cmake autoconf automake libtool >> "$out/buildconf.txt"

$host-strip -o "$out/ffmpeg.exe" "$work/ffout/bin/ffmpeg.exe"
echo "== DLLs (Windows system DLLs only)"
dlls=$($host-objdump -p "$out/ffmpeg.exe" | sed -n 's/.*DLL Name: //p' | sort -u)
echo "$dlls"
if echo "$dlls" | grep -iE '^lib'; then echo "FAIL: a mingw runtime DLL is linked"; exit 1; fi
(cd "$out" && sha256sum ffmpeg.exe > ffmpeg.exe.sha256)
ls -l "$out"
cat "$out/buildconf.txt" "$out/ffmpeg.exe.sha256"
