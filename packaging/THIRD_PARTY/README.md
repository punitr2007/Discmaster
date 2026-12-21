# Third-party programs shipped with DiscMaster

DiscMaster itself is Apache-2.0. The release packages also contain the separate programs below.
DiscMaster only runs them as external processes.

| Program | Licence | Source code |
|---|---|---|
| FFmpeg, FFprobe | GPL-3.0-or-later (built with x264 and others) | See `ffmpeg-build.txt` for the exact version, build options and source link. Build scripts: https://github.com/BtbN/FFmpeg-Builds |
| cdparanoia (Linux only) | GPL-2.0-or-later, libraries LGPL-2.1-or-later | https://www.xiph.org/paranoia/ and https://packages.ubuntu.com/source/jammy/cdparanoia |
| cd-paranoia, libcdio (Windows only) | GPL-3.0-or-later | https://github.com/libcdio/libcdio-paranoia and https://github.com/libcdio/libcdio. Builds: https://github.com/msys2/MINGW-packages (versions in `cd-paranoia-build.txt`) |
| libiconv, winpthreads (Windows only) | LGPL-2.1-or-later; MIT and BSD-3-Clause | https://www.gnu.org/software/libiconv/ and https://www.mingw-w64.org |
| Noto Sans Devanagari (built into the app) | SIL Open Font License 1.1 | https://github.com/notofonts/devanagari |

Licence texts are in this folder.
