//! Optical drive discovery.

use std::path::PathBuf;

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Drive {
    /// `/dev/sr0`, or `D:` on Windows.
    pub device: String,
    /// Where the disc's files are, if a disc is mounted.
    pub mount: Option<PathBuf>,
    /// Human name, e.g. `HL-DT-ST DVDRAM [MY_DISC]`.
    pub name: String,
    /// Volume label of the mounted disc.
    pub label: Option<String>,
    /// Media size in 512-byte blocks (Linux; 0 elsewhere). Changes when a disc is swapped, mounted or not.
    pub blocks: u64,
}

pub fn list() -> Vec<Drive> {
    #[allow(unused_mut)]
    let mut drives = real();
    #[cfg(feature = "fake-drive")]
    drives.extend(crate::fake_drive::from_env());
    drives
}

#[cfg(not(windows))]
fn real() -> Vec<Drive> {
    let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    let mut names: Vec<String> = std::fs::read_dir("/sys/block")
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("sr")).collect())
        .unwrap_or_default();
    names.sort();
    names
        .into_iter()
        .map(|n| {
            let device = format!("/dev/{n}");
            let model = std::fs::read_to_string(format!("/sys/block/{n}/device/model"))
                .map(|m| m.trim().to_string())
                .ok()
                .filter(|m| !m.is_empty())
                .unwrap_or_else(|| "CD/DVD Drive".into());
            let mount = mount_point(&mounts, &device);
            let label = mount.as_ref().and_then(|m| m.file_name()).map(|l| l.to_string_lossy().into_owned());
            let name = label.as_ref().map_or(model.clone(), |l| format!("{model} [{l}]"));
            let blocks = std::fs::read_to_string(format!("/sys/block/{n}/size")).ok().and_then(|s| s.trim().parse().ok());
            Drive { device, mount, name, label, blocks: blocks.unwrap_or(0) }
        })
        .collect()
}

/// Mount the disc in `device` for the current user (many desktops do not auto-mount).
#[cfg(not(windows))]
pub fn mount(device: &str) -> crate::Result<()> {
    #[cfg(feature = "fake-drive")]
    if let Some(result) = crate::fake_drive::mount(device) {
        return Ok(result?);
    }
    // Discs burnt on Windows often store permissions that lock their own folders; these override them.
    // A system whose udisks forbids the options still gets a plain mount.
    udisks(&["mount", "--no-user-interaction", "-b", device, "-o", "dmode=0555,mode=0444"])
        .or_else(|_| udisks(&["mount", "--no-user-interaction", "-b", device]))
}

/// Mount the disc again with readable permissions, e.g. after the desktop mounted it without them.
/// Returns the new mount point.
#[cfg(not(windows))]
pub fn remount(device: &str) -> crate::Result<PathBuf> {
    #[cfg(feature = "fake-drive")]
    if let Some(result) = crate::fake_drive::remount(device) {
        return Ok(result?);
    }
    udisks(&["unmount", "--no-user-interaction", "-b", device])?;
    mount(device)?;
    list()
        .into_iter()
        .find(|d| d.device == device)
        .and_then(|d| d.mount)
        .ok_or_else(|| crate::Error::Parse(format!("{device} did not come back after mounting it again.")))
}

#[cfg(not(windows))]
fn udisks(args: &[&str]) -> crate::Result<()> {
    use crate::error::IoAt;
    let tool = "udisksctl";
    let out = crate::ffmpeg::command(tool).args(args).output().at(std::path::Path::new(tool))?;
    if out.status.success() {
        return Ok(());
    }
    Err(crate::Error::ToolFailed { tool: tool.into(), stderr_tail: String::from_utf8_lossy(&out.stderr).into_owned() })
}

/// Open the drive tray. On Linux the disc is unmounted first.
pub fn eject(device: &str) -> crate::Result<()> {
    use crate::error::IoAt;
    #[cfg(feature = "fake-drive")]
    if let Some(result) = crate::fake_drive::eject(device) {
        return Ok(result?);
    }
    #[cfg(not(windows))]
    {
        let _ = udisks(&["unmount", "--no-user-interaction", "-b", device]); // fails harmlessly when not mounted
        crate::raw_cd::eject(device).at(std::path::Path::new(device))
    }
    #[cfg(windows)]
    crate::win::eject(device).at(std::path::Path::new(device))
}

/// Mount point of `device` in /proc/mounts text (fields escape spaces as `\040`).
#[cfg(not(windows))]
fn mount_point(mounts: &str, device: &str) -> Option<PathBuf> {
    let field = mounts.lines().find_map(|l| {
        let mut f = l.split(' ');
        (f.next() == Some(device)).then(|| f.next()).flatten()
    })?;
    let b = field.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let oct = b.get(i + 1..i + 4).filter(|o| b[i] == b'\\' && o.iter().all(|c| (b'0'..=b'7').contains(c)));
        if let Some(o) = oct {
            out.push((o[0] - b'0') * 64 + (o[1] - b'0') * 8 + (o[2] - b'0'));
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    Some(PathBuf::from(String::from_utf8_lossy(&out).into_owned()))
}

#[cfg(windows)]
fn real() -> Vec<Drive> {
    crate::win::cdrom_roots()
        .into_iter()
        .map(|root| {
            let label = crate::win::volume_label(&root);
            let device = root.trim_end_matches('\\').to_string();
            let name = match label.as_deref() {
                Some(l) if !l.is_empty() => format!("{device} [{l}]"),
                _ => format!("{device} CD/DVD Drive"),
            };
            Drive { mount: label.as_ref().map(|_| PathBuf::from(&root)), device, name, label, blocks: 0 }
        })
        .collect()
}

#[cfg(all(test, not(windows)))]
mod tests {
    #[test]
    fn mount_point_unescapes() {
        let m = "/dev/sda1 / ext4 rw 0 0\n/dev/sr0 /run/media/u/MY\\040DISC iso9660 ro 0 0\n";
        assert_eq!(super::mount_point(m, "/dev/sr0").unwrap().to_str(), Some("/run/media/u/MY DISC"));
        assert_eq!(super::mount_point(m, "/dev/sr1"), None);
    }
}
