//! Raw 2352-byte sector reads on Linux. The kernel refuses to read Video CD tracks through the
//! mounted file system ("Illegal mode for this track"), so they must come from the drive directly.
#![allow(unsafe_code)]

use std::ffi::{c_int, c_uint, c_ulong, c_void};
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::rc::Rc;

use crate::error::IoAt;
use crate::raw_track::{Fail, RawTrack};
use crate::sector::SECTOR_SIZE;
use crate::{Error, Result};

const CDROMREADTOCHDR: c_ulong = 0x5305;
const CDROMREADTOCENTRY: c_ulong = 0x5306;
const SG_IO: c_ulong = 0x2285;
const CDROMEJECT: c_ulong = 0x5309;
pub const LEAD_OUT: u8 = 0xAA;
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

/// What the drive answered to a SCSI command.
#[derive(Default)]
pub struct Answer {
    pub status: u8,
    pub host_status: u16,
    /// Bytes that were requested but not delivered.
    pub missing: i32,
    pub sense: [u8; 32],
}

/// The three requests we send to an optical drive.
pub trait Port {
    /// First and last track number.
    fn track_range(&self) -> io::Result<[u8; 2]>;
    /// (ADR and control byte, start sector) of a track; `LEAD_OUT` gives the end of the disc.
    fn track_start(&self, track: u8) -> io::Result<(u8, i32)>;
    fn command(&self, cmd: &[u8; 12], out: &mut [u8]) -> io::Result<Answer>;
}

fn open(device: &str) -> io::Result<Rc<dyn Port>> {
    #[cfg(feature = "fake-drive")]
    if let Some(fake) = crate::fake_drive::FakeDrive::open(device) {
        return Ok(Rc::new(fake?));
    }
    Ok(Rc::new(File::open(device)?))
}

/// SCSI READ CD: whole raw sectors of any type.
fn read_cd(dev: &dyn Port, lba: u32, count: u32, out: &mut [u8]) -> Result<(), Fail> {
    assert_eq!(out.len(), count as usize * SECTOR_SIZE);
    let mut cmd = [0u8; 12];
    cmd[0] = 0xBE;
    cmd[2..6].copy_from_slice(&lba.to_be_bytes());
    cmd[6..9].copy_from_slice(&count.to_be_bytes()[1..]);
    cmd[9] = 0xF8; // sync + headers + user data + EDC/ECC
    let a = dev.command(&cmd, out).map_err(Fail::Drive)?;
    if a.status == 0 && a.host_status == 0 && a.missing == 0 {
        return Ok(());
    }
    let key = if a.sense[0] & 0x7F >= 0x72 { a.sense[1] } else { a.sense[2] } & 0x0F;
    // Not ready, unit attention (disc changed) or no connection.
    if matches!(key, 2 | 6) || a.host_status == 1 {
        return Err(Fail::Drive(io::Error::other("the disc was removed or the drive stopped responding")));
    }
    Err(Fail::Sectors)
}

impl Port for File {
    fn track_range(&self) -> io::Result<[u8; 2]> {
        let mut range = [0u8; 2]; // struct cdrom_tochdr
        // SAFETY: the kernel writes exactly the two bytes of cdrom_tochdr.
        if unsafe { ioctl(self.as_raw_fd(), CDROMREADTOCHDR, range.as_mut_ptr().cast()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(range)
    }

    fn track_start(&self, track: u8) -> io::Result<(u8, i32)> {
        let mut e = TocEntry { track, format: 1, ..TocEntry::default() }; // 1 = LBA addresses
        // SAFETY: `e` matches cdrom_tocentry.
        if unsafe { ioctl(self.as_raw_fd(), CDROMREADTOCENTRY, (&raw mut e).cast()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((e.adr_ctrl, e.lba))
    }

    fn command(&self, cmd: &[u8; 12], out: &mut [u8]) -> io::Result<Answer> {
        let mut sense = [0u8; 32];
        let mut hdr = SgIoHdr {
            interface_id: c_int::from(b'S'),
            dxfer_direction: -3, // from device
            cmd_len: 12,
            mx_sb_len: 32,
            iovec_count: 0,
            dxfer_len: c_uint::try_from(out.len()).map_err(io::Error::other)?,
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
        if unsafe { ioctl(self.as_raw_fd(), SG_IO, (&raw mut hdr).cast()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Answer { status: hdr.status, host_status: hdr.host_status, missing: hdr.resid, sense })
    }
}

/// Open the tray. The drive is opened non-blocking, so this works with or without a disc inside.
pub fn eject(device: &str) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    const O_NONBLOCK: c_int = 0o4000; // shortcut: Linux value on x86 and ARM; check it if other CPUs are added
    let dev = std::fs::OpenOptions::new().read(true).custom_flags(O_NONBLOCK).open(device)?;
    // SAFETY: CDROMEJECT takes no argument.
    if unsafe { ioctl(dev.as_raw_fd(), CDROMEJECT, std::ptr::null_mut()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// (track number, start, is data) for every track, then the lead-out.
fn starts(dev: &dyn Port, device: &str) -> Result<Vec<(u8, u32, bool)>> {
    let path = Path::new(device);
    let [first, last] = dev.track_range().at(path)?;
    let mut starts = Vec::new();
    for track in (first..=last).chain([LEAD_OUT]) {
        let (adr_ctrl, lba) = dev.track_start(track).at(path)?;
        let lba = u32::try_from(lba).map_err(|_| Error::Parse(format!("Bad table of contents on {device}.")))?;
        starts.push((track, lba, adr_ctrl & 0x40 != 0)); // control bit 2: data track
    }
    Ok(starts)
}

/// All tracks and the lead-out sector.
pub(crate) fn full_toc(device: &str) -> Result<(Vec<crate::map::TocTrack>, u32)> {
    let mut s = starts(&*open(device).at(Path::new(device))?, device)?;
    let lead_out = s.pop().map_or(0, |l| l.1);
    Ok((s.into_iter().map(|(number, start, data)| crate::map::TocTrack { number, start, audio: !data }).collect(), lead_out))
}

/// Raw sector reads of any type, for scanning a whole CD.
pub(crate) fn raw_reader(device: &str) -> io::Result<crate::raw_track::ReadSectors> {
    let dev = open(device)?;
    Ok(Box::new(move |lba, n, out| read_cd(&*dev, lba, n, out)))
}

/// The video tracks of the Video CD in `device`. Track 1 holds only the file system.
pub fn vcd_tracks(device: &str) -> Result<Vec<RawTrack>> {
    let dev = open(device).at(Path::new(device))?;
    let starts: Vec<(u32, bool)> = starts(&*dev, device)?.into_iter().map(|(_, lba, data)| (lba, data)).collect();
    Ok(starts
        .windows(2)
        .skip(1)
        .filter(|w| w[0].1 && w[1].0 > w[0].0)
        .map(|w| {
            let dev = dev.clone();
            RawTrack::new(w[0].0, w[1].0, CHUNK, SECTOR_SIZE, Box::new(move |lba, n, out| read_cd(&*dev, lba, n, out)))
        })
        .collect())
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
}
