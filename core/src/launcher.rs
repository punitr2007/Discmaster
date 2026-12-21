//! Add DiscMaster to the app menu (Linux) or Start menu (Windows), pointing at wherever it is now.

use std::path::{Path, PathBuf};

use crate::error::IoAt;
use crate::{Error, Result, ffmpeg};

/// The program the menu should start: the AppImage we run from, or the desktop app next to us.
fn target() -> Result<PathBuf> {
    if let Some(appimage) = std::env::var_os("APPIMAGE") {
        return Ok(appimage.into());
    }
    let me = std::env::current_exe()?;
    let gui = me.with_file_name(format!("discmaster-gui{}", std::env::consts::EXE_SUFFIX));
    if gui.is_file() { Ok(gui) } else { Err(Error::Parse(format!("{} was not found.", gui.display()))) }
}

/// True when the menu entry already starts this copy.
pub fn is_installed() -> bool {
    target().is_ok_and(|t| platform::is_installed(&t))
}

/// Create or update the menu entry. Returns the file that was written.
pub fn install() -> Result<PathBuf> {
    platform::install(&target()?)
}

#[cfg(not(windows))]
mod platform {
    use super::*;

    const TEMPLATE: &str = include_str!("../../packaging/discmaster.desktop");
    const ICON: &[u8] = include_bytes!("../../assets/discmaster.png");

    fn data_dir() -> PathBuf {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| std::env::home_dir().unwrap_or_default().join(".local/share"))
    }

    /// `Exec` value for a path, quoted as the Desktop Entry spec requires.
    pub(super) fn exec_value(path: &Path) -> String {
        let mut quoted = String::new();
        for c in path.to_string_lossy().chars() {
            match c {
                // Escaped once for the quoted argument and once more for the string value.
                '\\' => quoted.push_str(r"\\\\"),
                '"' | '`' | '$' => quoted.extend([r"\\", c.encode_utf8(&mut [0; 4])]),
                '%' => quoted.push_str("%%"),
                c => quoted.push(c),
            }
        }
        format!("\"{quoted}\"")
    }

    fn entry(target: &Path, icon: &Path) -> String {
        TEMPLATE
            .replace("Exec=discmaster-gui", &format!("Exec={}", exec_value(target)))
            .replace("Icon=discmaster", &format!("Icon={}", icon.display()))
    }

    fn paths() -> (PathBuf, PathBuf) {
        let data = data_dir();
        (data.join("applications/discmaster.desktop"), data.join("icons/hicolor/256x256/apps/discmaster.png"))
    }

    pub fn is_installed(target: &Path) -> bool {
        let (desktop, icon) = paths();
        std::fs::read_to_string(desktop).is_ok_and(|t| t == entry(target, &icon))
    }

    pub fn install(target: &Path) -> Result<PathBuf> {
        let (desktop, icon) = paths();
        for (path, bytes) in [(&icon, ICON), (&desktop, entry(target, &icon).as_bytes())] {
            let dir = path.parent().unwrap_or(path);
            std::fs::create_dir_all(dir).at(dir)?;
            std::fs::write(path, bytes).at(path)?;
        }
        // Optional: desktops also notice the new file by themselves.
        let _ = ffmpeg::command("update-desktop-database").arg(desktop.with_file_name("")).output();
        Ok(desktop)
    }
}

#[cfg(windows)]
mod platform {
    use super::*;

    fn shortcut() -> PathBuf {
        PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default())
            .join(r"Microsoft\Windows\Start Menu\Programs\DiscMaster.lnk")
    }

    pub fn is_installed(_target: &Path) -> bool {
        shortcut().exists()
    }

    pub fn install(target: &Path) -> Result<PathBuf> {
        let lnk = shortcut();
        // Paths go through the environment, so no quoting can break the script.
        let script = "$ErrorActionPreference='Stop'; \
                      $s=(New-Object -ComObject WScript.Shell).CreateShortcut($env:DM_LNK); \
                      $s.TargetPath=$env:DM_EXE; $s.Save()";
        let tool = Path::new("powershell");
        let out = ffmpeg::command(tool)
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("DM_LNK", &lnk)
            .env("DM_EXE", target)
            .output()
            .at(tool)?;
        if out.status.success() {
            return Ok(lnk);
        }
        Err(Error::ToolFailed { tool: "powershell".into(), stderr_tail: String::from_utf8_lossy(&out.stderr).into_owned() })
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use std::path::Path;

    #[test]
    fn exec_paths_are_quoted_for_desktop_files() {
        let q = |s| super::platform::exec_value(Path::new(s));
        assert_eq!(q("/home/u/My Apps/Disc.AppImage"), "\"/home/u/My Apps/Disc.AppImage\"");
        assert_eq!(q("/a/100%$x"), r#""/a/100%%\\$x""#);
    }
}
