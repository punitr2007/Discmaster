//! Best-effort CD-DA reader using IOCTL_CDROM_RAW_READ. No paranoia-style jitter correction:
//! a sector that still fails after 3 tries is written as silence and logged.

use std::fs::File;
use std::io::{self, BufWriter, Read, Write};
use std::path::Path;
use std::time::Instant;

use super::{CdTrack, SECTOR_BYTES};
use crate::error::IoAt;
use crate::job::Job;
use crate::raw_track::{Fail, RawTrack};
use crate::{Error, Result, wav};

pub const IOCTL_CDROM_READ_TOC: u32 = 0x0002_4000;
pub const IOCTL_CDROM_RAW_READ: u32 = 0x0002_403E;
pub const TRACK_MODE_CDDA: u32 = 2;
/// CD-ROM XA Mode 2 sectors, as on a Video CD.
pub const TRACK_MODE_XA_FORM2: u32 = 1;
/// 20 × 2352 B stays under the 64 KiB transfer limit of many drivers.
const CHUNK: u32 = 20;

/// DeviceIoControl on an optical drive.
pub trait Port {
    fn ioctl(&self, code: u32, input: &[u8], out: &mut [u8]) -> io::Result<usize>;
}

#[cfg(windows)]
impl Port for crate::win::Device {
    fn ioctl(&self, code: u32, input: &[u8], out: &mut [u8]) -> io::Result<usize> {
        crate::win::Device::ioctl(self, code, input, out)
    }
}

fn open(device: &str) -> Result<Box<dyn Port>> {
    #[cfg(feature = "fake-drive")]
    if let Some(fake) = crate::fake_drive::FakeDrive::open(device) {
        return Ok(Box::new(fake.at(Path::new(device))?));
    }
    #[cfg(windows)]
    return Ok(Box::new(crate::win::Device::open(device).at(Path::new(device))?));
    #[cfg(not(windows))]
    Err(Error::Parse(format!("{device} is not a fake drive.")))
}

/// All tracks and the lead-out sector.
pub(crate) fn full_toc(device: &str) -> Result<(Vec<crate::map::TocTrack>, u32)> {
    // CDROM_TOC: Length[2], FirstTrack, LastTrack, then 100 × TRACK_DATA (8 bytes each).
    let mut toc = [0u8; 4 + 100 * 8];
    open(device)?.ioctl(IOCTL_CDROM_READ_TOC, &[], &mut toc).at(Path::new(device))?;
    let (first, last) = (toc[2], toc[3]);
    if first == 0 || last < first || last > 99 {
        return Ok((Vec::new(), 0));
    }
    let entry = |i: usize| &toc[4 + i * 8..12 + i * 8];
    // TRACK_DATA.Address is MSF [0, M, S, F] including the 2-second (150-frame) lead-in.
    let lba = |e: &[u8]| ((u32::from(e[5]) * 60 + u32::from(e[6])) * 75 + u32::from(e[7])).saturating_sub(150);
    let count = usize::from(last - first) + 1;
    let tracks = (0..count)
        .map(|i| crate::map::TocTrack { number: entry(i)[2], start: lba(entry(i)), audio: entry(i)[1] & 0x04 == 0 })
        .collect();
    Ok((tracks, lba(entry(count)))) // entry(count) is the lead-out
}

pub fn read_toc(device: &str) -> Result<Vec<CdTrack>> {
    let (tracks, lead_out) = full_toc(device)?;
    let ends: Vec<u32> = tracks.iter().skip(1).map(|t| t.start).chain([lead_out]).collect();
    Ok(tracks
        .iter()
        .zip(ends)
        .filter(|(t, _)| t.audio)
        .map(|(t, end)| CdTrack { number: u32::from(t.number), start_lba: t.start, sectors: end.saturating_sub(t.start) })
        .collect())
}

fn read_raw(dev: &dyn Port, mode: u32, lba: u32, count: u32, out: &mut [u8]) -> Result<(), Fail> {
    // RAW_READ_INFO from ntddcdrm.h: LARGE_INTEGER DiskOffset, ULONG SectorCount, TRACK_MODE_TYPE TrackMode.
    // Quirk: DiskOffset is LBA × 2048 (cooked sector size) even though raw reads return 2352-byte sectors.
    let mut info = [0u8; 16];
    info[..8].copy_from_slice(&(i64::from(lba) * 2048).to_le_bytes());
    info[8..12].copy_from_slice(&count.to_le_bytes());
    info[12..].copy_from_slice(&mode.to_le_bytes());
    let tries = if count == 1 { 3 } else { 1 }; // a failed chunk is read again sector by sector
    for _ in 0..tries {
        match dev.ioctl(IOCTL_CDROM_RAW_READ, &info, out) {
            Ok(n) if n == out.len() => return Ok(()),
            Ok(_) => {}
            Err(e) => {
                if let gone @ Fail::Drive(_) = e.into() {
                    return Err(gone);
                }
            }
        }
    }
    Err(Fail::Sectors)
}

/// Raw 2352-byte reads of a Video CD's tracks, which plain 2048-byte reads refuse.
#[cfg(windows)]
pub(crate) fn xa_reader(device: &str) -> Result<crate::raw_track::ReadSectors> {
    let dev = open(device)?;
    Ok(Box::new(move |lba, n, out| read_raw(&*dev, TRACK_MODE_XA_FORM2, lba, n, out)))
}

pub fn rip_track(device: &str, t: &CdTrack, wav_path: &Path, job: &Job) -> Result<()> {
    if t.sectors == 0 {
        return Err(Error::Parse(format!("Track {} has no sectors.", t.number)));
    }
    let dev = open(device)?;
    let read = move |lba, n, out: &mut [u8]| read_raw(&*dev, TRACK_MODE_CDDA, lba, n, out);
    let mut track = RawTrack::new(t.start_lba, t.start_lba + t.sectors, CHUNK, SECTOR_BYTES as usize, Box::new(read));
    let mut out = BufWriter::with_capacity(1 << 20, File::create(wav_path).at(wav_path)?);
    let sectors = track.sectors();
    out.write_all(&wav::cd_header(sectors * SECTOR_BYTES)?).at(wav_path)?;

    let t0 = Instant::now();
    let mut sector = [0u8; SECTOR_BYTES as usize];
    for i in 0..sectors {
        job.check()?;
        track.read_exact(&mut sector).at(Path::new(device))?;
        out.write_all(&sector).at(wav_path)?;
        if i % 512 == 0 {
            #[allow(clippy::cast_precision_loss)] // percent only
            job.percent_since(i as f64 * 100.0 / sectors as f64, t0);
        }
    }
    out.flush().at(wav_path)?;
    if track.bad > 0 {
        job.log(format!("[WARNING] Track {}: {} unreadable sectors became silence (1/75 s each)", t.number, track.bad));
    }
    job.percent(100.0, None);
    Ok(())
}
