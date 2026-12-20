#!/bin/bash
# The Corresponding Source of the ffmpeg.exe build.sh makes (LGPLv2.1 section 4) as one tar at $2, with
# its sha256 next to it: SOURCE-README.md as README.md, the scripts, sources.txt, container.txt, the
# patches, and under sources/ every tarball of sources.txt (from $1, fetched and checked first). The
# tar is the same bytes for the same inputs: a fixed order, build.sh's SOURCE_DATE_EPOCH as every
# file's time, root as owner, and modes from the executable bit only.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
sources=${1:?usage: pack-source.sh SOURCES_DIR OUT.tar}
dest=${2:?usage: pack-source.sh SOURCES_DIR OUT.tar}
bash "$here/fetch-sources.sh" "$sources"
epoch=$(sed -n 's/^export SOURCE_DATE_EPOCH=\([0-9]*\).*/\1/p' "$here/build.sh")
mapfile -t names < <(grep -v '^#' "$here/sources.txt" | awk 'NF { print $3 }')
mkdir -p "$(dirname "$dest")"
tar --format=gnu --mtime=@"$epoch" --owner=0 --group=0 --numeric-owner --mode=u=rwX,go=rX \
  --transform='s|^SOURCE-README\.md$|README.md|' --transform='s|^[^/]*\.tar\.gz$|sources/&|' \
  --transform='s|^|ffmpeg-source/|' -cf "$dest" \
  -C "$here" SOURCE-README.md build.sh fetch-sources.sh pack-source.sh sources.txt container.txt \
  gfxcapture-dup-frames.patch control-bitrate.patch control-keyframe.patch \
  -C "$(cd "$sources" && pwd)" "${names[@]}"
(cd "$(dirname "$dest")" && sha256sum "$(basename "$dest")" > "$(basename "$dest").sha256")
