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
    #[cfg(feature = "fake-drive")]
    if let Some(fake) = crate::fake_drive::open_data(device) {
        return Ok(Box::new(fake?));
    }
    #[cfg(windows)]
    let drive = Drive { file: File::open(format!(r"\\.\{}", device.trim_end_matches('\\')))?, device: device.into() };
    #[cfg(not(windows))]
    let drive = Drive { file: File::open(device)? };
    Ok(Box::new(drive))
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
