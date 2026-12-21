//! CUE sheets: parse, and split a BIN image into per-track files.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use crate::error::IoAt;
use crate::job::{Cleanup, Job, refuse_overwrite};
use crate::sector::{self, SECTOR_SIZE};
use crate::{Error, Result, wav};

const SECTOR_U64: u64 = SECTOR_SIZE as u64;

/// `MM:SS:FF` (75 frames per second) to absolute frames.
pub fn msf_to_frames(msf: &str) -> Result<u64> {
    let bad = || Error::Parse(format!("Invalid MSF format: {msf}"));
    let parts: Vec<u64> = msf.split(':').map(str::parse).collect::<Result<_, _>>().map_err(|_| bad())?;
    let [mm, ss, ff] = parts[..] else { return Err(bad()) };
    Ok((mm * 60 + ss) * 75 + ff)
}

pub fn frames_to_msf(frames: u64) -> String {
    let secs = frames / 75;
    format!("{:02}:{:02}:{:02}", secs / 60, secs % 60, frames % 75)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    pub number: u32,
    /// Upper-cased CUE type, e.g. `AUDIO`, `MODE2/2352`.
    pub kind: String,
    /// The `FILE` this track lives in. INDEX offsets are relative to it.
    pub file: String,
    /// INDEX 01 in frames (0 when absent).
    pub index01: u64,
}

static FILE_QUOTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)^FILE\s+"([^"]+)"\s+\S+"#).unwrap());
static FILE_BARE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^FILE\s+(\S+)\s+\S+").unwrap());
static TRACK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^TRACK\s+(\d+)\s+(\S+)").unwrap());
static INDEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^INDEX\s+(\d+)\s+([\d:]+)").unwrap());

/// Parse CUE text. Supports several `FILE` lines (one BIN per track, as Redump does).
pub fn parse(text: &str) -> Result<Vec<Track>> {
    let mut file: Option<String> = None;
    let mut tracks: Vec<Track> = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(c) = FILE_QUOTED.captures(line).or_else(|| FILE_BARE.captures(line)) {
            file = Some(c[1].to_string());
        } else if let Some(c) = TRACK.captures(line) {
            let file = file.clone().ok_or_else(|| Error::Parse("TRACK appears before any FILE line.".into()))?;
            let number = c[1].parse().map_err(|_| Error::Parse(format!("Bad track number: {line}")))?;
            tracks.push(Track { number, kind: c[2].to_uppercase(), file, index01: 0 });
        } else if let Some(c) = INDEX.captures(line)
            && let Some(t) = tracks.last_mut()
            && c[1].parse::<u32>() == Ok(1)
        {
            t.index01 = msf_to_frames(&c[2])?;
        }
    }
    if tracks.is_empty() {
        return Err(Error::Parse("No tracks found in CUE sheet.".into()));
    }
    Ok(tracks)
}

/// Find `name` next to the CUE; fall back to a case-insensitive match in that folder.
fn resolve(cue_dir: &Path, name: &str) -> Result<PathBuf> {
    let direct = cue_dir.join(name);
    if direct.exists() {
        return Ok(direct);
    }
    fs::read_dir(cue_dir)
        .at(cue_dir)?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.file_name().is_some_and(|f| f.to_string_lossy().eq_ignore_ascii_case(name)))
        .ok_or_else(|| Error::Io { path: direct, source: io::ErrorKind::NotFound.into() })
}

/// Split the BIN image(s) of a CUE sheet into `track_NN.{wav,mpg,bin}` in `out_dir`.
/// AUDIO tracks become WAV; MODE2 tracks become MPEG when `convert_to_mpg` is set; others stay raw.
/// A track ends at the next track's INDEX 01 in the same file, or at the end of its file.
pub fn split(cue_path: &Path, out_dir: &Path, convert_to_mpg: bool, job: &Job) -> Result<Vec<PathBuf>> {
    let text = String::from_utf8_lossy(&fs::read(cue_path).at(cue_path)?).into_owned();
    split_text(&text, cue_path.parent().unwrap_or(Path::new("")), out_dir, convert_to_mpg, job)
}

/// [`split`] for CUE text already in memory; BIN names are looked up in `cue_dir`.
pub fn split_text(text: &str, cue_dir: &Path, out_dir: &Path, convert_to_mpg: bool, job: &Job) -> Result<Vec<PathBuf>> {
    let cue_dir = if cue_dir.as_os_str().is_empty() { Path::new(".") } else { cue_dir };
    let tracks = parse(text)?;

    let mut files: HashMap<&str, (PathBuf, u64)> = HashMap::new();
    for t in &tracks {
        if !files.contains_key(t.file.as_str()) {
            let p = resolve(cue_dir, &t.file)?;
            let len = fs::metadata(&p).at(&p)?.len();
            job.log(format!("BIN: {} ({:.1} MB)", p.display(), len as f64 / 1_048_576.0));
            files.insert(&t.file, (p, len));
        }
    }
    job.log(format!("Found {} tracks in CUE sheet.", tracks.len()));
    fs::create_dir_all(out_dir).at(out_dir)?;

    let mut outputs = Vec::new();
    for (i, t) in tracks.iter().enumerate() {
        job.check()?;
        job.stage(format!("Track {:02}", t.number), i + 1, tracks.len());
        let (bin, bin_len) = &files[t.file.as_str()];
        let end = match tracks.get(i + 1) {
            Some(next) if next.file == t.file => next.index01,
            _ => bin_len / SECTOR_U64,
        };
        if end <= t.index01 {
            job.log(format!("Track {:02}: invalid or zero length. Skipping.", t.number));
            continue;
        }
        let frames = end - t.index01;
        let start = t.index01 * SECTOR_U64;
        job.log(format!("Track {:02}: Type={}, Sectors {}..{} ({frames})", t.number, t.kind, t.index01, end));

        let mut input = BufReader::with_capacity(1 << 20, File::open(bin).at(bin)?);
        input.seek(SeekFrom::Start(start)).at(bin)?;
        let ext = if t.kind == "AUDIO" {
            "wav"
        } else if t.kind.contains("MODE2") && convert_to_mpg {
            "mpg"
        } else {
            "bin"
        };
        let out_path = out_dir.join(format!("track_{:02}.{ext}", t.number));
        refuse_overwrite(&out_path, &files.values().map(|(p, _)| p).collect::<Vec<_>>())?;
        let mut guard = Cleanup::new();
        guard.add(&out_path);
        let mut out = BufWriter::with_capacity(1 << 20, File::create(&out_path).at(&out_path)?);

        match ext {
            "wav" => {
                let avail = bin_len.saturating_sub(start).min(frames * SECTOR_U64);
                out.write_all(&wav::cd_header(avail)?).at(&out_path)?;
                io::copy(&mut input.take(avail), &mut out).at(&out_path)?;
            }
            "mpg" => {
                let n = sector::extract_mpeg(&mut input, &mut out, frames, job)?;
                job.log(format!("  -> {n} video sectors extracted"));
            }
            _ => {
                io::copy(&mut input.take(frames * SECTOR_U64), &mut out).at(&out_path)?;
            }
        }
        out.flush().at(&out_path)?;
        guard.keep();
        job.log(format!("  -> {}", out_path.display()));
        outputs.push(out_path);
        job.percent(100.0, None);
    }
    job.log("Split complete.");
    Ok(outputs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msf_round_trip() {
        for f in [0, 1, 74, 75, 4500, 333_000] {
            assert_eq!(msf_to_frames(&frames_to_msf(f)).unwrap(), f);
        }
        assert_eq!(msf_to_frames("01:02:03").unwrap(), (60 + 2) * 75 + 3);
        assert!(msf_to_frames("01:02").is_err());
        assert!(msf_to_frames("aa:02:03").is_err());
    }

    #[test]
    fn parses_pregap_quoted_bare_and_crlf() {
        let cue = "file \"My Disc.bin\" BINARY\r\n  TRACK 01 mode2/2352\r\n    INDEX 01 00:00:00\r\n  \
                   TRACK 02 AUDIO\r\n    INDEX 00 00:10:00\r\n    INDEX 01 00:12:00\r\n\
                   FILE other.bin BINARY\n TRACK 3 AUDIO\n INDEX 01 00:00:02\n";
        let t = parse(cue).unwrap();
        assert_eq!(t.len(), 3);
        assert_eq!((t[0].file.as_str(), t[0].kind.as_str()), ("My Disc.bin", "MODE2/2352"));
        assert_eq!(t[1].index01, 12 * 75, "INDEX 00 pregap must not move INDEX 01");
        assert_eq!((t[2].file.as_str(), t[2].number, t[2].index01), ("other.bin", 3, 2));
    }

    #[test]
    fn rejects_track_without_file_and_empty() {
        assert!(parse("TRACK 01 AUDIO\nINDEX 01 00:00:00").is_err());
        assert!(parse("FILE \"a.bin\" BINARY\n").is_err());
    }
}
