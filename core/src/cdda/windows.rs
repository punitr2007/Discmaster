//! Best-effort CD-DA reader using IOCTL_CDROM_RAW_READ. No paranoia-style jitter correction:
//! a chunk that still fails after 3 tries is written as silence and logged.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use super::{CdTrack, SECTOR_BYTES};
use crate::error::IoAt;
use crate::job::Job;
use crate::win::Device;
use crate::{Error, Result, wav};

const IOCTL_CDROM_READ_TOC: u32 = 0x0002_4000;
const IOCTL_CDROM_RAW_READ: u32 = 0x0002_403E;
const TRACK_MODE_CDDA: u32 = 2;
/// 20 × 2352 B stays under the 64 KiB transfer limit of many drivers.
const CHUNK: u32 = 20;

/// `RAW_READ_INFO` from ntddcdrm.h.
#[repr(C)]
struct RawReadInfo {
    disk_offset: i64,
    sector_count: u32,
    track_mode: u32,
}

fn open(device: &str) -> Result<Device> {
    Device::open(device).at(Path::new(device))
}

pub fn read_toc(device: &str) -> Result<Vec<CdTrack>> {
    // CDROM_TOC: Length[2], FirstTrack, LastTrack, then 100 × TRACK_DATA (8 bytes each).
    let mut toc = [0u8; 4 + 100 * 8];
    open(device)?.ioctl::<()>(IOCTL_CDROM_READ_TOC, None, &mut toc).at(Path::new(device))?;
    let (first, last) = (toc[2], toc[3]);
    if first == 0 || last < first {
        return Ok(Vec::new());
    }
    let entry = |i: usize| &toc[4 + i * 8..12 + i * 8];
    // TRACK_DATA.Address is MSF [0, M, S, F] including the 2-second (150-frame) lead-in.
    let lba = |e: &[u8]| ((u32::from(e[5]) * 60 + u32::from(e[6])) * 75 + u32::from(e[7])).saturating_sub(150);
    let count = usize::from(last - first) + 1;
    Ok((0..count)
        .filter(|&i| entry(i)[1] & 0x04 == 0) // Control bit 2 set = data track
        .map(|i| {
            let (start, next) = (lba(entry(i)), lba(entry(i + 1))); // entry(count) is the lead-out
            CdTrack { number: u32::from(entry(i)[2]), start_lba: start, sectors: next.saturating_sub(start) }
        })
        .collect())
}

pub fn rip_track(device: &str, t: &CdTrack, wav_path: &Path, job: &Job) -> Result<()> {
    if t.sectors == 0 {
        return Err(Error::Parse(format!("Track {} has no sectors.", t.number)));
    }
    let dev = open(device)?;
    let mut out = BufWriter::with_capacity(1 << 20, File::create(wav_path).at(wav_path)?);
    out.write_all(&wav::cd_header(u64::from(t.sectors) * SECTOR_BYTES)?).at(wav_path)?;

    let mut buf = vec![0u8; (CHUNK as usize) * SECTOR_BYTES as usize];
    let end = t.start_lba + t.sectors;
    let mut lba = t.start_lba;
    while lba < end {
        job.check()?;
        let n = (end - lba).min(CHUNK);
        let bytes = n as usize * SECTOR_BYTES as usize;
        // Quirk: DiskOffset is LBA × 2048 (cooked sector size) even though CDDA returns 2352-byte sectors.
        let info = RawReadInfo { disk_offset: i64::from(lba) * 2048, sector_count: n, track_mode: TRACK_MODE_CDDA };
        let ok = (0..3).any(|_| dev.ioctl(IOCTL_CDROM_RAW_READ, Some(&info), &mut buf[..bytes]).is_ok_and(|r| r == bytes));
        if !ok {
            buf[..bytes].fill(0);
            job.log(format!("[WARNING] Unreadable sectors {lba}..{}: written as silence", lba + n));
        }
        out.write_all(&buf[..bytes]).at(wav_path)?;
        lba += n;
        #[allow(clippy::cast_precision_loss)]
        job.percent((lba - t.start_lba) as f32 * 100.0 / t.sectors.max(1) as f32, None);
    }
    out.flush().at(wav_path)?;
    Ok(())
}
