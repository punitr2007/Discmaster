#!/usr/bin/env bash
# Download a checksum-verified FFmpeg build.  Usage: fetch_ffmpeg.sh linux64|win64 DEST
# DEST gets ffmpeg and ffprobe, plus DEST/THIRD_PARTY with the licence and source details.
set -euo pipefail
platform=$1 dest=$2 series=8.1
base=https://github.com/BtbN/FFmpeg-Builds/releases/download/latest
case $platform in
  linux64) ext=tar.xz exe= ;;
  win64) ext=zip exe=.exe ;;
  *) echo "unknown platform: $platform" >&2; exit 1 ;;
esac
file=ffmpeg-n$series-latest-$platform-gpl-$series.$ext

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
curl -fsSL --retry 3 -o "$tmp/$file" "$base/$file"
curl -fsSL --retry 3 -o "$tmp/sums" "$base/checksums.sha256"
(cd "$tmp" && grep -F " $file" sums | tr -d '\r' | sha256sum -c -)

if [ "$ext" = tar.xz ]; then
  tar -xJf "$tmp/$file" -C "$tmp"
elif command -v unzip >/dev/null; then
  unzip -q "$tmp/$file" -d "$tmp"
else
  # Git Bash may lack unzip, and its own tar cannot read zip files; the one in Windows can.
  "$SYSTEMROOT/System32/tar.exe" -xf "$(cygpath -w "$tmp/$file")" -C "$(cygpath -w "$tmp")"
fi
mkdir -p "$dest/THIRD_PARTY"
cp "$tmp"/ffmpeg-*/bin/ffmpeg$exe "$tmp"/ffmpeg-*/bin/ffprobe$exe "$dest/"
cp "$tmp"/ffmpeg-*/LICENSE.txt "$dest/THIRD_PARTY/FFmpeg-GPL-3.0.txt"
version=$("$dest/ffmpeg$exe" -version | tr -d '\r')
commit=$(sed -nE '1s/^ffmpeg version [^ ]*-g([0-9a-f]+).*/\1/p' <<<"$version")
# The GPL requires pointing to the exact source of the binary we ship.
[ -n "$commit" ] || { echo "cannot tell the FFmpeg source commit" >&2; exit 1; }
printf 'Source: https://github.com/FFmpeg/FFmpeg/tree/%s\n\n%s\n' "$commit" "$version" > "$dest/THIRD_PARTY/ffmpeg-build.txt"
