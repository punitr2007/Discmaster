//! cdrdao / Brasero `.toc` to `.cue` conversion.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use crate::cue::frames_to_msf;
use crate::error::IoAt;
use crate::job::Job;
use crate::sector::SECTOR_SIZE;
use crate::{Error, Result};

static TRACK_SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"//\s*Track\s+\d+").unwrap());
static MODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"TRACK\s+(\S+)").unwrap());
static DATAFILE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"DATAFILE\s+"([^"]+)"\s+(?:#(\d+)\s+)?[\d:]+\s*//\s*length in bytes:\s*(\d+)"#).unwrap());

/// Convert TOC text to CUE text. Each track becomes one `INDEX 01` at its byte offset.
pub fn to_cue(toc: &str, job: &Job) -> Result<String> {
    let mut datafile: Option<String> = None;
    let mut body = String::new();
    let mut count = 0;
    for (i, block) in TRACK_SPLIT.split(toc).skip(1).enumerate() {
        let num = i + 1;
        count = num;
        let mode = MODE.captures(block).map_or("MODE2_RAW", |c| c.get(1).unwrap().as_str());
        let mut offset = 0u64;
        if let Some(c) = DATAFILE.captures(block) {
            if i == 0 {
                datafile = Some(c[1].to_string());
            }
            offset =
                c.get(2).map_or(Ok(0), |m| m.as_str().parse()).map_err(|_| Error::Parse(format!("Bad offset in track {num}")))?;
        } else {
            job.log(format!("  [Warning] Could not parse DATAFILE line in track {num}"));
        }
        let cue_mode = match mode {
            "MODE1" | "MODE1_RAW" => "MODE1/2352",
            "AUDIO" => "AUDIO",
            _ => "MODE2/2352",
        };
        let msf = frames_to_msf(offset / SECTOR_SIZE as u64);
        let _ = write!(body, "\n  TRACK {num:02} {cue_mode}\n    INDEX 01 {msf}\n");
    }
    if count == 0 {
        return Err(Error::Parse("No tracks found in TOC file.".into()));
    }
    let datafile = datafile.unwrap_or_else(|| "unknown.bin".into());
    Ok(format!("FILE \"{datafile}\" BINARY\n{body}"))
}

/// Convert a `.toc` file; writes next to it as `.cue` unless `cue_path` is given.
pub fn convert(toc_path: &Path, cue_path: Option<&Path>, job: &Job) -> Result<PathBuf> {
    let text = String::from_utf8_lossy(&std::fs::read(toc_path).at(toc_path)?).into_owned();
    let cue = to_cue(&text, job)?;
    let out = cue_path.map_or_else(|| toc_path.with_extension("cue"), Path::to_path_buf);
    std::fs::write(&out, &cue).at(&out)?;
    job.log(format!("Written CUE sheet: {}", out.display()));
    Ok(out)
}
