//! File conversions on top of ffmpeg: timestamp repair, XA → video, stitch, audio extraction.

use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::error::IoAt;
use crate::ffmpeg::{self, Run};
use crate::job::{Cleanup, Job, refuse_overwrite};
use crate::raw_track::RawTrack;
use crate::sector::{self, SECTOR_SIZE};
use crate::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VideoPreset {
    /// H.264 + AAC in MP4: plays everywhere.
    #[default]
    Mp4,
    /// MPEG-1 + MP2, the original VCD codecs (legacy DiscMaster output).
    Mpeg1,
}

impl VideoPreset {
    pub fn ext(self) -> &'static str {
        match self {
            VideoPreset::Mp4 => "mp4",
            VideoPreset::Mpeg1 => "mpg",
        }
    }

    fn codec_args(self, source: &Path) -> Vec<String> {
        let a: &[&str] = match self {
            VideoPreset::Mp4 => &[
                "-c:v",
                "libx264",
                "-preset",
                "fast",
                "-crf",
                "22",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-b:a",
                "192k",
                "-movflags",
                "+faststart",
            ],
            VideoPreset::Mpeg1 => &["-q:v", "3", "-c:a", "mp2", "-b:a", "224k", "-ar", "44100"],
        };
        let mut v: Vec<String> = a.iter().map(|s| (*s).to_string()).collect();
        if self == VideoPreset::Mpeg1 {
            // Keep the source bit rate (VCD default 1150k), as legacy did.
            let kbps = ffmpeg::video_bitrate(source).map_or(1150, |b| b / 1000);
            v.splice(0..0, ["-c:v".into(), "mpeg1video".into(), "-b:v".into(), format!("{kbps}k")]);
        }
        v
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AudioFormat {
    #[default]
    Mp3,
    Wav,
    Flac,
    Aac,
}

impl AudioFormat {
    pub fn ext(self) -> &'static str {
        match self {
            AudioFormat::Mp3 => "mp3",
            AudioFormat::Wav => "wav",
            AudioFormat::Flac => "flac",
            AudioFormat::Aac => "aac",
        }
    }

    pub(crate) fn codec_args(self) -> Vec<String> {
        let a: &[&str] = match self {
            AudioFormat::Mp3 => &["-c:a", "libmp3lame", "-q:a", "2"],
            AudioFormat::Wav => &["-c:a", "pcm_s16le", "-ar", "44100"],
            AudioFormat::Flac => &["-c:a", "flac"],
            AudioFormat::Aac => &["-c:a", "aac", "-b:a", "192k"],
        };
        a.iter().map(|s| (*s).to_string()).collect()
    }
}

fn need_inputs(inputs: &[PathBuf]) -> Result<()> {
    if inputs.is_empty() { Err(Error::Parse("No input files given.".into())) } else { Ok(()) }
}

fn p(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Mode B: re-encode with regenerated timestamps (fixes VCD stutter, freezes and A/V drift).
/// Resolution is kept as-is (no forced PAL scale, so NTSC 352×240 stays correct).
pub fn fix_video(input: &Path, output: &Path, preset: VideoPreset, job: &Job) -> Result<()> {
    refuse_overwrite(output, &[input])?;
    let mut args: Vec<String> = vec!["-fflags".into(), "+genpts+igndts".into()];
    let mut filter = String::from("setpts=N/FRAME_RATE/TB");
    // A damaged MPEG header can change the picture size. ffmpeg would then restart the filter, count
    // frames from 0 again and drop them as duplicates, so keep the filter and the size.
    if let Some((w, h)) = ffmpeg::mpeg_size(input) {
        args.extend(["-reinit_filter:v", "0"].map(String::from));
        filter.insert_str(0, &format!("scale={w}:{h},"));
    }
    args.extend(["-i".into(), p(input), "-vf".into(), filter]);
    args.extend(["-af", "asetpts=N/SR/TB", "-sn", "-dn"].map(String::from));
    args.extend(preset.codec_args(input));
    args.push(p(output));
    ffmpeg::run(Run { args, duration: ffmpeg::duration(input), outputs: vec![output.into()], ..Run::default() }, job)
}

/// Modes A and C: strip the XA sector wrapper from one or more raw images, then repair into one video.
pub fn xa_to_video(inputs: &[PathBuf], output: &Path, preset: VideoPreset, job: &Job) -> Result<()> {
    need_inputs(inputs)?;
    refuse_overwrite(output, inputs)?;
    let total = inputs.len() + 1;
    // shortcut: segments are joined at the MPEG byte level, so they must share codec settings
    // (true for one VCD); switch to per-segment encode + concat if mixed sources show up.
    repair_stream(output, preset, job, ("Converting", total, total), |out| {
        let mut written = 0;
        for (i, src) in inputs.iter().enumerate() {
            job.stage(format!("Reading {}", src.display()), i + 1, total);
            written += extract_xa(src, out, job)?;
        }
        Ok(written)
    })
}

/// Append the MPEG stream of a raw image or a `.DAT` on a Windows drive to `out`, without unreadable sectors.
pub(crate) fn extract_xa(src: &Path, out: &mut impl Write, job: &Job) -> Result<u64> {
    let offset = sector::xa_offset(src).unwrap_or(0);
    let mut input = File::open(src).at(src)?;
    let len = input.metadata().at(src)?.len();
    let sectors = u32::try_from(len.saturating_sub(offset) / SECTOR_SIZE as u64)
        .map_err(|_| Error::Parse(format!("{} is too large for a disc image.", src.display())))?;
    let mut track = RawTrack::new(
        0,
        sectors,
        26,
        SECTOR_SIZE,
        Box::new(move |first, _, buf| {
            input.seek(SeekFrom::Start(offset + u64::from(first) * SECTOR_SIZE as u64))?;
            Ok(input.read_exact(buf)?)
        }),
    );
    let written = sector::extract_mpeg(&mut track, out, sectors.into(), job)?;
    if track.bad > 0 {
        let secs = track.bad.div_ceil(75);
        job.log(format!("[WARNING] {}: {} unreadable sectors skipped (about {secs} s of video)", src.display(), track.bad));
    }
    Ok(written)
}

/// `fill` writes an MPEG stream to a temp file and returns its sector count; that becomes `output`.
pub(crate) fn repair_stream(
    output: &Path,
    preset: VideoPreset,
    job: &Job,
    encode_stage: (&str, usize, usize),
    fill: impl FnOnce(&mut BufWriter<File>) -> Result<u64>,
) -> Result<()> {
    let tmp = output.with_extension("xa-part.mpg");
    let mut cleanup = Cleanup::new();
    cleanup.add(&tmp);
    let mut out = BufWriter::with_capacity(1 << 20, File::create(&tmp).at(&tmp)?);
    let written = fill(&mut out)?;
    out.flush().at(&tmp)?;
    drop(out);
    if written == 0 {
        return Err(Error::Parse("No MPEG video sectors found. Is this a raw Video CD (XA) image?".into()));
    }
    job.log(format!("{written} MPEG sectors extracted"));
    job.stage(encode_stage.0, encode_stage.1, encode_stage.2);
    fix_video(&tmp, output, preset, job)
}

/// Join videos in order. Stream copy is instant but needs matching formats; `reencode` normalizes them.
pub fn stitch(inputs: &[PathBuf], output: &Path, reencode: bool, job: &Job) -> Result<()> {
    need_inputs(inputs)?;
    refuse_overwrite(output, inputs)?;
    let list = output.with_extension("concat.txt");
    let mut cleanup = Cleanup::new();
    cleanup.add(&list);
    let mut text = String::new();
    for i in inputs {
        text.push_str(&ffmpeg::concat_line(&std::path::absolute(i).at(i)?));
    }
    std::fs::write(&list, text).at(&list)?;

    let duration = inputs.iter().map(|i| ffmpeg::duration(i)).sum::<Option<f64>>();
    let mut args: Vec<String> = ["-f", "concat", "-safe", "0", "-i"].map(String::from).to_vec();
    args.push(p(&list));
    if reencode {
        args.extend(VideoPreset::Mp4.codec_args(&inputs[0]));
    } else {
        args.extend(["-c".into(), "copy".into()]);
    }
    args.push(p(output));
    ffmpeg::run(Run { args, duration, outputs: vec![output.into()], ..Run::default() }, job)
}

/// Extract the audio track of any media file.
pub fn extract_audio(input: &Path, output: &Path, fmt: AudioFormat, job: &Job) -> Result<()> {
    refuse_overwrite(output, &[input])?;
    let mut args = vec!["-i".into(), p(input), "-vn".into(), "-sn".into(), "-dn".into()];
    args.extend(fmt.codec_args());
    args.push(p(output));
    ffmpeg::run(Run { args, duration: ffmpeg::duration(input), outputs: vec![output.into()], ..Run::default() }, job)
}

const MEDIA_EXTS: [&str; 8] = ["mp4", "mpg", "mpeg", "avi", "mkv", "mov", "wav", "dat"];

/// Extract audio from every media file in `dir`. A failing file is logged and skipped.
pub fn extract_audio_batch(dir: &Path, out_dir: &Path, fmt: AudioFormat, job: &Job) -> Result<Vec<PathBuf>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .at(dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|f| f.extension().is_some_and(|e| MEDIA_EXTS.iter().any(|m| e.eq_ignore_ascii_case(m))))
        .collect();
    files.sort();
    if files.is_empty() {
        return Err(Error::Parse(format!("No media files found in {}", dir.display())));
    }
    std::fs::create_dir_all(out_dir).at(out_dir)?;
    job.each(&files, |i, f| {
        job.stage(format!("{}", f.display()), i + 1, files.len());
        let out = out_dir.join(format!("{}.{}", f.file_stem().unwrap_or_default().to_string_lossy(), fmt.ext()));
        extract_audio(f, &out, fmt, job)?;
        Ok(out)
    })
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};

    /// Windows refuses to read a locked part of a file, just like a scratched part of a disc.
    #[test]
    #[allow(unsafe_code)]
    fn a_scratch_costs_only_the_damaged_sectors() {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn LockFile(file: *mut std::ffi::c_void, low: u32, high: u32, len_low: u32, len_high: u32) -> i32;
        }
        let d = crate::fake_drive::temp_dir("scratch-dat");
        let dat = d.join("AVSEQ01.DAT");
        let mpeg: Vec<u8> = (0..100u8)
            .flat_map(|n| {
                let mut pack = vec![n; sector::XA_PAYLOAD];
                pack[..4].copy_from_slice(&sector::MPEG_PACK);
                pack
            })
            .collect();
        std::fs::write(&dat, crate::fake_drive::windows_dat(&crate::fake_drive::xa_sectors(&mpeg))).unwrap();
        let scratch = File::options().read(true).share_mode(7).open(&dat).unwrap();
        for bad in [30u32, 60] {
            // SAFETY: the handle is open, and closing it at the end of the test releases the lock.
            assert_ne!(unsafe { LockFile(scratch.as_raw_handle(), 44 + bad * SECTOR_SIZE as u32 + 100, 0, 1, 0) }, 0);
        }
        let (job, rx) = crate::job::test_job();
        let mut out = Vec::new();
        assert_eq!(extract_xa(&dat, &mut out, &job).unwrap(), 98);
        let kept: Vec<u8> = out.chunks(sector::XA_PAYLOAD).map(|p| p[4]).collect();
        assert_eq!(kept, (0..100).filter(|n| ![30, 60].contains(n)).collect::<Vec<u8>>());
        assert!(rx.try_iter().any(|e| format!("{e:?}").contains("2 unreadable sectors skipped (about 1 s")));
        drop(scratch);
        std::fs::remove_dir_all(d).unwrap();
    }
}
