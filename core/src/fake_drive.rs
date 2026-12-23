//! A pretend optical drive, so ripping can be tested without hardware. Only built with the
//! `fake-drive` feature, which `cargo test` turns on and release builds do not.
//!
//! The "disc" is a folder:
//! - `disc.cue` + `disc.bin`: the raw sectors (one BIN, 2352 bytes per sector). Leave out for a DVD.
//! - `files/`: what the operating system shows when the disc is mounted.
//! - `not-mounted`: if this file exists, the disc must be mounted first.
//!   Mounting also makes every folder under `files/` readable, as `dmode=0555` does for a real disc.
//! - `ejected`: if this file exists, the tray is open and there is no disc.
//! - `disc.iso`: a data disc instead (2048-byte sectors); faults then count in those sectors.
//! - `faults`: one problem per line: `bad SECTOR`, `flaky SECTOR TIMES`, `slow SECTOR MILLISECONDS`
//!   or `removed-at SECTOR`; `toc-end SECTOR` gives a data disc a table of contents ending there.
//!
//! The device name is `fake:FOLDER`. The fake answers at the lowest level (SCSI commands on Linux,
//! DeviceIoControl for Windows), so all code above that is the real code. It behaves as those
//! interfaces are documented; only a real drive can prove that a real drive agrees.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

use crate::cdda::windows as win_cd;
use crate::drives::Drive;
use crate::ffmpeg::Tool;
use crate::sector::{CD_SYNC, SECTOR_SIZE, XA_PAYLOAD};
use crate::{cue, ffmpeg};

const PREFIX: &str = "fake:";
/// Folder of a fake disc to show in the drive list.
const ENV: &str = "DISCMASTER_FAKE_DRIVE";

pub struct FakeDrive {
    /// (is audio, first sector); track numbers count from 1.
    tracks: Vec<(bool, u32)>,
    bin: Vec<u8>,
    bad: HashSet<u32>,
    flaky: RefCell<HashMap<u32, u32>>,
    slow: HashMap<u32, u64>,
    removed_at: u32,
    toc_end: Option<u32>,
}

enum Problem {
    Unreadable,
    Removed,
    WrongRequest,
}

pub fn is_fake(device: &str) -> bool {
    device.starts_with(PREFIX)
}

/// The drive holding the fake disc in `dir`, as [`crate::drives::list`] reports it.
pub fn drive(dir: &Path) -> Drive {
    let files = dir.join("files");
    let ejected = dir.join("ejected").exists();
    let mount = (files.is_dir() && !dir.join("not-mounted").exists() && !ejected).then_some(files);
    let label = dir.file_name().map(|n| n.to_string_lossy().into_owned());
    let blocks = if ejected { 0 } else { std::fs::metadata(dir.join("disc.bin")).map_or(1, |m| m.len() / 512) };
    Drive {
        device: format!("{PREFIX}{}", dir.display()),
        name: "Fake drive".into(),
        label: label.filter(|_| mount.is_some()),
        mount,
        blocks,
    }
}

pub(crate) fn from_env() -> Option<Drive> {
    std::env::var_os(ENV).map(|d| drive(Path::new(&d)))
}

#[cfg(not(windows))]
pub(crate) fn mount(device: &str) -> Option<io::Result<()>> {
    let dir = Path::new(device.strip_prefix(PREFIX)?);
    let files = dir.join("files");
    if !files.is_dir() {
        return Some(Err(io::Error::other("no file system on this disc")));
    }
    let result = match std::fs::remove_file(dir.join("not-mounted")) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => readable_dirs(&files),
    };
    Some(result)
}

pub(crate) fn eject(device: &str) -> Option<io::Result<()>> {
    let dir = Path::new(device.strip_prefix(PREFIX)?);
    Some(std::fs::write(dir.join("ejected"), ""))
}

#[cfg(not(windows))]
pub(crate) fn remount(device: &str) -> Option<io::Result<PathBuf>> {
    let result = mount(device)?.and_then(|()| {
        let dir = Path::new(device.strip_prefix(PREFIX).unwrap_or_default());
        drive(dir).mount.ok_or_else(|| io::Error::other("not mounted"))
    });
    Some(result)
}

#[cfg(not(windows))]
fn readable_dirs(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555))?;
    }
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            readable_dirs(&path)?;
        }
    }
    Ok(())
}

/// The `faults` file.
#[derive(Default)]
struct Faults {
    bad: HashSet<u32>,
    /// Sector → how many more reads fail.
    flaky: HashMap<u32, u32>,
    /// Sector → milliseconds a read touching it takes.
    slow: HashMap<u32, u64>,
    removed_at: u32,
    /// A data disc whose table of contents claims to end here.
    toc_end: Option<u32>,
}

impl Faults {
    /// Wait as a worn spot would make the drive wait.
    fn delay(&self, sectors: std::ops::Range<u32>) {
        let ms = sectors.filter_map(|s| self.slow.get(&s)).max().copied().unwrap_or(0);
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

fn faults(dir: &Path) -> io::Result<Faults> {
    let (mut bad, mut flaky, mut slow, mut removed_at) = (HashSet::new(), HashMap::new(), HashMap::new(), u32::MAX);
    let mut toc_end = None;
    for line in std::fs::read_to_string(dir.join("faults")).unwrap_or_default().lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        let num =
            |i: usize| words.get(i).and_then(|w| w.parse().ok()).ok_or_else(|| io::Error::other(format!("bad fault: {line}")));
        match words.first() {
            Some(&"bad") => drop(bad.insert(num(1)?)),
            Some(&"flaky") => drop(flaky.insert(num(1)?, num(2)?)),
            Some(&"removed-at") => removed_at = num(1)?,
            Some(&"toc-end") => toc_end = Some(num(1)?),
            Some(&"slow") => drop(slow.insert(num(1)?, u64::from(num(2)?))),
            None => {}
            Some(_) => return Err(io::Error::other(format!("unknown fault: {line}"))),
        }
    }
    Ok(Faults { bad, flaky, slow, removed_at, toc_end })
}

/// A data disc: `disc.iso` holds its 2048-byte sectors, and faults count in those sectors.
pub(crate) struct FakeData {
    iso: Vec<u8>,
    faults: Faults,
}

pub(crate) fn open_data(device: &str) -> Option<io::Result<FakeData>> {
    let dir = Path::new(device.strip_prefix(PREFIX)?);
    let load = || {
        if dir.join("ejected").exists() {
            return Err(io::Error::other("no disc in the drive"));
        }
        let faults = faults(dir)?;
        // A disc without `disc.iso` (an Audio CD) opens like a real one but has no data sectors to read.
        let iso = std::fs::read(dir.join("disc.iso"))
            .or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(Vec::new()) } else { Err(e) })?;
        Ok(FakeData { iso, faults })
    };
    Some(load())
}

impl crate::data::Source for FakeData {
    fn size(&self) -> io::Result<u64> {
        Ok(self.iso.len() as u64)
    }

    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        let s = crate::data::SECTOR as u64;
        let sectors = (offset / s) as u32..((offset + buf.len() as u64).div_ceil(s)) as u32;
        self.faults.delay(sectors.clone());
        if sectors.end > self.faults.removed_at {
            return Err(io::Error::from_raw_os_error(21)); // NOT_READY, as on Windows
        }
        if sectors.clone().any(|n| self.faults.bad.contains(&n)) {
            return Err(io::Error::from_raw_os_error(5)); // EIO / ACCESS_DENIED: a plain read error
        }
        let start = usize::try_from(offset).map_err(io::Error::other)?;
        let part = self.iso.get(start..start + buf.len()).ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
        buf.copy_from_slice(part);
        Ok(())
    }
}

/// A data disc holding `iso` (whole 2048-byte sectors), mounted with one file on it.
pub fn data_disc(dir: &Path, iso: &[u8]) -> io::Result<()> {
    assert_eq!(iso.len() % crate::data::SECTOR, 0, "an ISO is whole sectors");
    std::fs::create_dir_all(dir.join("files"))?;
    std::fs::write(dir.join("files/setup.exe"), b"MZ")?;
    std::fs::write(dir.join("disc.iso"), iso)
}

impl FakeDrive {
    /// `None` when `device` is a real drive.
    pub(crate) fn open(device: &str) -> Option<io::Result<Self>> {
        device.strip_prefix(PREFIX).map(|dir| Self::load(Path::new(dir)))
    }

    fn load(dir: &Path) -> io::Result<Self> {
        if dir.join("ejected").exists() {
            return Err(io::Error::other("no disc in the drive"));
        }
        let f = faults(dir)?;
        let (tracks, bin) = if f.toc_end.is_some() {
            (vec![(false, 0)], Vec::new())
        } else {
            let sheet = std::fs::read_to_string(dir.join("disc.cue"))?;
            let tracks = cue::parse(&sheet).map_err(io::Error::other)?;
            let tracks = tracks.iter().map(|t| (t.kind == "AUDIO", t.index01 as u32)).collect();
            (tracks, std::fs::read(dir.join("disc.bin"))?)
        };
        Ok(Self {
            tracks,
            bin,
            bad: f.bad,
            flaky: RefCell::new(f.flaky),
            slow: f.slow,
            removed_at: f.removed_at,
            toc_end: f.toc_end,
        })
    }

    fn end(&self) -> u32 {
        self.toc_end.unwrap_or((self.bin.len() / SECTOR_SIZE) as u32)
    }

    fn read(&self, lba: u32, count: u32, out: &mut [u8]) -> Result<(), Problem> {
        let range = lba..lba.saturating_add(count);
        if range.end > self.removed_at {
            return Err(Problem::Removed);
        }
        if count == 0 || range.end > self.end() || out.len() != count as usize * SECTOR_SIZE || out.len() > 65536 {
            return Err(Problem::WrongRequest);
        }
        std::thread::sleep(std::time::Duration::from_millis(
            range.clone().filter_map(|s| self.slow.get(&s)).max().copied().unwrap_or(0),
        ));
        for lba in range {
            if self.bad.contains(&lba) {
                return Err(Problem::Unreadable);
            }
            if let Some(left) = self.flaky.borrow_mut().get_mut(&lba).filter(|n| **n > 0) {
                *left -= 1;
                return Err(Problem::Unreadable);
            }
        }
        out.copy_from_slice(&self.bin[lba as usize * SECTOR_SIZE..][..out.len()]);
        Ok(())
    }
}

/// Answers like cdrom.sys on Windows.
impl win_cd::Port for FakeDrive {
    fn ioctl(&self, code: u32, input: &[u8], out: &mut [u8]) -> io::Result<usize> {
        let win32 = |code| Err(io::Error::from_raw_os_error(code));
        match code {
            win_cd::IOCTL_CDROM_READ_TOC => {
                let mut toc = vec![0, 0, 1, self.tracks.len() as u8];
                let lead_out = (0xAA, false, self.end());
                let tracks = self.tracks.iter().enumerate().map(|(i, t)| (i as u8 + 1, !t.0, t.1));
                for (number, data, lba) in tracks.chain([lead_out]) {
                    let f = lba + 150;
                    let msf = [0, (f / 75 / 60) as u8, (f / 75 % 60) as u8, (f % 75) as u8];
                    toc.extend([0, 0x10 | if data { 4 } else { 0 }, number, 0]);
                    toc.extend(msf);
                }
                out[..toc.len()].copy_from_slice(&toc);
                Ok(toc.len())
            }
            win_cd::IOCTL_CDROM_RAW_READ if input.len() == 16 => {
                let offset = i64::from_le_bytes(input[..8].try_into().unwrap());
                let [count, mode] = [8, 12].map(|i| u32::from_le_bytes(input[i..i + 4].try_into().unwrap()));
                let lba = (offset / 2048) as u32;
                let audio = self.tracks.iter().rev().find(|t| t.1 <= lba).is_some_and(|t| t.0);
                // Like cdrom.sys: the requested mode must match the track, CD-DA for audio and XA for data.
                let xa = mode == win_cd::TRACK_MODE_XA_FORM2;
                if offset % 2048 != 0 || !(mode == win_cd::TRACK_MODE_CDDA && audio || xa && !audio) {
                    return win32(87); // ERROR_INVALID_PARAMETER
                }
                match self.read(lba, count, out) {
                    Ok(()) => Ok(out.len()),
                    Err(Problem::Unreadable) => win32(23), // ERROR_CRC
                    Err(Problem::Removed) => win32(21),    // ERROR_NOT_READY
                    Err(Problem::WrongRequest) => win32(87),
                }
            }
            _ => win32(1), // ERROR_INVALID_FUNCTION
        }
    }
}

/// Answers like the Linux cdrom driver and a SCSI drive.
#[cfg(not(windows))]
impl crate::raw_cd::Port for FakeDrive {
    fn track_range(&self) -> io::Result<[u8; 2]> {
        Ok([1, self.tracks.len() as u8])
    }

    fn track_start(&self, track: u8) -> io::Result<(u8, i32)> {
        if track == crate::raw_cd::LEAD_OUT {
            return Ok((0x10, self.end() as i32));
        }
        let (audio, lba) = self.tracks[usize::from(track) - 1];
        Ok((if audio { 0x01 } else { 0x41 }, lba as i32))
    }

    fn command(&self, cmd: &[u8; 12], out: &mut [u8]) -> io::Result<crate::raw_cd::Answer> {
        let lba = u32::from_be_bytes(cmd[2..6].try_into().unwrap());
        let count = u32::from_be_bytes([0, cmd[6], cmd[7], cmd[8]]);
        let result = if cmd[0] == 0xBE && cmd[9] == 0xF8 { self.read(lba, count, out) } else { Err(Problem::WrongRequest) };
        let mut answer = crate::raw_cd::Answer::default();
        if let Err(problem) = result {
            answer.status = 2; // CHECK CONDITION
            answer.sense[0] = 0x70;
            answer.sense[2] = match problem {
                Problem::Unreadable => 3,   // MEDIUM ERROR
                Problem::Removed => 2,      // NOT READY
                Problem::WrongRequest => 5, // ILLEGAL REQUEST
            };
        }
        Ok(answer)
    }
}

// ── Making fake discs ──────────────────────────────────────────────────

/// Write `disc.cue` and `disc.bin` from whole-sector tracks: (is audio, data).
fn write_disc(dir: &Path, tracks: &[(bool, Vec<u8>)]) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let (mut sheet, mut bin) = (String::from("FILE \"disc.bin\" BINARY\n"), Vec::new());
    for (i, (audio, data)) in tracks.iter().enumerate() {
        assert_eq!(data.len() % SECTOR_SIZE, 0, "track {} is not whole sectors", i + 1);
        let start = cue::frames_to_msf((bin.len() / SECTOR_SIZE) as u64);
        let kind = if *audio { "AUDIO" } else { "MODE2/2352" };
        sheet += &format!("  TRACK {:02} {kind}\n    INDEX 01 {start}\n", i + 1);
        bin.extend(data);
    }
    std::fs::write(dir.join("disc.cue"), sheet)?;
    std::fs::write(dir.join("disc.bin"), bin)
}

/// An Audio CD with these tracks (16-bit stereo 44.1 kHz PCM).
pub fn audio_cd(dir: &Path, tracks: &[Vec<u8>]) -> io::Result<()> {
    write_disc(dir, &tracks.iter().map(|t| (true, t.clone())).collect::<Vec<_>>())
}

/// Raw Mode 2 Form 2 sectors around a VCD-style MPEG stream.
pub fn xa_sectors(mpeg: &[u8]) -> Vec<u8> {
    let mut sectors = Vec::new();
    for pack in mpeg.chunks(XA_PAYLOAD) {
        let mut s = vec![0u8; SECTOR_SIZE];
        s[..12].copy_from_slice(&CD_SYNC);
        s[15] = 2;
        (s[18], s[22]) = (0x64, 0x64);
        s[24..24 + pack.len()].copy_from_slice(pack);
        sectors.extend(s);
    }
    sectors
}

/// A `.DAT` file as Windows shows it on a Video CD: a 44-byte RIFF/CDXA header, then raw sectors.
pub fn windows_dat(sectors: &[u8]) -> Vec<u8> {
    let mut riff = b"RIFF\0\0\0\0CDXAfmt \x10\0\0\0".to_vec();
    riff.resize(44, 0);
    riff.extend(sectors);
    riff
}

/// A Video CD with these MPEG tracks. Like the real thing, the `.DAT` files hold raw sectors
/// on Windows and cannot be read on Linux.
pub fn video_cd(dir: &Path, tracks: &[Vec<u8>]) -> io::Result<()> {
    let mut disc = vec![(false, vec![0u8; 16 * SECTOR_SIZE])]; // track 1: file system only
    let mpegav = dir.join("files/MPEGAV");
    std::fs::create_dir_all(&mpegav)?;
    for (i, mpeg) in tracks.iter().enumerate() {
        let sectors = xa_sectors(mpeg);
        let dat = mpegav.join(format!("AVSEQ{:02}.DAT", i + 1));
        std::fs::write(&dat, if cfg!(windows) { windows_dat(&sectors) } else { b"Input/output error".to_vec() })?;
        disc.push((false, sectors));
    }
    write_disc(dir, &disc)
}

/// Test pattern with a tone, encoded for a `ntsc-vcd` or `ntsc-dvd` disc.
/// `None` when ffmpeg is not installed, so tests can skip.
pub fn clip(target: &str, secs: u32) -> Option<Vec<u8>> {
    let ffmpeg = Tool::Ffmpeg.find().filter(|_| Tool::Ffprobe.find().is_some())?;
    let out = ffmpeg::command(ffmpeg)
        .args(["-nostdin", "-v", "error", "-f", "lavfi", "-i"])
        .arg(format!("testsrc=duration={secs}:size=352x240:rate=30000/1001"))
        .args(["-f", "lavfi", "-i"])
        .arg(format!("sine=duration={secs}:sample_rate=44100"))
        .args(["-target", target, "pipe:1"])
        .output()
        .expect("ffmpeg starts");
    assert!(out.status.success(), "could not make a test clip: {}", String::from_utf8_lossy(&out.stderr));
    Some(out.stdout)
}

/// A fresh, empty folder for one test.
pub fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dm-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("temp folder");
    d
}

/// A tiny ISO 9660 image: /SETUP/{BIG.CAB 9000 bytes, A.EXE 3000 bytes}, /README.TXT 100 bytes.
pub fn sample_iso(joliet_names: bool) -> Vec<u8> {
    let mut iso = vec![0u8; 30 * 2048];
    let rec = |name: &[u8], extent: u32, len: u32, is_dir: bool| -> Vec<u8> {
        let mut r = vec![0u8; 33 + name.len() + (1 - name.len() % 2)];
        r[0] = r.len() as u8;
        r[2..6].copy_from_slice(&extent.to_le_bytes());
        r[10..14].copy_from_slice(&len.to_le_bytes());
        r[25] = if is_dir { 2 } else { 0 };
        r[32] = name.len() as u8;
        r[33..33 + name.len()].copy_from_slice(name);
        r
    };
    let enc = |s: &str| -> Vec<u8> {
        if joliet_names { s.encode_utf16().flat_map(u16::to_be_bytes).collect() } else { format!("{s};1").into_bytes() }
    };
    let put = |iso: &mut Vec<u8>, lba: usize, records: Vec<Vec<u8>>| {
        let mut at = lba * 2048;
        for r in records {
            iso[at..at + r.len()].copy_from_slice(&r);
            at += r.len();
        }
    };
    put(
        &mut iso,
        20,
        vec![
            rec(&[0], 20, 2048, true),
            rec(&[1], 20, 2048, true),
            rec(&enc("SETUP"), 21, 2048, true),
            rec(&enc("README.TXT"), 25, 100, false),
        ],
    );
    put(
        &mut iso,
        21,
        vec![
            rec(&[0], 21, 2048, true),
            rec(&[1], 20, 2048, true),
            rec(&enc("A.EXE"), 26, 3000, false),
            rec(&enc("BIG.CAB"), 22, 4500, false),
            rec(&enc("BIG.CAB"), 24, 4500, false),
        ],
    );
    let (vd, kind) = (16 * 2048, if joliet_names { 2 } else { 1 });
    iso[vd] = kind;
    iso[vd + 1..vd + 6].copy_from_slice(b"CD001");
    if joliet_names {
        iso[vd + 88..vd + 91].copy_from_slice(&[0x25, 0x2F, 0x45]);
    }
    let root = rec(&[0], 20, 2048, true);
    iso[vd + 156..vd + 156 + root.len()].copy_from_slice(&root);
    iso[17 * 2048] = 255;
    iso[17 * 2048 + 1..17 * 2048 + 6].copy_from_slice(b"CD001");
    iso
}

/// A tiny UDF image with the same tree as [`sample_iso`], and a decoy ISO 9660 part holding only
/// README.TXT, as Windows setup discs have.
pub fn sample_udf_iso() -> Vec<u8> {
    let mut iso = sample_decoy();
    iso.resize(320 * 2048, 0);
    let put =
        |iso: &mut Vec<u8>, lba: usize, at: usize, bytes: &[u8]| iso[lba * 2048 + at..][..bytes.len()].copy_from_slice(bytes);
    let tag = |iso: &mut Vec<u8>, lba: usize, id: u16| put(iso, lba, 0, &id.to_le_bytes());
    // Anchor -> descriptor sequence at 257..260 -> partition starting at sector 300.
    tag(&mut iso, 256, 2);
    put(&mut iso, 256, 16, &(3 * 2048u32).to_le_bytes());
    put(&mut iso, 256, 20, &257u32.to_le_bytes());
    tag(&mut iso, 257, 5);
    put(&mut iso, 257, 188, &300u32.to_le_bytes());
    tag(&mut iso, 258, 6);
    put(&mut iso, 258, 252, &0u32.to_le_bytes()); // File Set Descriptor at partition block 0
    tag(&mut iso, 259, 8);
    tag(&mut iso, 300, 256);
    put(&mut iso, 300, 404, &1u32.to_le_bytes()); // root directory entry at block 1
    // Entries: (block, is folder, size, contents block); 266 = extended entry.
    let entry = |iso: &mut Vec<u8>, lbn: usize, extended: bool, dir: bool, size: u64, data_lbn: u32| {
        let lba = 300 + lbn;
        tag(iso, lba, if extended { 266 } else { 261 });
        put(iso, lba, 27, &[if dir { 4 } else { 5 }]);
        put(iso, lba, 56, &size.to_le_bytes());
        let base = if extended { 208 } else { 168 };
        put(iso, lba, base + 4, &8u32.to_le_bytes()); // one short allocation descriptor
        put(iso, lba, base + 8, &u32::try_from(size).unwrap().to_le_bytes());
        put(iso, lba, base + 12, &data_lbn.to_le_bytes());
    };
    let fids = |names: &[(&str, u32, bool)]| -> Vec<u8> {
        let mut out = Vec::new();
        let mut parent = vec![0u8; 40];
        parent[..2].copy_from_slice(&257u16.to_le_bytes());
        parent[18] = 0x0A; // parent, folder
        out.extend(parent);
        for (name, lbn, dir) in names {
            let mut f = vec![0u8; (38 + 1 + name.len()).div_ceil(4) * 4];
            f[..2].copy_from_slice(&257u16.to_le_bytes());
            f[18] = if *dir { 2 } else { 0 };
            f[19] = u8::try_from(1 + name.len()).unwrap();
            f[24..28].copy_from_slice(&lbn.to_le_bytes());
            f[38] = 8;
            f[39..39 + name.len()].copy_from_slice(name.as_bytes());
            out.extend(f);
        }
        out
    };
    let root = fids(&[("SETUP", 3, true), ("README.TXT", 5, false)]);
    // COPY.EXE shares A.EXE's entry, as identical files do on Windows media.
    let setup = fids(&[("BIG.CAB", 6, false), ("A.EXE", 7, false), ("COPY.EXE", 7, false)]);
    entry(&mut iso, 1, false, true, root.len() as u64, 2);
    put(&mut iso, 302, 0, &root);
    entry(&mut iso, 3, true, true, setup.len() as u64, 4);
    put(&mut iso, 304, 0, &setup);
    entry(&mut iso, 5, false, false, 100, 10);
    entry(&mut iso, 6, true, false, 9000, 11);
    entry(&mut iso, 7, false, false, 3000, 16);
    iso
}

/// ISO 9660 part of a Windows-style disc: only README.TXT.
fn sample_decoy() -> Vec<u8> {
    let mut iso = sample_iso(false);
    // Point the root at the SETUP folder's sector and rewrite it as a one-file folder.
    let at = 21 * 2048;
    iso[at..at + 2048].fill(0);
    let mut r = vec![0u8; 34 + 12];
    r[0] = 46;
    r[10..14].copy_from_slice(&100u32.to_le_bytes());
    r[32] = 12;
    r[33..45].copy_from_slice(b"README.TXT;1");
    iso[at..at + 46].copy_from_slice(&r);
    let root = 16 * 2048 + 156;
    iso[root + 2..root + 6].copy_from_slice(&21u32.to_le_bytes());
    iso
}
