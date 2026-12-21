//! Audio CD (CD-DA) ripping with cdparanoia (`cd-paranoia` on Windows). Windows can also read
//! the drive directly, without error correction, when cd-paranoia is missing or fails.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use crate::convert::AudioFormat;
use crate::error::IoAt;
use crate::ffmpeg::{self, Run, Tool};
use crate::job::{Cleanup, Job};
use crate::{Error, Result};

#[cfg_attr(windows, allow(dead_code))] // Windows reads the table of contents itself
mod paranoia;
#[cfg(any(windows, feature = "fake-drive"))]
pub(crate) mod windows;

pub const SECTOR_BYTES: u64 = 2352;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct CdTrack {
    pub number: u32,
    pub start_lba: u32,
    pub sectors: u32,
}

/// Audio tracks on the disc in `device` (`/dev/sr0`, or `D:` on Windows).
pub fn read_toc(device: &str) -> Result<Vec<CdTrack>> {
    // cdparanoia cannot open a fake drive, so fake Audio CDs always test the Windows reader.
    #[cfg(feature = "fake-drive")]
    if crate::fake_drive::is_fake(device) {
        return windows::read_toc(device);
    }
    #[cfg(windows)]
    return windows::read_toc(device);
    #[cfg(not(windows))]
    paranoia::read_toc(device)
}

fn rip_track(device: &str, t: &CdTrack, wav: &Path, job: &Job) -> Result<()> {
    #[cfg(feature = "fake-drive")]
    if crate::fake_drive::is_fake(device) {
        return windows::rip_track(device, t, wav, job);
    }
    #[cfg(windows)]
    if Tool::Cdparanoia.find().is_none() {
        return windows::rip_track(device, t, wav, job);
    }
    let ripped = paranoia::rip_track(device, t, wav, job);
    #[cfg(windows)]
    let ripped = or_read_directly(ripped, job, || windows::rip_track(device, t, wav, job));
    ripped
}

/// Not every Windows drive accepts cd-paranoia's commands; an uncorrected copy beats none.
#[cfg(windows)]
fn or_read_directly(ripped: Result<()>, job: &Job, direct: impl FnOnce() -> Result<()>) -> Result<()> {
    match ripped {
        Err(e @ Error::ToolFailed { .. }) => {
            job.log(format!("[WARNING] Reading this track without error correction, because {e}"));
            direct()
        }
        other => other,
    }
}

/// Shown next to the Audio CD option so users know what quality to expect.
pub static METHOD_NOTE: LazyLock<&str> = LazyLock::new(|| {
    if cfg!(windows) && Tool::Cdparanoia.find().is_none() {
        "best-effort read, no paranoia error correction"
    } else {
        "cdparanoia, with jitter and scratch correction"
    }
});

/// Rip every audio track to `Track_NN.<ext>` in `out_dir`.
pub fn rip(device: &str, out_dir: &Path, fmt: AudioFormat, job: &Job) -> Result<Vec<PathBuf>> {
    let tracks = read_toc(device)?;
    if tracks.is_empty() {
        return Err(Error::Parse("No audio tracks found. Is this an Audio CD?".into()));
    }
    job.log(format!("{} audio track(s); method: {}", tracks.len(), *METHOD_NOTE));
    std::fs::create_dir_all(out_dir).at(out_dir)?;

    job.each(&tracks, |i, t| {
        job.stage(format!("Track {:02} of {}", t.number, tracks.len()), i + 1, tracks.len());
        let out = out_dir.join(format!("Track_{:02}.{}", t.number, fmt.ext()));
        let wav = if fmt == AudioFormat::Wav { out.clone() } else { out_dir.join(format!(".Track_{:02}.part.wav", t.number)) };
        let mut cleanup = Cleanup::new();
        cleanup.add(&wav);
        rip_track(device, t, &wav, job)?;
        if fmt != AudioFormat::Wav {
            let mut args = vec!["-i".into(), wav.to_string_lossy().into_owned()];
            args.extend(fmt.codec_args());
            args.push(out.to_string_lossy().into_owned());
            let duration = Some(f64::from(t.sectors) / 75.0);
            let encoded = ffmpeg::run(Run { args, duration, outputs: vec![out.clone()], ..Run::default() }, job);
            if let Some(kept) = keep_wav_if_failed(encoded, &wav, t.number, job)? {
                return Ok(kept);
            }
        } else {
            cleanup.keep();
        }
        job.log(format!("Saved {}", out.display()));
        Ok(out)
    })
}

/// Reading the disc is the slow, precious part: if only the encoding failed, keep the audio as WAV.
fn keep_wav_if_failed(encoded: Result<()>, wav: &Path, number: u32, job: &Job) -> Result<Option<PathBuf>> {
    match encoded {
        Ok(()) => Ok(None),
        Err(Error::Cancelled) => Err(Error::Cancelled),
        Err(e) => {
            let kept = wav.with_file_name(format!("Track_{number:02}.wav"));
            std::fs::rename(wav, &kept).at(&kept)?;
            job.log(format!("[WARNING] Track {number:02} could not be encoded, so it was kept as WAV: {e}"));
            Ok(Some(kept))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn reads_directly_only_when_cd_paranoia_fails() {
        let (job, rx) = crate::job::test_job();
        let failed = Error::ToolFailed { tool: "cd-paranoia".into(), stderr_tail: "no".into() };
        assert!(or_read_directly(Err(failed), &job, || Ok(())).is_ok());
        assert_eq!(rx.try_iter().count(), 1, "the user is told");
        let never = || -> Result<()> { panic!("must not read again") };
        assert!(or_read_directly(Ok(()), &job, never).is_ok());
        assert!(matches!(or_read_directly(Err(Error::Cancelled), &job, never), Err(Error::Cancelled)));
    }

    #[test]
    fn failed_encoding_keeps_the_ripped_audio() {
        let d = std::env::temp_dir().join(format!("dm-keepwav-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let wav = d.join(".Track_03.part.wav");
        std::fs::write(&wav, b"audio").unwrap();
        let (job, _rx) = crate::job::test_job();
        assert!(matches!(keep_wav_if_failed(Err(Error::Cancelled), &wav, 3, &job), Err(Error::Cancelled)));
        assert_eq!(keep_wav_if_failed(Ok(()), &wav, 3, &job).unwrap(), None);
        let kept = keep_wav_if_failed(Err(Error::Parse("no encoder".into())), &wav, 3, &job).unwrap().unwrap();
        assert_eq!(kept, d.join("Track_03.wav"));
        assert_eq!(std::fs::read(&kept).unwrap(), b"audio");
        std::fs::remove_dir_all(d).unwrap();
    }
}
