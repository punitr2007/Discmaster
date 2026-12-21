//! Desktop glue: default folders, opening the file manager, crash reports.

use std::path::{Path, PathBuf};

/// `~/Videos/DiscMaster` or `~/Music/DiscMaster`.
// shortcut: assumes the English folder names, read XDG user dirs / known folders if localized ones matter.
pub fn default_folder(audio: bool) -> PathBuf {
    let home = std::env::home_dir().unwrap_or_default();
    home.join(if audio { "Music" } else { "Videos" }).join("DiscMaster")
}

/// A folder under `base` that does not exist yet, so a second disc never overwrites the first.
pub fn fresh_folder(base: &Path, name: &str) -> PathBuf {
    let clean: String = name.chars().map(|c| if c.is_control() || r#"\/:*?"<>|"#.contains(c) { '_' } else { c }).collect();
    let clean = match clean.trim().trim_end_matches('.') {
        "" => "Disc",
        c => c,
    };
    std::iter::once(base.join(clean))
        .chain((2..).map(|n| base.join(format!("{clean} ({n})"))))
        .find(|p| !p.exists())
        .expect("endless iterator")
}

/// Open a file or folder with the desktop's default program.
pub fn open(path: &Path) -> std::io::Result<()> {
    let mut cmd = std::process::Command::new(if cfg!(windows) { "explorer" } else { "xdg-open" });
    // Inside an AppImage the file manager must not load our bundled libraries.
    cmd.arg(path).env_remove("LD_LIBRARY_PATH");
    if let Some(orig) = std::env::var_os("APPIMAGE_ORIG_LD_LIBRARY_PATH") {
        cmd.env("LD_LIBRARY_PATH", orig);
    }
    let mut child = cmd.spawn()?;
    std::thread::spawn(move || child.wait()); // reap it
    Ok(())
}

/// Windows GUI programs have no console, so a fatal error is written to a file and shown in a dialog.
pub fn report_fatal(msg: &str) {
    eprintln!("{msg}");
    let name = "discmaster-crash.log";
    let beside_exe = std::env::current_exe().ok().map(|p| p.with_file_name(name));
    let log = beside_exe
        .into_iter()
        .chain([std::env::temp_dir().join(name)])
        .find(|p| std::fs::write(p, msg).is_ok());
    let note = log.map(|p| format!("\n\nDetails were saved to {}", p.display())).unwrap_or_default();
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("DiscMaster")
        .set_description(format!("DiscMaster has to close.\n\n{msg}{note}"))
        .show();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_folder_never_reuses_and_sanitizes() {
        let d = std::env::temp_dir().join(format!("dm-fresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("शादी")).unwrap();
        assert_eq!(fresh_folder(&d, "शादी"), d.join("शादी (2)"));
        assert_eq!(fresh_folder(&d, "a/b:c"), d.join("a_b_c"));
        assert_eq!(fresh_folder(&d, ".."), d.join("Disc"));
        std::fs::remove_dir_all(d).unwrap();
    }
}
