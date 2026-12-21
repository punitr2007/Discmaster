#!/usr/bin/env bash
set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_DIR="$HOME/.local/share/applications"
DESKTOP_OUT="$APP_DIR/discmaster.desktop"

EXEC_PATH="${1:-$SCRIPT_DIR/run.sh}"
ICON_PATH="${2:-$SCRIPT_DIR/../assets/discmaster.png}"

mkdir -p "$APP_DIR"

cat << EOF > "$DESKTOP_OUT"
[Desktop Entry]
Name=DiscMaster
GenericName=Optical Disc Studio & Ripper
Comment=Extract, convert, stitch, and rip CD/VCD/DVD optical media
Exec=$EXEC_PATH
Icon=$ICON_PATH
Terminal=false
Type=Application
Categories=AudioVideo;Audio;Video;AudioVideoEditing;DiscBurning;
StartupNotify=true
Keywords=cd;dvd;vcd;rip;audio;video;disc;burn;transcode;
EOF

chmod +x "$SCRIPT_DIR/run.sh" 2>/dev/null || true
echo "Installed desktop launcher to: $DESKTOP_OUT"
