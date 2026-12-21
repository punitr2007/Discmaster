//! Raw 2352-byte sector reads on Linux. The kernel refuses to read Video CD tracks through the
//! mounted file system ("Illegal mode for this track"), so they must come from the drive directly.
#![allow(unsafe_code)]

use std::ffi::{c_int, c_uint, c_ulong, c_void};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::path::Path;

use crate::error::IoAt;
use crate::sector::SECTOR_SIZE;
use crate::{Error, Result};

const CDROMREADTOCHDR: c_ulong = 0x5305;
const CDROMREADTOCENTRY: c_ulong = 0x5306;
const SG_IO: c_ulong = 0x2285;
const LEAD_OUT: u8 = 0xAA;
/// Sectors per command: 26 x 2352 B stays under the 64 KiB limit of USB drives.
const CHUNK: u32 = 26;

unsafe extern "C" {
    fn ioctl(fd: c_int, request: c_ulong, arg: *mut c_void) -> c_int;
}

/// `struct cdrom_tocentry` from linux/cdrom.h.
#[repr(C)]
#[derive(Default)]
struct TocEntry {
    track: u8,
    adr_ctrl: u8,
    format: u8,
    lba: i32,
    datamode: u8,
}

/// `struct sg_io_hdr` from scsi/sg.h.
#[repr(C)]
struct SgIoHdr {
    interface_id: c_int,
    dxfer_direction: c_int,
    cmd_len: u8,
    mx_sb_len: u8,
    iovec_count: u16,
    dxfer_len: c_uint,
    dxferp: *mut c_void,
    cmdp: *const u8,
    sbp: *mut u8,
    timeout_ms: c_uint,
    flags: c_uint,
    pack_id: c_int,
    usr_ptr: *mut c_void,
    status: u8,
    masked_status: u8,
    msg_status: u8,
    sb_len_wr: u8,
    host_status: u16,
    driver_status: u16,
    resid: c_int,
    duration: c_uint,
    info: c_uint,
}

enum Fail {
    /// These sectors cannot be read; others may be fine.
    Sectors,
    /// The disc or drive is gone.
    Drive(io::Error),
}

/// SCSI READ CD: whole raw sectors of any type.
fn read_cd(dev: &File, lba: u32, count: u32, out: &mut [u8]) -> Result<(), Fail> {
    assert_eq!(out.len(), count as usize * SECTOR_SIZE);
    let mut cmd = [0u8; 12];
    cmd[0] = 0xBE;
    cmd[2..6].copy_from_slice(&lba.to_be_bytes());
    cmd[6..9].copy_from_slice(&count.to_be_bytes()[1..]);
    cmd[9] = 0xF8; // sync + headers + user data + EDC/ECC
    let mut sense = [0u8; 32];
    let mut hdr = SgIoHdr {
        interface_id: c_int::from(b'S'),
        dxfer_direction: -3, // from device
        cmd_len: 12,
        mx_sb_len: 32,
        iovec_count: 0,
        dxfer_len: count * SECTOR_SIZE as u32,
        dxferp: out.as_mut_ptr().cast(),
        cmdp: cmd.as_ptr(),
        sbp: sense.as_mut_ptr(),
        timeout_ms: 30_000,
        flags: 0,
        pack_id: 0,
        usr_ptr: std::ptr::null_mut(),
        status: 0,
        masked_status: 0,
        msg_status: 0,
        sb_len_wr: 0,
        host_status: 0,
        driver_status: 0,
        resid: 0,
        duration: 0,
        info: 0,
    };
    // SAFETY: `hdr` matches sg_io_hdr, and every buffer it points to outlives this synchronous call.
    if unsafe { ioctl(dev.as_raw_fd(), SG_IO, (&raw mut hdr).cast()) } < 0 {
        return Err(Fail::Drive(io::Error::last_os_error()));
    }
    if hdr.status == 0 && hdr.host_status == 0 && hdr.resid == 0 {
        return Ok(());
    }
    let key = if sense[0] & 0x7F >= 0x72 { sense[1] } else { sense[2] } & 0x0F;
    // Not ready, unit attention (disc changed) or no connection.
    if matches!(key, 2 | 6) || hdr.host_status == 1 {
        return Err(Fail::Drive(io::Error::other("the disc was removed or the drive stopped responding")));
    }
    Err(Fail::Sectors)
}

/// Fills the buffer with (first sector, sector count).
type ReadSectors = Box<dyn FnMut(u32, u32, &mut [u8]) -> Result<(), Fail>>;

/// A track as a stream of raw sectors. Unreadable sectors come out as zeros and are counted.
pub struct RawTrack {
    read: ReadSectors,
    lba: u32,
    end: u32,
    /// Read one sector at a time up to here, to lose only the bad ones.
    careful_until: u32,
    buf: Vec<u8>,
    pos: usize,
    pub bad: u32,
}

impl RawTrack {
    fn new(start: u32, end: u32, read: ReadSectors) -> Self {
        Self { read, lba: start, end, careful_until: 0, buf: Vec::new(), pos: 0, bad: 0 }
    }

    pub fn sectors(&self) -> u64 {
        u64::from(self.end - self.lba)
    }

    fn fill(&mut self) -> io::Result<()> {
        let n = if self.lba < self.careful_until { 1 } else { CHUNK.min(self.end - self.lba) };
        self.pos = 0;
        self.buf.resize(n as usize * SECTOR_SIZE, 0);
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

/// The video tracks of the Video CD in `device`. Track 1 holds only the file system.
pub fn vcd_tracks(device: &str) -> Result<Vec<RawTrack>> {
    let path = Path::new(device);
    let dev = File::open(path).at(path)?;
    let mut range = [0u8; 2]; // struct cdrom_tochdr: first and last track
    // SAFETY: the kernel writes exactly the two bytes of cdrom_tochdr.
    if unsafe { ioctl(dev.as_raw_fd(), CDROMREADTOCHDR, range.as_mut_ptr().cast()) } < 0 {
        return Err(io::Error::last_os_error()).at(path);
    }
    let mut starts = Vec::new();
    for track in (range[0]..=range[1]).chain([LEAD_OUT]) {
        let mut e = TocEntry { track, format: 1, ..TocEntry::default() }; // 1 = LBA addresses
        // SAFETY: `e` matches cdrom_tocentry.
        if unsafe { ioctl(dev.as_raw_fd(), CDROMREADTOCENTRY, (&raw mut e).cast()) } < 0 {
            return Err(io::Error::last_os_error()).at(path);
        }
        let lba = u32::try_from(e.lba).map_err(|_| Error::Parse(format!("Bad table of contents on {device}.")))?;
        starts.push((lba, e.adr_ctrl & 0x40 != 0)); // control bit 2: data track
    }
    starts
        .windows(2)
        .skip(1)
        .filter(|w| w[0].1 && w[1].0 > w[0].0)
        .map(|w| {
            let dev = dev.try_clone().at(path)?;
            Ok(RawTrack::new(w[0].0, w[1].0, Box::new(move |lba, n, out| read_cd(&dev, lba, n, out))))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn struct_sizes_match_the_kernel() {
        assert_eq!(size_of::<TocEntry>(), 12);
        #[cfg(target_pointer_width = "64")]
        assert_eq!(size_of::<SgIoHdr>(), 88);
    }

    #[test]
    fn loses_only_the_bad_sectors() {
        // Sectors 110 and 140 are damaged; any read touching them fails.
        let mut t = RawTrack::new(100, 200, Box::new(|lba, n, out| {
            if (lba..lba + n).any(|s| s == 110 || s == 140) {
                return Err(Fail::Sectors);
            }
            for (i, s) in out.chunks_mut(SECTOR_SIZE).enumerate() {
                s.fill((lba + i as u32) as u8);
            }
            Ok(())
        }));
        let mut all = Vec::new();
        t.read_to_end(&mut all).unwrap();
        assert_eq!((all.len(), t.bad), (100 * SECTOR_SIZE, 2));
        for (i, s) in all.chunks(SECTOR_SIZE).enumerate() {
            let want = if i == 10 || i == 40 { 0 } else { 100 + i as u8 };
            assert!(s.iter().all(|b| *b == want), "sector {i}");
        }
    }

    #[test]
    fn removed_disc_is_an_error_not_a_short_file() {
        let mut t = RawTrack::new(0, 100, Box::new(|lba, _, _| {
            if lba < 50 { Ok(()) } else { Err(Fail::Drive(io::Error::other("gone"))) }
        }));
        assert!(t.read_to_end(&mut Vec::new()).is_err());
    }
}
