use std::io::Read;
use std::path::Path;
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;

use super::{CdTrack, SECTOR_BYTES};
use crate::error::IoAt;
use crate::ffmpeg::{ChildGuard, Tool, command};
use crate::job::Job;
use crate::{Error, Result};

// `  1.    16503 [03:40.03]        0 [00:00.00]    no   no  2`
static TOC_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\s*(\d+)\.\s+(\d+)\s+\[[^\]]*\]\s+(\d+)").unwrap());

fn parse_toc(text: &str) -> Vec<CdTrack> {
    TOC_LINE
        .captures_iter(text)
        .filter_map(|c| Some(CdTrack { number: c[1].parse().ok()?, sectors: c[2].parse().ok()?, start_lba: c[3].parse().ok()? }))
        .collect()
}

pub fn read_toc(device: &str) -> Result<Vec<CdTrack>> {
    let cdp = Tool::Cdparanoia.require()?;
    let out = command(&cdp).args(["-d", device, "-Q"]).stdin(Stdio::null()).output().at(&cdp)?;
    // cdparanoia prints the table of contents on stderr.
    Ok(parse_toc(&String::from_utf8_lossy(&out.stderr)))
}

pub fn rip_track(device: &str, t: &CdTrack, wav: &Path, job: &Job) -> Result<()> {
    let cdp = Tool::Cdparanoia.require()?;
    let mut child = ChildGuard(
        command(&cdp)
            .args(["-q", "-d", device, "-w", &t.number.to_string()])
            // On Windows cd-paranoia cannot open non-English paths, so it runs inside the folder.
            .arg(wav.file_name().unwrap_or_default())
            .current_dir(wav.parent().unwrap_or(wav))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .at(&cdp)?,
    );
    let mut stderr = child.0.stderr.take().expect("piped");
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });

    // Progress from the growing WAV: cdparanoia has no machine-readable progress.
    let expected = u64::from(t.sectors) * SECTOR_BYTES + 44;
    let status = loop {
        job.check()?; // ChildGuard kills cdparanoia; the caller's Cleanup removes the WAV
        if let Some(s) = child.0.try_wait().at(&cdp)? {
            break s;
        }
        let have = std::fs::metadata(wav).map_or(0, |m| m.len());
        #[allow(clippy::cast_precision_loss)]
        job.percent((have as f64 / expected as f64 * 100.0) as f32, None);
        std::thread::sleep(Duration::from_millis(250));
    };
    if !status.success() {
        return Err(Error::ToolFailed {
            tool: Tool::Cdparanoia.name().into(),
            stderr_tail: err_thread.join().unwrap_or_default(),
        });
    }
    job.percent(100.0, None);
    Ok(())
}

#[cfg(test)]
mod tests {
    /// cd-paranoia also reads disc images, so the real program can be tested without a drive.
    #[cfg(windows)]
    #[test]
    fn rips_a_virtual_audio_cd_exactly() {
        use super::*;
        if Tool::Cdparanoia.find().is_none() {
            assert!(std::env::var_os("CI").is_none(), "CI must test cd-paranoia");
            return;
        }
        let d = crate::fake_drive::temp_dir("paranoia");
        let tracks = [5u8, 9].map(|n| (0..2352 * 400u32).map(|i| (i * 31 / 7) as u8 ^ n).collect::<Vec<u8>>());
        crate::fake_drive::audio_cd(&d, &tracks).unwrap();
        let out = d.join("शादी");
        std::fs::create_dir(&out).unwrap();
        let (job, _rx) = crate::job::test_job();
        let (wav, t) = (out.join(".Track_02.part.wav"), CdTrack { number: 2, start_lba: 400, sectors: 400 });
        // The image reader only knows `/`; real drives are just `D:`.
        rip_track(&d.join("disc.cue").to_str().unwrap().replace('\\', "/"), &t, &wav, &job).unwrap();
        assert!(std::fs::read(&wav).unwrap()[44..] == tracks[1][..], "the copy differs from the disc");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn parses_cdparanoia_toc() {
        let q = "cdparanoia III release 10.2 (September 11, 2008)\n\n\
                 Table of contents (audio tracks only):\n\
                 track        length               begin        copy pre ch\n\
                 ===========================================================\n  \
                 1.    16503 [03:40.03]        0 [00:00.00]    no   no  2\n \
                 12.    21480 [04:46.30]    16503 [03:40.03]    no   no  2\n\
                 TOTAL   37983 [08:26.33]    (audio only)\n";
        let t = super::parse_toc(q);
        assert_eq!(t.len(), 2);
        assert_eq!((t[1].number, t[1].sectors, t[1].start_lba), (12, 21480, 16503));
    }
}
