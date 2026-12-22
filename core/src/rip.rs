//! Rip a mounted disc: Video CD, DVD-Video or Audio CD.

use std::path::{Path, PathBuf};

use crate::convert::{AudioFormat, VideoPreset, extract_xa, fix_video, repair_stream, xa_to_video};
use crate::error::IoAt;
use crate::ffmpeg::{self, Run};
use crate::job::Job;
use crate::{Error, Result, cdda, cue, data, dvd, sector, toc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscKind {
    Vcd,
    Dvd,
    AudioCd,
    /// Software, installers, backups: saved as an ISO image.
    Data,
}

impl DiscKind {
    pub fn label(self) -> &'static str {
        match self {
            DiscKind::Vcd => "Video CD",
            DiscKind::Dvd => "DVD-Video",
            DiscKind::AudioCd => "Audio CD",
            DiscKind::Data => "Data disc",
        }
    }
}

/// Sub-folder `name` of `root`, matched case-insensitively.
fn find_dir(root: &Path, name: &str) -> Option<PathBuf> {
    std::fs::read_dir(root)
        .ok()?
        .flatten()
        .find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(name) && e.path().is_dir())
        .map(|e| e.path())
}

/// A recognised disc and how many tracks (or titles) a rip will produce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Disc {
    pub kind: DiscKind,
    pub tracks: usize,
    /// Size of a data disc in bytes; 0 for other kinds.
    pub bytes: u64,
}

/// What disc this is. `mount` is its mount point (if mounted), `device` the raw device.
pub fn detect(mount: Option<&Path>, device: Option<&str>) -> Option<Disc> {
    if let Some(m) = mount {
        if let Some(dir) = find_dir(m, "MPEGAV") {
            return Some(Disc { kind: DiscKind::Vcd, tracks: dat_files(&dir).map_or(0, |d| d.len()), bytes: 0 });
        }
        if find_dir(m, "VIDEO_TS").is_some() {
            return Some(Disc { kind: DiscKind::Dvd, tracks: 1, bytes: 0 });
        }
    }
    let device = device?;
    let tracks = cdda::read_toc(device).map_or(0, |t| t.len());
    if tracks > 0 {
        return Some(Disc { kind: DiscKind::AudioCd, tracks, bytes: 0 });
    }
    // Only once mounted: an unmounted Video CD or DVD would otherwise be taken for a data disc.
    mount?;
    data::probe(device).map(|bytes| Disc { kind: DiscKind::Data, tracks: 1, bytes })
}

/// Rip a disc of known kind. Video discs need `mount`, Audio CDs need `device`.
pub fn rip_disc(
    kind: DiscKind,
    mount: Option<&Path>,
    device: Option<&str>,
    out_dir: &Path,
    video: VideoPreset,
    audio: AudioFormat,
    job: &Job,
) -> Result<Vec<PathBuf>> {
    job.log(format!("Disc: {}", kind.label()));
    let rip = |mount: Option<&Path>| {
        let mount = || mount.ok_or_else(|| Error::Parse("The disc is not mounted. Open it in your file manager first.".into()));
        match kind {
            DiscKind::Vcd => rip_vcd(mount()?, device, out_dir, video, job),
            DiscKind::Dvd => rip_dvd(mount()?, out_dir, job),
            DiscKind::AudioCd => {
                let device = device.ok_or_else(|| Error::Parse("An Audio CD needs a drive, not a folder.".into()))?;
                cdda::rip(device, out_dir, audio, job)
            }
            DiscKind::Data => {
                let device = device.ok_or_else(|| Error::Parse("A data disc needs a drive, not a folder.".into()))?;
                data::dump(device, out_dir, job)
            }
        }
    };
    let result = rip(mount);
    #[cfg(not(windows))]
    if let (Err(Error::Io { source, .. }), Some(device)) = (&result, device)
        && source.kind() == std::io::ErrorKind::PermissionDenied
        && !matches!(kind, DiscKind::AudioCd | DiscKind::Data)
    {
        // The disc's own stored permissions lock its folders, common on discs burnt on Windows.
        job.log("[WARNING] This disc's file permissions block reading. Mounting it again with readable permissions.");
        let mount = crate::drives::remount(device).map_err(|e| {
            Error::Parse(format!(
                "This disc's file permissions block reading, and mounting it again failed: {e}\n\
                 Try: udisksctl unmount -b {device} && udisksctl mount -b {device} -o dmode=0555,mode=0444"
            ))
        })?;
        return rip(Some(&mount));
    }
    result
}

/// Recover a single file: disc images are split into tracks, videos get their timestamps repaired.
pub fn recover_file(path: &Path, out_dir: &Path, video: VideoPreset, job: &Job) -> Result<Vec<PathBuf>> {
    std::fs::create_dir_all(out_dir).at(out_dir)?;
    let ext = path.extension().unwrap_or_default().to_ascii_lowercase();
    if ext == "cue" {
        return cue::split(path, out_dir, true, job);
    }
    if ext == "toc" {
        let text = String::from_utf8_lossy(&std::fs::read(path).at(path)?).into_owned();
        return cue::split_text(&toc::to_cue(&text, job)?, path.parent().unwrap_or(Path::new("")), out_dir, true, job);
    }
    let out = out_dir.join(format!("{}.{}", path.file_stem().unwrap_or_default().to_string_lossy(), video.ext()));
    if sector::xa_offset(path).is_some() {
        xa_to_video(&[path.to_path_buf()], &out, video, job)?;
    } else if ext == "bin" {
        return Err(Error::Parse("This .bin is not a plain Video CD image. Open its .cue file instead.".into()));
    } else {
        fix_video(path, &out, video, job)?;
    }
    Ok(vec![out])
}

fn dat_files(mpegav: &Path) -> Result<Vec<PathBuf>> {
    let mut dats: Vec<PathBuf> = std::fs::read_dir(mpegav)
        .at(mpegav)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("dat")))
        .collect();
    dats.sort();
    Ok(dats)
}

/// Each `MPEGAV/*.DAT` track becomes `VCD_Track_NN.<ext>` with repaired timestamps.
fn rip_vcd(mount: &Path, device: Option<&str>, out_dir: &Path, preset: VideoPreset, job: &Job) -> Result<Vec<PathBuf>> {
    #[cfg(not(windows))]
    {
        // The user may have picked the mounted folder rather than the drive.
        let drive = || crate::drives::list().into_iter().find(|d| d.mount.as_deref() == Some(mount));
        if let Some(dev) = device.map(String::from).or_else(|| drive().map(|d| d.device)) {
            return rip_vcd_raw(&dev, out_dir, preset, job);
        }
    }
    #[cfg(windows)]
    let _ = device; // Windows serves raw sectors through the .DAT files
    let dir = find_dir(mount, "MPEGAV")
        .ok_or_else(|| Error::Parse(format!("No MPEGAV folder on {}. Is a Video CD mounted?", mount.display())))?;
    let dats = dat_files(&dir)?;
    if dats.is_empty() {
        return Err(Error::Parse("No video tracks (*.DAT) on this Video CD.".into()));
    }
    std::fs::create_dir_all(out_dir).at(out_dir)?;
    job.each(&dats, |i, dat| {
        let (out, reading, converting) = vcd_names(out_dir, preset, i, dats.len());
        if sector::xa_offset(dat).is_some() {
            job.stage(reading, 2 * i + 1, 2 * dats.len());
            repair_stream(&out, preset, job, (&converting, 2 * i + 2, 2 * dats.len()), |w| extract_xa(dat, w, job))?;
        } else {
            job.stage(converting, 2 * i + 2, 2 * dats.len());
            fix_video(dat, &out, preset, job)?;
        }
        Ok(out)
    })
}

/// (output file, reading stage, converting stage) of track `i`.
fn vcd_names(out_dir: &Path, preset: VideoPreset, i: usize, total: usize) -> (PathBuf, String, String) {
    let n = i + 1;
    let out = out_dir.join(format!("VCD_Track_{n:02}.{}", preset.ext()));
    (out, format!("Reading track {n} of {total}"), format!("Converting track {n} of {total}"))
}

#[cfg(not(windows))]
fn rip_vcd_raw(device: &str, out_dir: &Path, preset: VideoPreset, job: &Job) -> Result<Vec<PathBuf>> {
    let tracks: Vec<_> = crate::raw_cd::vcd_tracks(device)?.into_iter().map(std::cell::RefCell::new).collect();
    if tracks.is_empty() {
        return Err(Error::Parse("No video tracks on this Video CD.".into()));
    }
    std::fs::create_dir_all(out_dir).at(out_dir)?;
    job.each(&tracks, |i, track| {
        let (out, reading, converting) = vcd_names(out_dir, preset, i, tracks.len());
        job.stage(reading, 2 * i + 1, 2 * tracks.len());
        repair_stream(&out, preset, job, (&converting, 2 * i + 2, 2 * tracks.len()), |w| {
            let mut track = track.borrow_mut();
            let sectors = track.sectors();
            let written = sector::extract_mpeg(&mut *track, w, sectors, job)?;
            if track.bad > 0 {
                let secs = track.bad.div_ceil(75);
                job.log(format!("[WARNING] Track {}: {} unreadable sectors skipped (about {secs} s of video)", i + 1, track.bad));
            }
            Ok(written)
        })?;
        Ok(out)
    })
}

/// The main title becomes one H.264/AAC MP4 named after the disc.
fn rip_dvd(mount: &Path, out_dir: &Path, job: &Job) -> Result<Vec<PathBuf>> {
    let video_ts = find_dir(mount, "VIDEO_TS")
        .ok_or_else(|| Error::Parse(format!("No VIDEO_TS folder on {}. Is a DVD mounted?", mount.display())))?;
    let parts = dvd::main_title(&video_ts)?;
    job.log(format!("Main title: {} VOB part(s)", parts.len()));
    dvd::check_css(&parts[0])?;

    std::fs::create_dir_all(out_dir).at(out_dir)?;
    let name = mount.file_name().map_or("DVD_Rip".into(), |n| n.to_string_lossy().into_owned());
    let out = std::path::absolute(out_dir.join(format!("{name}.mp4"))).at(out_dir)?;

    // Concat protocol joins VOBs byte-wise, keeping MPEG-PS timestamps continuous. It runs inside
    // VIDEO_TS with the fixed VOB names, so a '|' in the mount path cannot break the URL.
    let names: Vec<String> = parts.iter().map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect();
    let duration = parts.iter().map(|p| ffmpeg::duration(p)).sum::<Option<f64>>();
    let mut args = vec!["-i".into(), format!("concat:{}", names.join("|"))];
    args.extend(["-sn", "-dn"].map(String::from)); // DVD bitmap subtitles cannot go into MP4
    args.extend(
        ["-c:v", "libx264", "-preset", "fast", "-crf", "22", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "192k"]
            .map(String::from),
    );
    args.extend(["-movflags".into(), "+faststart".into(), out.to_string_lossy().into_owned()]);
    job.stage("Encoding main title", 1, 1);
    ffmpeg::run(Run { args, duration, outputs: vec![out.clone()], current_dir: Some(&video_ts) }, job)?;
    Ok(vec![out])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job::test_job;

    #[test]
    fn detects_folders_and_splits_toc_without_touching_the_source() {
        let d = std::env::temp_dir().join(format!("dm-rip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("vcd/mpegav")).unwrap();
        std::fs::write(d.join("vcd/mpegav/AVSEQ01.DAT"), b"").unwrap();
        std::fs::create_dir_all(d.join("dvd/VIDEO_TS")).unwrap();
        assert_eq!(detect(Some(&d.join("vcd")), None), Some(Disc { kind: DiscKind::Vcd, tracks: 1, bytes: 0 }));
        assert_eq!(detect(Some(&d.join("dvd")), None).map(|x| x.kind), Some(DiscKind::Dvd));
        assert_eq!(detect(Some(&d), None), None);

        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures");
        for f in ["image.toc", "image.bin"] {
            std::fs::copy(fixtures.join(f), d.join(f)).unwrap();
        }
        let (job, _rx) = test_job();
        let out = recover_file(&d.join("image.toc"), &d.join("out"), VideoPreset::Mp4, &job).unwrap();
        assert_eq!(out.len(), 3);
        assert!(!d.join("image.cue").exists());
        assert!(recover_file(&d.join("image.bin"), &d.join("out"), VideoPreset::Mp4, &job).is_err());
        std::fs::remove_dir_all(d).unwrap();
    }
}
