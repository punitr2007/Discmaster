//! Raw 2352-byte CD-ROM XA sectors (Video CD): strip the sector wrapper, keep the MPEG payload.
//!
//! `Sync 12 | Header 4 | Subheader 8 | User data 2324 | EDC 4` (Mode 2 Form 2).

use std::fs::File;
use std::io::{BufReader, BufWriter, ErrorKind, Read, Write};
use std::path::Path;
use std::time::Instant;

use crate::error::IoAt;
use crate::job::{Cleanup, Job, refuse_overwrite};
use crate::Result;

pub const SECTOR_SIZE: usize = 2352;
pub const XA_PAYLOAD: usize = 2324;
pub const CD_SYNC: [u8; 12] = [0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0];
pub const MPEG_PACK: [u8; 4] = [0, 0, 1, 0xBA];

const SECTOR_U64: u64 = SECTOR_SIZE as u64;

/// The MPEG payload of a Form-2 sector that starts with a pack header, else `None`.
pub fn mpeg_payload(sector: &[u8; SECTOR_SIZE]) -> Option<&[u8]> {
    let payload = &sector[24..24 + XA_PAYLOAD];
    (sector[18] & 0x20 != 0 && payload.starts_with(&MPEG_PACK)).then_some(payload)
}

/// Raw XA image: sector-aligned size and starts with the CD sync pattern.
pub fn is_xa_image(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else { return false };
    if meta.len() % SECTOR_U64 != 0 {
        return false;
    }
    let mut head = [0u8; 12];
    File::open(path).and_then(|mut f| f.read_exact(&mut head)).is_ok() && head == CD_SYNC
}

/// Where raw XA sectors start in `path`: 0 for a plain image, 44 for a `.DAT` that Windows copied
/// from a Video CD (it adds a RIFF/CDXA header). `None` if the file holds no raw sectors.
pub fn xa_offset(path: &Path) -> Option<u64> {
    if is_xa_image(path) {
        return Some(0);
    }
    let mut h = [0u8; 56];
    File::open(path).and_then(|mut f| f.read_exact(&mut h)).ok()?;
    (h.starts_with(b"RIFF") && &h[8..12] == b"CDXA" && h[44..] == CD_SYNC).then_some(44)
}

/// Copy the MPEG payloads of up to `max_sectors` sectors from `r` to `w`.
/// A trailing partial sector is ignored. Returns the number of sectors written.
pub fn extract_mpeg<R: Read, W: Write>(r: &mut R, w: &mut W, max_sectors: u64, job: &Job) -> Result<u64> {
    let mut buf = [0u8; SECTOR_SIZE];
    let mut written = 0;
    let t0 = Instant::now();
    for idx in 0..max_sectors {
        match r.read_exact(&mut buf) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e.into()),
        }
        if let Some(p) = mpeg_payload(&buf) {
            w.write_all(p)?;
            written += 1;
        }
        job.check()?; // every sector: a damaged disc can take seconds for each
        if idx % 512 == 0 {
            #[allow(clippy::cast_precision_loss)] // percent only
            job.percent_since(idx as f64 * 100.0 / max_sectors as f64, t0);
        }
    }
    Ok(written)
}

/// Mode A step 1: write the MPEG stream inside a raw XA image to `dst`.
/// `dst` is removed again on error or cancel.
pub fn extract_xa_file(src: &Path, dst: &Path, job: &Job) -> Result<u64> {
    refuse_overwrite(dst, &[src])?;
    let total = std::fs::metadata(src).at(src)?.len() / SECTOR_U64;
    let mut input = BufReader::with_capacity(1 << 20, File::open(src).at(src)?);
    let mut guard = Cleanup::new();
    guard.add(dst);
    let mut out = BufWriter::with_capacity(1 << 20, File::create(dst).at(dst)?);

    let t0 = Instant::now();
    let written = extract_mpeg(&mut input, &mut out, total, job)?;
    out.flush().at(dst)?;
    guard.keep();

    #[allow(clippy::cast_precision_loss)] // display only
    let mb = (written * XA_PAYLOAD as u64) as f64 / 1_048_576.0;
    job.log(format!(
        "Done in {:.1}s -> {written} sectors ({mb:.1} MB)",
        t0.elapsed().as_secs_f64()
    ));
    job.percent(100.0, None);
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job::test_job;

    fn sector(submode: u8, mpeg: bool) -> [u8; SECTOR_SIZE] {
        let mut s = [7u8; SECTOR_SIZE];
        s[..12].copy_from_slice(&CD_SYNC);
        s[18] = submode;
        if mpeg {
            s[24..28].copy_from_slice(&MPEG_PACK);
        }
        s
    }

    #[test]
    fn keeps_only_form2_mpeg_and_ignores_partial_tail() {
        let mut img = Vec::new();
        for (sub, mpeg) in [(0x62, true), (0x08, true), (0x22, false), (0x62, true)] {
            img.extend_from_slice(&sector(sub, mpeg));
        }
        img.extend_from_slice(&[0u8; 100]);
        let (job, _rx) = test_job();
        let mut out = Vec::new();
        let n = extract_mpeg(&mut img.as_slice(), &mut out, 10, &job).unwrap();
        assert_eq!(n, 2);
        assert_eq!(out.len(), 2 * XA_PAYLOAD);
        assert!(out.starts_with(&MPEG_PACK));
    }

    #[test]
    fn respects_max_sectors() {
        let img: Vec<u8> = (0..3).flat_map(|_| sector(0x62, true)).collect();
        let (job, _rx) = test_job();
        let mut out = Vec::new();
        assert_eq!(extract_mpeg(&mut img.as_slice(), &mut out, 2, &job).unwrap(), 2);
    }
}
