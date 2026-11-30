#!/bin/bash
# Downloads every source in sources.txt into $1 (once: a file already there is only checked) and
# checks it against its pinned sha256. Run by the CI before the build and by build.sh itself.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
dir=${1:?usage: fetch-sources.sh DIR}
mkdir -p "$dir"
while read -r url sha name; do
  case $url in ''|'#'*) continue ;; esac
  f=$dir/$name
  if [ ! -f "$f" ]; then
    rm -f "$f.part"
    curl -fsSL --retry 3 -o "$f.part" "$url"
    mv "$f.part" "$f"
  fi
  echo "$sha  $f" | sha256sum -c --quiet - || { echo "FAIL: $name is not $sha"; exit 1; }
done < "$here/sources.txt"
