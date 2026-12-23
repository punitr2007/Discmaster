//! A picture of the disc: where data sits, which tracks are where, and which parts read slowly
//! or not at all. Distance from the centre is accurate; the angle is only approximate, because
//! the exact spiral differs a little from disc to disc.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::error::IoAt;
use crate::job::Job;
use crate::raw_track::Fail;
use crate::{Error, Result, data};

/// An 80-minute CD and single- and dual-layer DVDs, in sectors.
const CD_SECTORS: u32 = 360_000;
const DVD_SECTORS: u32 = 2_295_104;
const DVD_DL_SECTORS: u32 = 4_173_824;
/// Discs hold data from about 24-25 mm out to 58 mm from the centre.
pub const OUTER_MM: f32 = 58.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Media {
    Cd,
    Dvd,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub name: String,
    pub start: u32,
    pub end: u32,
}

/// Where things are on a disc.
#[derive(Debug, Clone, PartialEq)]
pub struct DiscMap {
    pub media: Media,
    /// Sectors holding data.
    pub used: u32,
    /// Sectors a standard disc of this kind holds, used or not.
    pub capacity: u32,
    pub regions: Vec<Region>,
}

impl DiscMap {
    pub fn inner_mm(&self) -> f32 {
        if self.media == Media::Cd { 25.0 } else { 24.0 }
    }

    /// The data spiral has a fixed track width, so each sector adds the same area: r² grows linearly.
    fn area_per_sector(&self) -> f32 {
        #[allow(clippy::cast_precision_loss)]
        let n = self.capacity as f32;
        (OUTER_MM * OUTER_MM - self.inner_mm().powi(2)) / n
    }

    /// Distance of `sector` from the centre, in mm.
    pub fn radius_mm(&self, sector: u32) -> f32 {
        #[allow(clippy::cast_precision_loss)]
        let n = sector.min(self.capacity) as f32;
        (self.inner_mm().powi(2) + n * self.area_per_sector()).sqrt()
    }

    /// The sector at distance `mm` from the centre.
    pub fn sector_at(&self, mm: f32) -> u32 {
        let n = ((mm * mm - self.inner_mm().powi(2)) / self.area_per_sector()).max(0.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        (n as u32).min(self.capacity)
    }

    /// Laps of the spiral from the start of the data to `sector`, given the track pitch.
    pub fn laps(&self, sector: u32) -> f32 {
        let pitch_mm = if self.media == Media::Cd { 0.0016 } else { 0.00074 };
        (self.radius_mm(sector) - self.inner_mm()) / pitch_mm
    }

    /// Approximate position around the disc, in radians.
    pub fn angle(&self, sector: u32) -> f32 {
        self.laps(sector).fract() * std::f32::consts::TAU
    }

    pub fn region_at(&self, sector: u32) -> Option<usize> {
        self.regions.iter().position(|r| (r.start..r.end).contains(&sector))
    }
}

/// One track from the disc's table of contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TocTrack {
    pub number: u8,
    pub start: u32,
    pub audio: bool,
}

/// All tracks and the lead-out sector (where the data ends).
fn toc(device: &str) -> Result<(Vec<TocTrack>, u32)> {
    #[cfg(not(windows))]
    return crate::raw_cd::full_toc(device);
    #[cfg(windows)]
    return crate::cdda::windows::full_toc(device);
}

/// Read where the tracks and data are. Quick: it only reads the table of contents.
pub fn layout(device: &str) -> Result<DiscMap> {
    // Drives report the end as minutes:seconds:frames, which stops at 255:59:74. Larger DVDs need the real size.
    const MSF_MAX: u32 = (255 * 60 + 59) * 75 + 74 - 150;
    let (regions, used) = match toc(device).ok().filter(|(t, end)| !t.is_empty() && *end < MSF_MAX) {
        Some((tracks, lead_out)) => {
            let ends = tracks.iter().skip(1).map(|t| t.start).chain([lead_out]);
            let regions = tracks
                .iter()
                .zip(ends)
                .map(|(t, end)| Region {
                    name: format!("Track {} ({})", t.number, if t.audio { "audio" } else { "data" }),
                    start: t.start,
                    end,
                })
                .collect();
            (regions, lead_out)
        }
        None => {
            let bytes = data::size(device).ok_or_else(|| Error::Parse("No readable disc in the drive.".into()))?;
            let used = u32::try_from(bytes / data::SECTOR as u64).unwrap_or(u32::MAX);
            (vec![Region { name: "Data".into(), start: 0, end: used }], used)
        }
    };
    let media = if used > 405_000 { Media::Dvd } else { Media::Cd };
    let capacity = match media {
        Media::Cd => used.max(CD_SECTORS),
        // shortcut: dual-layer DVDs are drawn as one layer; draw both layers if that matters
        Media::Dvd if used > DVD_SECTORS => used.max(DVD_DL_SECTORS),
        Media::Dvd => DVD_SECTORS,
    };
    Ok(DiscMap { media, used, capacity, regions })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Health {
    Unread,
    Good,
    /// Readable, but the drive needed far longer than usual: the first sign of wear.
    Slow,
    Unreadable,
}

/// Scan results, shared with the window while the scan runs: one entry per `cell` sectors.
pub struct Scan {
    pub cell: u32,
    pub cells: Mutex<Vec<Health>>,
}

impl Scan {
    pub fn new(map: &DiscMap) -> Arc<Self> {
        let cell = (map.used / 20_000).max(16);
        Arc::new(Self { cell, cells: Mutex::new(vec![Health::Unread; map.used.div_ceil(cell) as usize]) })
    }

    /// (good, slow, unreadable) cells so far.
    pub fn counts(&self) -> (usize, usize, usize) {
        let cells = self.cells.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let n = |h| cells.iter().filter(|c| **c == h).count();
        (n(Health::Good), n(Health::Slow), n(Health::Unreadable))
    }
}

use crate::raw_track::ReadSectors as Reader;

/// How to read every sector: raw for CDs on Linux (any track type) and Video CDs on Windows, plain data reads otherwise.
pub(crate) fn reader(device: &str, map: &DiscMap) -> Result<(usize, u32, Reader)> {
    let path = Path::new(device);
    let audio = map.regions.iter().any(|r| r.name.contains("audio"));
    #[cfg(not(windows))]
    if map.media == Media::Cd && (audio || map.regions.len() > 1) {
        return Ok((crate::sector::SECTOR_SIZE, 26, crate::raw_cd::raw_reader(device).at(path)?));
    }
    #[cfg(windows)]
    if map.media == Media::Cd && !audio && map.regions.len() > 1 {
        return Ok((crate::sector::SECTOR_SIZE, 20, crate::cdda::windows::xa_reader(device)?));
    }
    if audio || map.regions.len() > 1 {
        return Err(Error::Parse("On Windows this works with data discs and Video CDs only.".into()));
    }
    let src = data::open_uncached(device).at(path)?;
    let mut aligned = vec![0u8; 32 * data::SECTOR + 4096];
    let read = move |lba: u32, n: u32, out: &mut [u8]| {
        // Uncached reads need a 4096-aligned buffer, so read there and copy out.
        let at = aligned.as_ptr().align_offset(4096);
        let buf = &mut aligned[at..at + out.len()];
        src.read_at(buf, u64::from(lba) * data::SECTOR as u64).map_err(Fail::from)?;
        debug_assert_eq!(n as usize * data::SECTOR, out.len());
        out.copy_from_slice(buf);
        Ok(())
    };
    Ok((data::SECTOR, 32, Box::new(read)))
}

/// Read the whole disc, timing every part. Results fill `scan` as they come.
pub fn scan(device: &str, map: &DiscMap, scan: &Scan, job: &Job) -> Result<()> {
    let (sector_bytes, max_read, mut read) = reader(device, map)?;
    let mut buf = vec![0u8; max_read as usize * sector_bytes];
    let mut recent: Vec<f64> = Vec::new(); // seconds per sector of recent good cells
    let total = scan.cells.lock().map_or(0, |c| c.len());
    let t0 = Instant::now();
    for i in 0..total {
        job.check()?;
        let start = i as u32 * scan.cell;
        let end = (start + scan.cell).min(map.used);
        let (mut lba, mut health, t) = (start, Health::Good, Instant::now());
        while lba < end {
            let n = (end - lba).min(max_read);
            match read(lba, n, &mut buf[..n as usize * sector_bytes]) {
                Ok(()) => {}
                Err(Fail::Sectors) => health = Health::Unreadable,
                Err(Fail::Drive(e)) => return Err(e).at(Path::new(device)),
            }
            lba += n;
        }
        let per_sector = t.elapsed().as_secs_f64() / f64::from(end - start);
        if health == Health::Good {
            let mut sorted = recent.clone();
            sorted.sort_by(f64::total_cmp);
            let median = sorted.get(sorted.len() / 2).copied();
            // Slow: far slower than the drive's recent pace, and noticeably slow in absolute terms.
            if recent.len() >= 8 && median.is_some_and(|m| per_sector > 4.0 * m) && t.elapsed().as_secs_f64() > 0.05 {
                health = Health::Slow;
            } else {
                recent.push(per_sector);
                if recent.len() > 64 {
                    recent.remove(0);
                }
            }
        }
        if let Ok(mut cells) = scan.cells.lock() {
            cells[i] = health;
        }
        #[allow(clippy::cast_precision_loss)]
        job.percent_since(i as f64 * 100.0 / total as f64, t0);
    }
    let (good, slow, bad) = scan.counts();
    #[allow(clippy::cast_precision_loss)]
    let pct = |n: usize| n as f64 * 100.0 / total.max(1) as f64;
    job.log(format!("Health: {:.1}% read without trouble, {:.1}% slow, {:.1}% unreadable", pct(good), pct(slow), pct(bad)));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_matches_a_real_disc() {
        let cd = DiscMap { media: Media::Cd, used: 0, capacity: CD_SECTORS, regions: vec![] };
        assert!((cd.radius_mm(0) - 25.0).abs() < 1e-3);
        assert!((cd.radius_mm(CD_SECTORS) - OUTER_MM).abs() < 1e-3);
        // Half the data fills much less than half the radius: area, not radius, grows linearly.
        assert!(cd.radius_mm(CD_SECTORS / 2) > 43.0 && cd.radius_mm(CD_SECTORS / 2) < 46.0);
        for s in [0, 1000, 180_000, 359_999] {
            assert!(cd.sector_at(cd.radius_mm(s)).abs_diff(s) <= 2, "sector {s}");
        }
        assert!((0.0..std::f32::consts::TAU).contains(&cd.angle(123_456)));
    }
}
