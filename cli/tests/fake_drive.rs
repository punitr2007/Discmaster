//! The real `discmaster` program with a fake drive attached.

use std::path::Path;
use std::process::{Command, Output};

use discmaster_core::fake_drive as fake;

fn discmaster(disc: &Path, args: &[&str]) -> Output {
    let out = Command::new(env!("CARGO_BIN_EXE_discmaster")).args(args).env("DISCMASTER_FAKE_DRIVE", disc).output().unwrap();
    println!("{args:?}: {}\n{}{}", out.status, String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    out
}

#[test]
fn finds_the_drive_and_rips_an_audio_cd() {
    let d = fake::temp_dir("cli-audio");
    fake::audio_cd(&d, &[vec![5; 2352 * 80], vec![9; 2352 * 80]]).unwrap();
    let device = format!("fake:{}", d.display());

    let list = discmaster(&d, &["--json", "drives"]);
    let list: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    assert!(list.as_array().unwrap().iter().any(|x| x["device"] == device.as_str()), "{list}");

    let out = d.join("out");
    let rip = discmaster(&d, &["rip", &device, "-f", "wav", "-o", out.to_str().unwrap()]);
    assert!(rip.status.success());
    assert_eq!(String::from_utf8_lossy(&rip.stdout).lines().count(), 2, "prints each file");
    assert_eq!(std::fs::read(out.join("Track_02.wav")).unwrap()[44..], vec![9; 2352 * 80]);

    std::fs::write(d.join("faults"), "removed-at 10").unwrap();
    let failed = discmaster(&d, &["--json", "rip", &device, "-f", "wav", "-o", d.join("out2").to_str().unwrap()]);
    assert_eq!(failed.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&failed.stdout).contains("\"event\":\"failed\""));
}

/// Many Linux desktops do not mount discs by themselves.
#[cfg(not(windows))]
#[test]
fn mounts_a_video_cd_by_itself() {
    let Some(mpeg) = fake::clip("ntsc-vcd", 2) else { return };
    let d = fake::temp_dir("cli-mount");
    fake::video_cd(&d, &[mpeg]).unwrap();
    std::fs::write(d.join("not-mounted"), "").unwrap();
    let rip = discmaster(&d, &["rip", &format!("fake:{}", d.display()), "-o", d.join("out").to_str().unwrap()]);
    assert!(rip.status.success());
    assert!(d.join("out/VCD_Track_01.mp4").exists());
}

/// Linux Audio CDs go through cdparanoia, so stand in for that program instead of the drive.
#[cfg(not(windows))]
#[test]
fn drives_cdparanoia_on_linux() {
    use std::os::unix::fs::PermissionsExt;
    let d = fake::temp_dir("cli-cdparanoia");
    let script = d.join("cdparanoia");
    // -Q prints the contents to stderr; -w N FILE writes a track. Track 2 cannot be read.
    std::fs::write(
        &script,
        "#!/bin/sh\ncase \"$*\" in\n\
        *-Q) printf '  1.  80 [00:01.05]  0 [00:00.00]  no no 2\\n  2.  80 [00:01.05]  80 [00:01.05]  no no 2\\n' >&2 ;;\n\
        '-q -d /dev/fake0 -w 1 '*) printf track1 > \"$6\" ;;\n\
        *) echo 'cannot read track' >&2; exit 1 ;;\nesac\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", d.display(), std::env::var("PATH").unwrap());
    let out = Command::new(env!("CARGO_BIN_EXE_discmaster"))
        .args(["rip", "/dev/fake0", "--type", "cd", "-f", "wav", "-o"])
        .arg(d.join("out"))
        .env("PATH", path)
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{log}");
    assert_eq!(std::fs::read(d.join("out/Track_01.wav")).unwrap(), b"track1");
    assert!(log.contains("[WARNING]") && log.contains("cannot read track"), "{log}");
    assert_eq!(std::fs::read_dir(d.join("out")).unwrap().count(), 1);
}
