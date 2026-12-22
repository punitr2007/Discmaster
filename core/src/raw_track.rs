//! A disc track as a stream of raw sectors that survives damage. Shared by every drive reader.

use std::io::{self, Read};

pub enum Fail {
    /// These sectors cannot be read; others may be fine.
    Sectors,
    /// The disc or drive is gone.
    Drive(io::Error),
}

/// Win32 errors that mean the disc or drive is gone: NOT_READY, DEV_NOT_EXIST, NO_SUCH_DEVICE,
/// FILE_INVALID (other disc), MEDIA_CHANGED, NO_MEDIA_IN_DRIVE, DEVICE_NOT_CONNECTED.
const GONE: [i32; 7] = [21, 55, 433, 1006, 1110, 1112, 1167];
/// Linux errors that mean the same: ENXIO, ENODEV, ENOMEDIUM.
const GONE_LINUX: [i32; 3] = [6, 19, 123];

impl From<io::Error> for Fail {
    fn from(e: io::Error) -> Self {
        let code = e.raw_os_error();
        let gone = (cfg!(any(windows, feature = "fake-drive")) && code.is_some_and(|c| GONE.contains(&c)))
            || (cfg!(target_os = "linux") && code.is_some_and(|c| GONE_LINUX.contains(&c)));
        if gone { Fail::Drive(e) } else { Fail::Sectors }
    }
}

/// Fills the buffer with (first sector, sector count).
pub type ReadSectors = Box<dyn FnMut(u32, u32, &mut [u8]) -> Result<(), Fail>>;

/// A track as a stream of raw sectors. Unreadable sectors come out as zeros and are counted.
pub struct RawTrack {
    read: ReadSectors,
    lba: u32,
    end: u32,
    /// Read one sector at a time up to here, to lose only the bad ones.
    careful_until: u32,
    /// Sectors per command.
    chunk: u32,
    /// Bytes per sector: 2352 raw, 2048 for data discs.
    sector: usize,
    buf: Vec<u8>,
    pos: usize,
    pub bad: u32,
}

impl RawTrack {
    pub fn new(start: u32, end: u32, chunk: u32, sector: usize, read: ReadSectors) -> Self {
        Self { read, lba: start, end, careful_until: 0, chunk, sector, buf: Vec::new(), pos: 0, bad: 0 }
    }

    pub fn sectors(&self) -> u64 {
        u64::from(self.end - self.lba)
    }

    fn fill(&mut self) -> io::Result<()> {
        let n = if self.lba < self.careful_until { 1 } else { self.chunk.min(self.end - self.lba) };
        self.pos = 0;
        self.buf.resize(n as usize * self.sector, 0);
        match (self.read)(self.lba, n, &mut self.buf) {
            Ok(()) => {}
            Err(_) if n > 1 => {
                self.careful_until = self.lba + n;
                return self.fill();
            }
            Err(Fail::Sectors) => {
                self.buf.fill(0);
                self.bad += 1;
            }
            Err(Fail::Drive(e)) => {
                self.buf.clear();
                return Err(e);
            }
        }
        self.lba += n;
        Ok(())
    }
}

impl Read for RawTrack {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos == self.buf.len() {
            if self.lba >= self.end {
                return Ok(0);
            }
            self.fill()?;
        }
        let n = (&self.buf[self.pos..]).read(out)?;
        self.pos += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sector::SECTOR_SIZE;

    #[test]
    fn loses_only_the_bad_sectors() {
        // Sectors 110 and 140 are damaged; any read touching them fails.
        let mut t = RawTrack::new(
            100,
            200,
            26,
            SECTOR_SIZE,
            Box::new(|lba, n, out| {
                if (lba..lba + n).any(|s| s == 110 || s == 140) {
                    return Err(Fail::Sectors);
                }
                for (i, s) in out.chunks_mut(SECTOR_SIZE).enumerate() {
                    s.fill((lba + i as u32) as u8);
                }
                Ok(())
            }),
        );
        let mut all = Vec::new();
        t.read_to_end(&mut all).unwrap();
        assert_eq!((all.len(), t.bad), (100 * SECTOR_SIZE, 2));
        for (i, s) in all.chunks(SECTOR_SIZE).enumerate() {
            let want = if i == 10 || i == 40 { 0 } else { 100 + i as u8 };
            assert!(s.iter().all(|b| *b == want), "sector {i}");
        }
    }

    /// The fake drive reports a pulled disc the Windows way, so Linux's codes need their own check.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_no_disc_errors_stop_the_read() {
        for gone in [6, 19, 123] {
            assert!(matches!(Fail::from(io::Error::from_raw_os_error(gone)), Fail::Drive(_)), "errno {gone}");
        }
        assert!(matches!(Fail::from(io::Error::from_raw_os_error(5)), Fail::Sectors), "EIO is a bad sector");
    }

    #[test]
    fn removed_disc_is_an_error_not_a_short_file() {
        let mut t = RawTrack::new(
            0,
            100,
            26,
            SECTOR_SIZE,
            Box::new(|lba, _, _| if lba < 50 { Ok(()) } else { Err(Fail::Drive(io::Error::other("gone"))) }),
        );
        assert!(t.read_to_end(&mut Vec::new()).is_err());
    }
}
