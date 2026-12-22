<div align="center">

<img src="assets/discmaster.png" width="96" alt="DiscMaster icon">

# DiscMaster

**Rescue old Video CDs, DVDs and Audio CDs, even scratched ones, on Windows and Linux.**

[![Build](https://github.com/punitr2007/Discmaster/actions/workflows/release.yml/badge.svg)](https://github.com/punitr2007/Discmaster/actions/workflows/release.yml)
[![Release](https://img.shields.io/github/v/release/punitr2007/Discmaster)](https://github.com/punitr2007/Discmaster/releases/latest)
![Windows | Linux](https://img.shields.io/badge/platform-Windows%20%7C%20Linux-blue)
[![License](https://img.shields.io/badge/license-Apache--2.0-green)](LICENSE)

[**Download**](https://github.com/punitr2007/Discmaster/releases/latest) · [What it does](#what-it-does) · [Why it is different](#why-it-is-different) · [Command line](#command-line) · [Build from source](#build-from-source)

<img src="assets/screenshot.png" alt="DiscMaster: an Audio CD ready to rip as FLAC, and a Video CD with a Hindi name ready to rip as MP4">

</div>

Wedding videos, family events and old albums sit on discs that are slowly fading, in formats today's computers no longer open.
DiscMaster turns them into files that play anywhere: insert the disc, pick a format, press **Rip disc**.

## Install

Download the [latest release](https://github.com/punitr2007/Discmaster/releases/latest). Everything it needs is inside, so there is nothing else to install.

- **Windows:** run `DiscMaster-windows-x64-setup.exe`. It works offline and needs no administrator rights. Prefer no installer? Unzip `DiscMaster-windows-x64.zip` and open `discmaster-gui.exe`.
- **Linux:** make the AppImage executable and open it.

  ```bash
  chmod +x DiscMaster-x86_64.AppImage && ./DiscMaster-x86_64.AppImage
  ```

Press **Add to app menu** in the window to get a menu entry (Start menu on Windows). If you move the program later, press it again.

The program is not code-signed yet, so Windows SmartScreen may warn you. Choose **More info → Run anyway**.

## What it does

| You have | You get |
|---|---|
| Video CD | One MP4 per track, with stutter and sync problems repaired |
| DVD | One MP4 of the main movie |
| Audio CD | MP3, FLAC, WAV or AAC, one file per track |
| Data disc: software, Windows setup, backups | An exact ISO image that PowerISO, Windows, virtual machines and burning tools can open |
| BIN/CUE or TOC disc image | One file per track: WAV audio, MPEG video |
| Raw Video CD image, or a `.DAT` copied from a disc | One repaired video |
| A video that stutters or drifts out of sync | A repaired copy |

**Advanced tools** in the window also split images, convert TOC to CUE, join videos, extract audio, inspect files, time how fast your drive reads a disc, draw a map of the disc showing where data sits and which parts are worn or unreadable, show what takes up space on a disc or ISO as a sunburst, and show the full log.

## Why it is different

**It reads discs other tools give up on.**
- On Linux, the system refuses to copy Video CD tracks (`Input/output error`). DiscMaster reads them straight from the drive instead.
- Audio CDs go through cd-paranoia's error correction on both Windows and Linux. If a drive does not support it, DiscMaster reads the disc directly and tells you.

**A scratch costs seconds, not the whole disc.**
- Only the unreadable sectors are skipped. The log says how many, and roughly how much audio or video that is.
- If one track cannot be read at all, the other tracks are still saved.
- If a DVD stops being readable partway, you keep what was read, and the log says where it stops.
- A data disc's ISO is a sector-by-sector copy, so setup discs stay bootable. Unreadable sectors are saved as zeros and counted in the log; a disc pulled out mid-copy is reported as an error, never saved as a broken ISO.

**It repairs what old discs get wrong.**
- Video CD timestamps that make modern players stutter or freeze are rebuilt.
- A damaged picture header no longer pushes sound and picture minutes apart.
- NTSC and PAL discs keep their own picture size.

**It never costs you a file.**
- It never overwrites the disc image or video you started from.
- Every rip gets its own new folder, so a second disc never replaces the first.
- Cancel at any moment: unfinished files are removed.
- If converting a ripped track fails, the audio is kept as WAV instead of lost.

**It is honest about limits.**
- Copy-protected (CSS) DVDs are detected and refused with a clear message, not a cryptic error.
- Folder and disc names in any language work, for example Hindi.

## Limits

- Copy-protected (CSS) DVDs cannot be ripped.
- Copy-protected game discs (SafeDisc, SecuROM and similar) save as ISOs, but their protection checks fail.
- On CDs that mix music and data, the ISO holds the data part only.
- Without cd-paranoia support in the drive, Audio CDs are read without error correction. Unreadable parts become silence and are listed in the log.
- DiscMaster does not burn discs.
- On Linux with Wayland, use **Open file** instead of drag and drop.

## Command line

`discmaster` does the same jobs, for scripts and batch work. On Linux, pass the arguments to the AppImage itself.

```bash
discmaster drives
discmaster rip /dev/sr0 -o ~/Videos/wedding            # finds the disc type itself
discmaster rip D: --type cd --format flac -o Music
discmaster rip D: --type data -o Backups                # any disc, as an ISO image
discmaster speed D:                                    # how fast the drive reads this disc
discmaster map D: --scan                               # where data sits, and which parts are worn
discmaster files setup.iso                             # biggest folders and files, on a disc or in an ISO
discmaster eject D:
discmaster split album.cue -o tracks
discmaster xa track1.bin track2.bin -o movie.mp4
discmaster fix stutter.mpg -o fixed.mp4
discmaster stitch part1.mp4 part2.mp4 -o full.mp4
discmaster audio concert.mp4 -o concert.mp3
discmaster --json probe movie.mp4
discmaster install                                     # add to the app or Start menu
```

Progress goes to stderr and output paths to stdout. `--json` prints one event per line instead.
Existing output files are overwritten, but never the input. Ctrl+C stops cleanly and removes unfinished files.
Problems that do not stop a rip are printed as `[WARNING]` lines, and the exit code is still 0.

## Build from source

Written in Rust. It needs a current stable Rust, plus `ffmpeg` and `ffprobe` to run, and `cdparanoia` for Audio CDs (optional on Windows).

```bash
cargo run -p discmaster-gui
cargo test --workspace
```

On Windows, install [Rust](https://rustup.rs) (it offers the Visual Studio C++ tools it needs), then in Git Bash:

```bash
cargo build --release
packaging/fetch_ffmpeg.sh win64 target/release   # puts ffmpeg next to the program
packaging/fetch_paranoia.sh target/release       # the same for cd-paranoia
target/release/discmaster-gui.exe
```

### Testing without a drive

`cargo test` uses a fake drive with fake discs, including scratched and removed ones. It answers at the lowest level the app uses (SCSI commands on Linux, DeviceIoControl on Windows), so the real disc-reading code runs. To try the app by hand with one:

```bash
cargo run -p discmaster-core --features fake-drive --example fake-disc -- vcd target/fake-vcd   # or audio, dvd
DISCMASTER_FAKE_DRIVE=target/fake-vcd cargo run -p discmaster-gui --features fake-drive
```

To fake damage, add a `faults` file to that folder with lines such as `bad 60`, `flaky 60 2` or `removed-at 500` (sector numbers).
Your own disc image works too: put it in a folder as `disc.cue` and `disc.bin`. Release builds do not contain the fake drive.

The fake drive follows the documented behaviour of Linux and Windows, so still test on a real drive before a release.

### How each change is checked

Every pull request is built, linted and tested on both Windows and Linux, and `main` only accepts changes that pass.
On Windows, the check also mounts a test disc image as a real drive letter, rips it, then installs and uninstalls the app.
See [CONTRIBUTING.md](CONTRIBUTING.md).

| Folder | Contents |
|---|---|
| `core/` | Disc formats, drive access, ripping, the ffmpeg runner |
| `cli/` | The `discmaster` command |
| `gui/` | The desktop app |
| `packaging/` | AppImage and Windows installer builds, FFmpeg and cd-paranoia downloads, third-party licences |
| `legacy/` | The original Python version |

To build the Windows installer and zip, put both tools in one folder, then run the build in Git Bash (needs [Inno Setup](https://jrsoftware.org/isinfo.php)):

```bash
packaging/fetch_ffmpeg.sh win64 target/ffmpeg && packaging/fetch_paranoia.sh target/ffmpeg
packaging/build_windows.sh target/ffmpeg
```

The installer writes `install.log` to the program folder. If it fails, look for `Setup Log*.txt` in `%TEMP%`.

To build the AppImage: `packaging/fetch_ffmpeg.sh linux64 target/ffmpeg && packaging/build_appimage.sh target/ffmpeg`
(needs `cdparanoia` and [appimagetool](https://github.com/AppImage/appimagetool)).

## Earlier version

DiscMaster 2.0.x was a Python app. It is kept on the [`python-legacy`](https://github.com/punitr2007/Discmaster/tree/python-legacy) branch and in [`legacy/`](legacy/).

## License

Apache-2.0. Release packages include FFmpeg and cd-paranoia, which are separate GPL programs; see [packaging/THIRD_PARTY](packaging/THIRD_PARTY/README.md).
