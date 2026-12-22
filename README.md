# DiscMaster

Rip and recover Video CDs, DVDs and Audio CDs on Windows and Linux. Everything it needs is included.

![DiscMaster icon](assets/discmaster.png)

Looking for the original Python version (releases 2.0.x)? It is on the [`python-legacy`](https://github.com/punitr2007/Discmaster/tree/python-legacy) branch.

## Install

Download from [Releases](https://github.com/punitr2007/Discmaster/releases):

- **Windows:** run `DiscMaster-windows-x64-setup.exe`. It needs no internet or administrator rights. Or unzip `DiscMaster-windows-x64.zip` and open `discmaster-gui.exe`.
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
- On Windows, if a drive does not work with cd-paranoia, Audio CDs are read without error correction. Unreadable parts become silence and are listed in the log.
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

Needs a current stable Rust. To run it you also need `ffmpeg` and `ffprobe`, plus `cdparanoia` for Audio CDs (optional on Windows).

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

`cargo test` uses a fake drive with fake discs, including scratched and removed ones. To try the app by hand with one:

```bash
cargo run -p discmaster-core --features fake-drive --example fake-disc -- vcd target/fake-vcd   # or audio, dvd
DISCMASTER_FAKE_DRIVE=target/fake-vcd cargo run -p discmaster-gui --features fake-drive
```

To fake damage, add a `faults` file to that folder with lines such as `bad 60`, `flaky 60 2` or `removed-at 500` (sector numbers).
Your own disc image works too: put it in a folder as `disc.cue` and `disc.bin`. Release builds do not contain the fake drive.

The fake drive follows the documented behaviour of Linux and Windows, so still test on a real drive before a release.

| Folder | Contents |
|---|---|
| `core/` | Disc formats, ffmpeg runner, drives, ripping |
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

## License

Apache-2.0. Release packages include FFmpeg and cdparanoia, which are separate GPL programs; see [packaging/THIRD_PARTY](packaging/THIRD_PARTY/README.md).
