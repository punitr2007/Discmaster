//! File conversions on top of ffmpeg: timestamp repair, XA → video, stitch, audio extraction.

use std::fs::File;
use std::io::{BufReader, BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::error::IoAt;
use crate::ffmpeg::{self, Run};
use crate::job::{Cleanup, Job, refuse_overwrite};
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
                "-c:v", "libx264", "-preset", "fast", "-crf", "22", "-pix_fmt", "yuv420p",
                "-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart",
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
    let mut args: Vec<String> = vec!["-fflags".into(), "+genpts+igndts".into(), "-i".into(), p(input)];
    args.extend(["-vf", "setpts=N/FRAME_RATE/TB", "-af", "asetpts=N/SR/TB", "-sn", "-dn"].map(String::from));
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

/// Append the MPEG stream of a raw image or Windows-copied `.DAT` to `out`.
pub(crate) fn extract_xa(src: &Path, out: &mut impl Write, job: &Job) -> Result<u64> {
    let offset = sector::xa_offset(src).unwrap_or(0);
    let mut input = BufReader::with_capacity(1 << 20, File::open(src).at(src)?);
    let len = input.seek(SeekFrom::End(0)).at(src)?;
    input.seek(SeekFrom::Start(offset)).at(src)?;
    sector::extract_mpeg(&mut input, out, len.saturating_sub(offset) / SECTOR_SIZE as u64, job)
}

/// `fill` writes an MPEG stream to a temp file and returns its sector count; that becomes `output`.
pub(crate) fn repair_stream(
    output: &Path, preset: VideoPreset, job: &Job, encode_stage: (&str, usize, usize),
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
        .filter(|f| {
            f.extension().is_some_and(|e| MEDIA_EXTS.iter().any(|m| e.eq_ignore_ascii_case(m)))
        })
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
