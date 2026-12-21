#!/usr/bin/env python3
"""Generate synthetic disc images and the golden outputs the Rust port must match.

Single-FILE outputs come from the legacy Python engine (the reference behaviour).
The multi-FILE case is unsupported by legacy, so its expected output is built by hand here.

Run from anywhere:  python3 tests/fixtures/gen.py
"""
import os
import shutil
import struct
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "..", "legacy"))
import discmaster_engine as eng  # noqa: E402

SECTOR = 2352
SYNC = b"\x00" + b"\xff" * 10 + b"\x00"


def pattern(seed: int, n: int) -> bytes:
    # Deterministic filler that never starts with an MPEG pack code.
    return bytes(((seed * 31 + i * 7) % 251) | 0x02 for i in range(n))


def xa_sector(lba: int, submode: int, mpeg: bool) -> bytes:
    header = bytes([0, 2, lba % 75, 2])  # MSF-ish + mode 2
    sub = bytes([1, 0, submode, 0]) * 2
    body = (b"\x00\x00\x01\xba" + pattern(lba, 2320)) if mpeg else pattern(lba, 2324)
    sec = SYNC + header + sub + body + pattern(lba + 99, 4)
    assert len(sec) == SECTOR
    return sec


def form1(lba):  return xa_sector(lba, 0x08, False)
def form2_mpeg(lba):  return xa_sector(lba, 0x62, True)
def form2_other(lba):  return xa_sector(lba, 0x22, False)
def audio(lba):  return pattern(lba + 500, SECTOR)


def write(path, data, mode="wb"):
    with open(path, mode) as f:
        f.write(data)


def main():
    out = HERE
    golden = os.path.join(out, "golden")
    shutil.rmtree(golden, ignore_errors=True)
    os.makedirs(golden)

    # ── image.bin: T1 MODE2 [0,4) form1, T2 MODE2 [4,18) mixed, T3 AUDIO pregap 16, index01 18, end 26
    secs = [form1(i) for i in range(4)]
    kinds = [form2_mpeg, form2_mpeg, form2_other, form1, form2_mpeg, form2_mpeg, form2_mpeg,
             form2_other, form2_mpeg, form1, form2_mpeg, form2_mpeg]
    secs += [k(4 + j) for j, k in enumerate(kinds)]
    secs += [audio(16 + j) for j in range(10)]
    write(os.path.join(out, "image.bin"), b"".join(secs) + pattern(7, 1000))  # trailing partial sector

    write(os.path.join(out, "image.cue"),
          'FILE "image.bin" BINARY\r\n'
          '  TRACK 01 MODE2/2352\r\n    INDEX 01 00:00:00\r\n'
          '  TRACK 02 MODE2/2352\r\n    INDEX 01 00:00:04\r\n'
          '  TRACK 03 AUDIO\r\n    INDEX 00 00:00:16\r\n    INDEX 01 00:00:18\r\n', "w")

    eng.split_bin_cue(os.path.join(out, "image.cue"), os.path.join(golden, "split"), convert_to_mpg=True)

    # ── Brasero TOC (one with #offset, one without, one audio)
    write(os.path.join(out, "image.toc"),
          'CD_ROM_XA\n\n'
          '// Track 1\nTRACK MODE2_RAW\nNO COPY\nDATAFILE "image.bin" 00:00:04 // length in bytes: 9408\n\n'
          '// Track 2\nTRACK MODE2_RAW\nNO COPY\nDATAFILE "image.bin" #9408 00:00:14 // length in bytes: 32928\n\n'
          '// Track 3\nTRACK AUDIO\nNO COPY\nDATAFILE "image.bin" #37632 00:00:10 // length in bytes: 23520\n', "w")
    eng.convert_toc_to_cue(os.path.join(out, "image.toc"), os.path.join(golden, "image.cue"))

    # ── raw XA image for Mode A
    xa = [k(j) for j, k in enumerate([form2_mpeg, form1, form2_mpeg, form2_other, form2_mpeg] * 4)]
    write(os.path.join(out, "xa.bin"), b"".join(xa) + pattern(3, 500))
    eng.extract_xa_to_file(os.path.join(out, "xa.bin"), os.path.join(golden, "xa.mpg"))

    # ── multi-FILE CUE (Redump style); expected output built by hand
    multi = os.path.join(out, "multi")
    shutil.rmtree(multi, ignore_errors=True)
    os.makedirs(multi)
    t1 = [form2_mpeg(0), form1(1), form2_mpeg(2), form2_other(3), form2_mpeg(4)]
    t2 = [audio(100 + j) for j in range(6)]
    write(os.path.join(multi, "Track 01.bin"), b"".join(t1))
    write(os.path.join(multi, "Track 02.bin"), b"".join(t2))
    write(os.path.join(multi, "multi.cue"),
          'FILE "Track 01.bin" BINARY\n  TRACK 01 MODE2/2352\n    INDEX 01 00:00:00\n'
          'FILE "Track 02.bin" BINARY\n  TRACK 02 AUDIO\n    INDEX 00 00:00:00\n    INDEX 01 00:00:02\n', "w")
    mg = os.path.join(golden, "multi")
    os.makedirs(mg)
    write(os.path.join(mg, "track_01.mpg"),
          b"".join(s[24:24 + 2324] for s in t1 if s[18] & 0x20 and s[24:28] == b"\x00\x00\x01\xba"))
    pcm = b"".join(t2[2:])
    write(os.path.join(mg, "track_02.wav"), eng.make_wav_header(len(pcm)) + pcm)

    print("fixtures written to", out)


if __name__ == "__main__":
    main()
