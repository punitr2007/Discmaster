#!/usr/bin/env bash
# Build target/dist/DiscMaster-x86_64.AppImage.
# Usage: build_appimage.sh FFMPEG_DIR   (made by fetch_ffmpeg.sh)
# Needs: cdparanoia installed, and appimagetool on PATH or in $APPIMAGETOOL.
set -euo pipefail
ffmpeg_dir=$(realpath "$1")
cd "$(dirname "$0")/.."
cargo build --release --locked -p discmaster -p discmaster-gui
# The virtual test drive must never reach users.
if grep -qa DISCMASTER_FAKE_DRIVE target/release/discmaster target/release/discmaster-gui; then echo "built with the fake-drive feature" >&2; exit 1; fi

app=target/dist/DiscMaster.AppDir
rm -rf "$app"
mkdir -p "$app/usr/bin" "$app/usr/lib/discmaster" "$app/usr/share/licenses/discmaster"
install -m755 target/release/discmaster target/release/discmaster-gui "$ffmpeg_dir/ffmpeg" "$ffmpeg_dir/ffprobe" "$app/usr/bin/"
install -m755 packaging/cdparanoia-wrapper.sh "$app/usr/bin/cdparanoia"

cdp=$(command -v cdparanoia)
install -m755 "$cdp" "$app/usr/lib/discmaster/cdparanoia"
libs=$(ldd "$cdp" | awk '/libcdda/ {print $3}')
[ "$(wc -l <<<"$libs")" -eq 2 ] || { echo "expected 2 libcdda libraries, got: $libs" >&2; exit 1; }
xargs -d '\n' cp -L -t "$app/usr/lib/discmaster" <<<"$libs"

cp LICENSE packaging/THIRD_PARTY/* "$ffmpeg_dir"/THIRD_PARTY/* "$app/usr/share/licenses/discmaster/"
install -m755 packaging/AppRun "$app/AppRun"
cp packaging/discmaster.desktop assets/discmaster.png "$app/"
ln -s discmaster.png "$app/.DirIcon"

# extract-and-run: works without FUSE, as on CI machines
APPIMAGE_EXTRACT_AND_RUN=1 ARCH=x86_64 "${APPIMAGETOOL:-appimagetool}" "$app" target/dist/new.AppImage
# A rename also works while the old AppImage is running; overwriting it would fail.
mv -f target/dist/new.AppImage target/dist/DiscMaster-x86_64.AppImage
