#!/usr/bin/env bash
# Download checksum-verified cd-paranoia for Windows (built by MSYS2).  Usage: fetch_paranoia.sh DEST
# DEST gets cd-paranoia.exe and its DLLs, plus DEST/THIRD_PARTY with the version details.
set -euo pipefail
# The main server: mirror.msys2.org redirects to random mirrors, and some refuse downloads.
dest=$(realpath -m "$1") base=https://repo.msys2.org/mingw/ucrt64
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$dest/THIRD_PARTY"
: > "$dest/THIRD_PARTY/cd-paranoia-build.txt"
while read -r sum name; do
  file=mingw-w64-ucrt-x86_64-$name-any.pkg.tar.zst
  curl -fsSL --retry 3 -o "$tmp/$file" "$base/${file//+/%2B}"
  echo "$sum *$tmp/$file" | sha256sum -c -
  # Git Bash's tar may lack zstd; the one in Windows has it.
  "$SYSTEMROOT/System32/tar.exe" -xf "$(cygpath -w "$tmp/$file")" -C "$(cygpath -w "$tmp")"
  echo "$base/$file" >> "$dest/THIRD_PARTY/cd-paranoia-build.txt"
done <<'PACKAGES'
2ea5cae8fd178a6df14b22cd4cf7aa489ac83b4aaf9229ed103e6248fa5ba278 libcdio-paranoia-10.2+2.0.2-2
f5df42828e1520a99d05823ef498dacdeb52d44e1fdd745def5cf6f0646c129a libcdio-2.4.0-1
8a45dc317a285a036bddd79e01505d67b79e44ff49fc3f6e7177a5ea98d098cf libiconv-1.19.1-1
521ff237e112e56378d0a29457e88dabdccc1d8d1718d26cd813ab22e25ea875 libwinpthread-14.0.0.r777.g38da246f8-2
PACKAGES
cd "$tmp/ucrt64"
cp bin/{cd-paranoia.exe,libcdio_cdda-2.dll,libcdio_paranoia-2.dll,libcdio-21.dll,libiconv-2.dll,libwinpthread-1.dll} "$dest/"
cp share/licenses/*winpthread*/COPYING "$dest/THIRD_PARTY/winpthreads.txt"
