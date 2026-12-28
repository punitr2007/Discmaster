//! Data discs (software, installers, backups): save the whole disc as an exact ISO image,
//! which PowerISO, Windows, virtual machines and burning tools can open.

use std::fs::File;
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::error::IoAt;
use crate::job::{Cleanup, Job};
use crate::raw_track::{Fail, RawTrack};
use crate::{Error, Result};

/// Data sectors hold 2048 bytes; an ISO image is exactly these sectors in order.
pub const SECTOR: usize = 2048;
/// 32 sectors = 64 KiB per read.
const CHUNK: u32 = 32;

/// A data disc read as plain sectors.
pub(crate) trait Source {
    fn size(&self) -> io::Result<u64>;
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()>;
}

struct Drive {
    file: File,
    #[cfg(windows)]
    device: String,
}

impl Source for Drive {
    #[cfg(not(windows))]
    fn size(&self) -> io::Result<u64> {
        use std::io::{Seek, SeekFrom};
        (&self.file).seek(SeekFrom::End(0)) // a block device's metadata reports 0 bytes
    }

    #[cfg(windows)]
    fn size(&self) -> io::Result<u64> {
        crate::win::disc_length(&self.device)
    }

    #[cfg(not(windows))]
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        std::os::unix::fs::FileExt::read_exact_at(&self.file, buf, offset)
    }

    #[cfg(windows)]
    fn read_at(&self, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
        use std::os::windows::fs::FileExt;
        while !buf.is_empty() {
            match self.file.seek_read(buf, offset)? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                n => (buf, offset) = (&mut buf[n..], offset + n as u64),
            }
        }
        Ok(())
    }
}

fn open(device: &str) -> io::Result<Box<dyn Source>> {
    open_with(device, false)
}

/// `uncached`: every read comes from the disc, never from memory (O_DIRECT, FILE_FLAG_NO_BUFFERING).
/// Such reads need offsets, lengths and buffers aligned to 4096 bytes.
pub(crate) fn open_for_files(device: &str) -> io::Result<Box<dyn Source>> {
    open(device)
}

pub(crate) fn open_uncached(device: &str) -> io::Result<Box<dyn Source>> {
    open_with(device, true)
}

fn open_with(device: &str, uncached: bool) -> io::Result<Box<dyn Source>> {
    #[cfg(feature = "fake-drive")]
    if let Some(fake) = crate::fake_drive::open_data(device) {
        return Ok(Box::new(fake?));
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        if uncached {
            options.custom_flags(0x2000_0000); // FILE_FLAG_NO_BUFFERING
        }
        let file = options.open(format!(r"\\.\{}", device.trim_end_matches('\\')))?;
        // If refused, the disc still reads up to the end of its file system.
        let _ = crate::win::allow_whole_disc(&file);
        Ok(Box::new(Drive { file, device: device.into() }))
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // shortcut: O_DIRECT differs by CPU; these are Linux's x86 and ARM values, check others if added
        const O_DIRECT: i32 = if cfg!(target_arch = "aarch64") { 0o200000 } else { 0o40000 };
        if uncached {
            options.custom_flags(O_DIRECT);
        }
        Ok(Box::new(Drive { file: options.open(device)? }))
    }
}

/// Reading speed in one part of the disc.
#[derive(Debug, Clone, PartialEq)]
pub struct Speed {
    pub zone: &'static str,
    pub bytes_per_sec: f64,
    /// Multiple of the 1x speed of the disc type: 150 KiB/s for CDs, 1.385 MB/s for DVDs.
    pub times: f64,
}

/// Time reading about 32 MB at the inner edge, middle and outer edge of the disc in `device`,
/// after up to 5 seconds of untimed reading so the drive is at full speed.
/// Discs spin at a constant speed, so the outer edge reads fastest.
pub fn speed_test(device: &str, job: &Job) -> Result<Vec<Speed>> {
    let path = Path::new(device);
    let map = crate::map::layout(device)?;
    if map.used < 4096 {
        return Err(Error::Parse("This disc is too small to time.".into()));
    }
    // The disc map's reader: Video CD and audio tracks are read as raw sectors, which plain reads refuse.
    let (sector_bytes, per_read, mut read) = crate::map::reader(device, &map)?;
    let (unit, kind) = if map.media == crate::map::Media::Dvd { (1_385_000.0, "DVD") } else { (153_600.0, "CD") };
    // About 32 MB per zone. The last 1 MB is left out: burned discs can end in a few unreadable sectors.
    let span = (map.used / 4).min(16_384) / per_read * per_read;
    let last = (map.used - 512 - span) / per_read * per_read;
    let mut buf = vec![0u8; per_read as usize * sector_bytes];
    let mut read_at = |lba: u32| match read(lba, per_read, &mut buf) {
        Ok(()) => Ok(()),
        Err(Fail::Sectors) => Err(Error::Parse(
            "The drive cannot read part of this disc, so it cannot be timed. The disc map's health scan shows where.".into(),
        )),
        Err(Fail::Drive(e)) => Err(e).at(path),
    };

    // Drives start slowly and speed up only after a few seconds of steady reading.
    job.stage("Spinning up", 1, 4);
    let (t0, mut spun) = (Instant::now(), 0);
    while spun < span.min(last / 2) && t0.elapsed().as_secs() < 5 {
        job.check()?;
        read_at(spun)?;
        spun += per_read;
    }
    let zones = [("Inner edge", spun), ("Middle", last / 2 / per_read * per_read), ("Outer edge", last)];
    let mut results = Vec::new();
    for (i, (zone, first)) in zones.into_iter().enumerate() {
        job.stage(zone, i + 2, zones.len() + 1);
        read_at(first)?; // move the laser there before timing
        let t0 = Instant::now();
        for done in (per_read..=span).step_by(per_read as usize) {
            job.check()?;
            read_at(first + done)?;
            #[allow(clippy::cast_precision_loss)]
            job.percent(done as f32 * 100.0 / span as f32, None);
        }
        let sectors_per_sec = f64::from(span) / t0.elapsed().as_secs_f64().max(1e-6);
        #[allow(clippy::cast_precision_loss)]
        let rate = sectors_per_sec * sector_bytes as f64;
        // 1x is 75 sectors a second on CD whatever their size, so speed counts sectors.
        #[allow(clippy::cast_precision_loss)]
        let times = sectors_per_sec * SECTOR as f64 / unit;
        job.log(format!("{zone}: {times:.1}x {kind}, {:.2} MB/s", rate / 1e6));
        results.push(Speed { zone, bytes_per_sec: rate, times });
    }
    Ok(results)
}

/// What sectors 16 and 17 say about the disc.
struct Header {
    /// ISO 9660 volume label, when the disc has one.
    label: Option<String>,
    filesystem: bool,
    /// An El Torito boot record: the disc can start a computer, e.g. Windows setup.
    bootable: bool,
}

fn header(src: &dyn Source) -> io::Result<Header> {
    let mut s = vec![0u8; 2 * SECTOR];
    src.read_at(&mut s, 16 * SECTOR as u64)?;
    let iso = &s[1..6] == b"CD001";
    // UDF discs start their volume recognition sequence here too.
    let udf = [b"BEA01", b"NSR02", b"NSR03"].iter().any(|id| &s[1..6] == *id);
    let label = iso.then(|| String::from_utf8_lossy(&s[40..72]).trim().to_string()).filter(|l| !l.is_empty());
    let bootable = &s[SECTOR + 1..SECTOR + 6] == b"CD001" && s[SECTOR + 7..].starts_with(b"EL TORITO SPECIFICATION");
    Ok(Header { label, filesystem: iso || udf, bootable })
}

/// Size in bytes of the data disc in `device`, or `None` when it holds no ISO 9660 or UDF file system.
pub fn probe(device: &str) -> Option<u64> {
    let src = open(device).ok()?;
    header(&*src).ok().filter(|h| h.filesystem)?;
    src.size().ok()
}

/// Size in bytes of the disc in `device`, whatever it holds.
pub(crate) fn size(device: &str) -> Option<u64> {
    open(device).ok()?.size().ok().filter(|s| *s > 0)
}

/// A label that is safe as a file name on Windows and Linux.
fn file_name(label: &str) -> String {
    let clean: String = label.chars().map(|c| if c.is_control() || r#"\/:*?"<>|"#.contains(c) { '_' } else { c }).collect();
    match clean.trim().trim_end_matches('.') {
        "" => "Data disc".into(),
        c => c.into(),
    }
}

/// Copy the whole disc in `device` to `<label>.iso` in `out_dir`. Unreadable sectors become zeros
/// and are reported; a removed disc is an error and leaves no file behind.
pub fn dump(device: &str, out_dir: &Path, job: &Job) -> Result<Vec<PathBuf>> {
    let path = Path::new(device);
    let src = open(device).at(path)?;
    let head = header(&*src).at(path)?;
    let size = src.size().at(path)?;
    let sectors = u32::try_from(size / SECTOR as u64).map_err(|_| Error::Parse(format!("{device} is too large.")))?;
    let name = file_name(head.label.as_deref().unwrap_or(""));
    job.log(format!(
        "Data disc \"{name}\": {:.2} GB, {}",
        size as f64 / 1e9,
        if head.bootable { "bootable" } else { "not bootable" }
    ));

    std::fs::create_dir_all(out_dir).at(out_dir)?;
    let out = out_dir.join(format!("{name}.iso"));
    let part = out_dir.join(format!("{name}.iso.part"));
    let mut cleanup = Cleanup::new();
    cleanup.add(&part);

    let read = move |lba: u32, n: u32, buf: &mut [u8]| {
        debug_assert_eq!(buf.len(), n as usize * SECTOR);
        src.read_at(buf, u64::from(lba) * SECTOR as u64).map_err(Fail::from)
    };
    let mut disc = RawTrack::new(0, sectors, CHUNK, SECTOR, Box::new(read));
    let mut w = BufWriter::with_capacity(1 << 20, File::create(&part).at(&part)?);
    let (mut buf, mut done, t0) = (vec![0u8; CHUNK as usize * SECTOR], 0u64, Instant::now());
    loop {
        job.check()?; // a damaged disc can take seconds per sector
        let n = disc.read(&mut buf).at(path)?;
        if n == 0 {
            break;
        }
        w.write_all(&buf[..n]).at(&part)?;
        done += n as u64;
        #[allow(clippy::cast_precision_loss)] // percent only
        job.percent_since(done as f64 * 100.0 / size.max(1) as f64, t0);
    }
    w.flush().at(&part)?;
    drop(w);
    std::fs::rename(&part, &out).at(&out)?;
    if disc.bad > 0 {
        job.log(format!("[WARNING] {} unreadable sectors were saved as zeros. Files that use them will be damaged.", disc.bad));
    }
    job.log(format!("Saved {}", out.display()));
    Ok(vec![out])
}

#[cfg(test)]
mod tests {
    #[test]
    fn labels_become_safe_file_names() {
        assert_eq!(super::file_name("OFFICE14"), "OFFICE14");
        assert_eq!(super::file_name("A/B:C"), "A_B_C");
        assert_eq!(super::file_name("  "), "Data disc");
    }
}
