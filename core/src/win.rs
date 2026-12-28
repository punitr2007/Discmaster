//! Minimal kernel32 bindings for optical drives. All `unsafe` for Windows lives here.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::io;
use std::ptr::{null, null_mut};

type Handle = *mut c_void;
const INVALID_HANDLE: Handle = -1isize as Handle;
const GENERIC_READ: u32 = 0x8000_0000;
const FILE_SHARE_READ: u32 = 1;
const FILE_SHARE_WRITE: u32 = 2;
const OPEN_EXISTING: u32 = 3;
pub const DRIVE_CDROM: u32 = 5;
const IOCTL_STORAGE_EJECT_MEDIA: u32 = 0x002D_4808;
const IOCTL_DISK_GET_LENGTH_INFO: u32 = 0x0007_405C;
const FSCTL_ALLOW_EXTENDED_DASD_IO: u32 = 0x0009_0083;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        sec: *const c_void,
        disp: u32,
        flags: u32,
        template: Handle,
    ) -> Handle;
    fn DeviceIoControl(
        h: Handle,
        code: u32,
        inb: *const c_void,
        insz: u32,
        outb: *mut c_void,
        outsz: u32,
        ret: *mut u32,
        ov: *mut c_void,
    ) -> i32;
    fn CloseHandle(h: Handle) -> i32;
    fn GetLogicalDriveStringsW(len: u32, buf: *mut u16) -> u32;
    fn GetDriveTypeW(root: *const u16) -> u32;
    fn GetVolumeInformationW(
        root: *const u16,
        name: *mut u16,
        name_len: u32,
        serial: *mut u32,
        max_component: *mut u32,
        flags: *mut u32,
        fs_name: *mut u16,
        fs_len: u32,
    ) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Raw handle to an optical drive (`D:` → `\\.\D:`), closed on drop.
pub struct Device(Handle);

impl Device {
    pub fn open(drive: &str) -> io::Result<Self> {
        let path = wide(&format!(r"\\.\{}", drive.trim_end_matches('\\')));
        // SAFETY: `path` is a NUL-terminated UTF-16 string that outlives the call.
        let h = unsafe {
            CreateFileW(path.as_ptr(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, null(), OPEN_EXISTING, 0, null_mut())
        };
        if h == INVALID_HANDLE { Err(io::Error::last_os_error()) } else { Ok(Self(h)) }
    }

    /// Synchronous DeviceIoControl. Returns the number of bytes written to `out`.
    pub fn ioctl(&self, code: u32, input: &[u8], out: &mut [u8]) -> io::Result<usize> {
        let mut ret = 0u32;
        // SAFETY: both buffers are live and correctly sized for the whole (non-overlapped) call.
        let ok = unsafe {
            DeviceIoControl(
                self.0,
                code,
                input.as_ptr().cast(),
                u32::try_from(input.len()).unwrap_or(0),
                out.as_mut_ptr().cast(),
                u32::try_from(out.len()).unwrap_or(u32::MAX),
                &raw mut ret,
                null_mut(),
            )
        };
        if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(ret as usize) }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateFileW and is closed exactly once.
        unsafe { CloseHandle(self.0) };
    }
}

/// Open the tray of `drive` (`D:`).
pub fn eject(drive: &str) -> io::Result<()> {
    Device::open(drive)?.ioctl(IOCTL_STORAGE_EJECT_MEDIA, &[], &mut []).map(|_| ())
}

/// Size in bytes of the disc in `drive` (`D:`).
pub fn disc_length(drive: &str) -> io::Result<u64> {
    let mut len = [0u8; 8]; // GET_LENGTH_INFORMATION: one LARGE_INTEGER
    Device::open(drive)?.ioctl(IOCTL_DISK_GET_LENGTH_INFO, &[], &mut len)?;
    u64::try_from(i64::from_le_bytes(len)).map_err(io::Error::other)
}

/// Let `drive` (an open `\\.\D:`) be read to the end of the disc. Windows otherwise stops at the end of
/// the file system, and discs can hold more after it.
pub fn allow_whole_disc(drive: &std::fs::File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    // `drive` still owns the handle, so it must not be closed here.
    let device = std::mem::ManuallyDrop::new(Device(drive.as_raw_handle()));
    device.ioctl(FSCTL_ALLOW_EXTENDED_DASD_IO, &[], &mut []).map(|_| ())
}

/// Drive roots such as `D:\` whose type is CD-ROM.
pub fn cdrom_roots() -> Vec<String> {
    let mut buf = [0u16; 512];
    // SAFETY: the buffer length passed matches `buf`.
    let n = unsafe { GetLogicalDriveStringsW(buf.len() as u32, buf.as_mut_ptr()) } as usize;
    buf[..n.min(buf.len())]
        .split(|c| *c == 0)
        .filter(|s| !s.is_empty())
        .map(String::from_utf16_lossy)
        // SAFETY: `wide` returns a NUL-terminated string that outlives the call.
        .filter(|root| unsafe { GetDriveTypeW(wide(root).as_ptr()) } == DRIVE_CDROM)
        .collect()
}

/// Volume label of the disc in `root`; `None` when the drive is empty or unreadable.
pub fn volume_label(root: &str) -> Option<String> {
    let mut name = [0u16; 261];
    let root = wide(root);
    // SAFETY: all out-pointers are null or point to buffers of the stated size.
    let ok = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            name.as_mut_ptr(),
            name.len() as u32,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            0,
        )
    };
    (ok != 0).then(|| String::from_utf16_lossy(&name[..name.iter().position(|c| *c == 0).unwrap_or(0)]))
}
