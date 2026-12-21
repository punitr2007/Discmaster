#!/usr/bin/env bash
# Build target/dist/DiscMaster-windows-x64-setup.exe and .zip in Git Bash. Both contain everything.
# Usage: build_windows.sh TOOLS_DIR   (filled by fetch_ffmpeg.sh and fetch_paranoia.sh)
# Needs: Inno Setup 6, in its default folder or with $ISCC pointing to ISCC.exe.
set -euo pipefail
tools=$(realpath "$1")
cd "$(dirname "$0")/.."
iscc=${ISCC:-"/c/Program Files (x86)/Inno Setup 6/ISCC.exe"}
cargo build --release --locked -p discmaster -p discmaster-gui
release=${CARGO_TARGET_DIR:-target}/release

app=target/dist/DiscMaster
rm -rf "$app"
mkdir -p "$app/THIRD_PARTY"
# Named one by one, so a missing file stops the build.
cp "$release"/{discmaster,discmaster-gui}.exe LICENSE "$app/"
cp "$tools"/{ffmpeg,ffprobe,cd-paranoia}.exe "$app/"
cp "$tools"/{libcdio_cdda-2,libcdio_paranoia-2,libcdio-21,libiconv-2,libwinpthread-1}.dll "$app/"
cp packaging/THIRD_PARTY/* "$tools"/THIRD_PARTY/* "$app/THIRD_PARTY/"

# The virtual test drive must never reach users.
if grep -qa DISCMASTER_FAKE_DRIVE "$app"/discmaster*.exe; then echo "built with the fake-drive feature" >&2; exit 1; fi

# Every program must start with nothing but Windows on PATH.
for args in "discmaster --version" "ffmpeg -version" "ffprobe -version" "cd-paranoia --version"; do
  read -r exe flag <<<"$args"
  PATH="$(cygpath -u "$SYSTEMROOT")/System32" "$app/$exe.exe" "$flag" >/dev/null 2>&1 || { echo "$exe does not start" >&2; exit 1; }
done

version=$("$app/discmaster.exe" --version | tr -d '\r' | cut -d' ' -f2)
MSYS_NO_PATHCONV=1 "$iscc" /Qp "/DVersion=$version" packaging/discmaster.iss &
rm -f target/dist/DiscMaster-windows-x64.zip
"$SYSTEMROOT/System32/tar.exe" -a -cf target/dist/DiscMaster-windows-x64.zip -C target/dist DiscMaster
wait $!
