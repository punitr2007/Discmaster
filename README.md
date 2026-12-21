# DiscMaster

Rip and recover Video CDs, DVDs and Audio CDs on Windows and Linux. Everything it needs is included.

![DiscMaster icon](assets/discmaster.png)

## Install

Download from [Releases](https://github.com/punitr2007/Discmaster/releases):

- **Windows:** unzip `DiscMaster-windows-x64.zip` and open `discmaster-gui.exe`.
- **Linux:** make `DiscMaster-x86_64.AppImage` executable and open it.

  ```bash
  chmod +x DiscMaster-x86_64.AppImage && ./DiscMaster-x86_64.AppImage
  ```

Press **Add to app menu** in the window to get a menu entry (Start menu on Windows). If you move the program later, press it again.

## Use

1. Insert a disc, or open a file (`.cue`, `.bin`, `.toc`, `.dat`, `.vob` or a video).
2. Choose a format and a folder.
3. Press **Rip disc**.

| You have | You get |
|---|---|
| Video CD | One MP4 per track, with stutter and sync problems repaired |
| DVD | One MP4 of the main movie |
| Audio CD | MP3, FLAC, WAV or AAC, one file per track |
| BIN/CUE or TOC image | One file per track: WAV audio, MPEG video |
| Raw Video CD image, or a broken video | One repaired video |

If a track cannot be read, DiscMaster skips it, saves the rest and tells you.

**Advanced tools** has image splitting, TOC to CUE, video joining, audio extraction, a file inspector and the full log.

### Limits

- Copy-protected (CSS) DVDs are detected but cannot be ripped.
- On Windows, Audio CDs are read without the error correction that Linux gets from cdparanoia. Unreadable parts become silence and are listed in the log.
- DiscMaster does not burn discs.
- On Linux with Wayland, use **Open file** instead of drag and drop.

## Command line

`discmaster` does the same jobs. On Linux, pass the arguments to the AppImage itself.

```bash
discmaster drives
discmaster rip /dev/sr0 -o ~/Videos/wedding            # finds the disc type itself
discmaster rip D: --type cd --format flac -o Music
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

## Build from source

Needs a current stable Rust. To run it you also need `ffmpeg` and `ffprobe`, plus `cdparanoia` on Linux.

```bash
cargo run -p discmaster-gui
cargo test --workspace
```

On Windows, install [Rust](https://rustup.rs) (it offers the Visual Studio C++ tools it needs), then in Git Bash:

```bash
cargo build --release
packaging/fetch_ffmpeg.sh win64 target/release   # puts ffmpeg next to the program
target/release/discmaster-gui.exe
```

| Folder | Contents |
|---|---|
| `core/` | Disc formats, ffmpeg runner, drives, ripping |
| `cli/` | The `discmaster` command |
| `gui/` | The desktop app |
| `packaging/` | AppImage build, FFmpeg download, third-party licences |
| `legacy/` | The original Python version |

To build the AppImage: `packaging/fetch_ffmpeg.sh linux64 target/ffmpeg && packaging/build_appimage.sh target/ffmpeg`
(needs `cdparanoia` and [appimagetool](https://github.com/AppImage/appimagetool)).

## License

Apache-2.0. Release packages include FFmpeg and cdparanoia, which are separate GPL programs; see [packaging/THIRD_PARTY](packaging/THIRD_PARTY/README.md).
