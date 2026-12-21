//! External tools (ffmpeg, ffprobe, cdparanoia): lookup, spawning, progress, cancel.

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::error::IoAt;
use crate::job::{Cleanup, Job};
use crate::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Ffmpeg,
    Ffprobe,
    Cdparanoia,
}

impl Tool {
    pub const ALL: [Tool; 3] = [Tool::Ffmpeg, Tool::Ffprobe, Tool::Cdparanoia];

    pub fn name(self) -> &'static str {
        match self {
            Tool::Ffmpeg => "ffmpeg",
            Tool::Ffprobe => "ffprobe",
            Tool::Cdparanoia => "cdparanoia",
        }
    }

    /// Bundled copy next to the executable (or in `../lib/discmaster/` inside the AppImage), then `PATH`.
    pub fn find(self) -> Option<PathBuf> {
        let exe = format!("{}{}", self.name(), std::env::consts::EXE_SUFFIX);
        let bundled = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .into_iter()
            .flat_map(|d| [d.join(&exe), d.join("../lib/discmaster").join(&exe)]);
        let on_path = std::env::var_os("PATH")
            .into_iter()
            .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
            .map(|d| d.join(&exe));
        bundled.chain(on_path).find(|p| p.is_file())
    }

    pub fn require(self) -> Result<PathBuf> {
        self.find().ok_or(Error::ToolMissing(self.name()))
    }

    /// Exact install hint for the first-run check.
    pub fn install_hint(self) -> &'static str {
        match (self, cfg!(windows)) {
            (Tool::Cdparanoia, true) => "Not needed on Windows (Audio CDs are read natively).",
            (_, true) => "Place ffmpeg.exe and ffprobe.exe next to DiscMaster, or run: winget install Gyan.FFmpeg",
            (Tool::Cdparanoia, false) => "sudo apt install cdparanoia  |  sudo pacman -S cdparanoia  |  sudo dnf install cdparanoia",
            (_, false) => "sudo apt install ffmpeg  |  sudo pacman -S ffmpeg  |  sudo dnf install ffmpeg",
        }
    }
}

/// A `Command` that never flashes a console window on Windows.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Kills and reaps the child if the run ends early (cancel, error, panic).
pub(crate) struct ChildGuard(pub(crate) Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `out_time_us=…` from `-progress` output, in seconds. `None` for `N/A`, negative or other keys.
fn parse_out_time(line: &str) -> Option<f64> {
    let us: i64 = line.strip_prefix("out_time_us=")?.trim().parse().ok()?;
    #[allow(clippy::cast_precision_loss)] // microseconds of media time
    (us >= 0).then(|| us as f64 / 1e6)
}

/// Shell-style rendering of a command line, for the log and "copy ffmpeg command".
pub fn display_cmd(program: &str, args: &[String]) -> String {
    let quote = |a: &String| {
        if a.is_empty() || a.contains([' ', '\'', '"', '|', '&', ';']) {
            format!("'{}'", a.replace('\'', r"'\''"))
        } else {
            a.clone()
        }
    };
    std::iter::once(program.to_string()).chain(args.iter().map(quote)).collect::<Vec<_>>().join(" ")
}

/// Options for one ffmpeg run.
#[derive(Default)]
pub struct Run<'a> {
    pub args: Vec<String>,
    /// Media duration of the input, for percent and ETA.
    pub duration: Option<f64>,
    /// Output file(s), removed if the run does not succeed.
    pub outputs: Vec<PathBuf>,
    pub current_dir: Option<&'a Path>,
}

/// Run ffmpeg with `-progress` reporting. Honors cancel; cleans up outputs unless it succeeds.
pub fn run(opts: Run<'_>, job: &Job) -> Result<()> {
    let ffmpeg = Tool::Ffmpeg.require()?;
    let mut args: Vec<String> = ["-hide_banner", "-nostdin", "-y", "-progress", "pipe:1", "-nostats"]
        .map(String::from)
        .to_vec();
    args.extend(opts.args);
    job.log(format!("$ {}", display_cmd("ffmpeg", &args)));

    let mut cleanup = Cleanup::new();
    for o in &opts.outputs {
        cleanup.add(o);
    }

    let mut cmd = command(&ffmpeg);
    cmd.args(&args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(d) = opts.current_dir {
        cmd.current_dir(d);
    }
    let mut child = ChildGuard(cmd.spawn().at(&ffmpeg)?);

    let stderr = child.0.stderr.take().expect("piped");
    let tail_thread = std::thread::spawn(move || {
        let mut tail = VecDeque::with_capacity(50);
        for line in BufReader::new(stderr).lines().map_while(std::result::Result::ok) {
            if tail.len() == 50 {
                tail.pop_front();
            }
            tail.push_back(line);
        }
        tail
    });

    // Read progress on a thread so cancel is noticed even while ffmpeg is silent (slow disc reads).
    let stdout = child.0.stdout.take().expect("piped");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(std::result::Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let t0 = Instant::now();
    loop {
        job.check()?; // ChildGuard kills ffmpeg, Cleanup removes partial output
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(line) => {
                if let (Some(t), Some(d)) = (parse_out_time(&line), opts.duration.filter(|d| *d > 0.0)) {
                    job.percent_since(t / d * 100.0, t0);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    let status = child.0.wait().at(&ffmpeg)?;
    let tail = tail_thread.join().unwrap_or_default();
    if !status.success() {
        let tail: Vec<_> = tail.into_iter().collect();
        return Err(Error::ToolFailed { tool: "ffmpeg".into(), stderr_tail: tail.join("\n") });
    }
    job.percent(100.0, None);
    cleanup.keep();
    Ok(())
}

/// `ffprobe -show_format -show_streams` as JSON.
pub fn probe(path: &Path) -> Result<serde_json::Value> {
    let ffprobe = Tool::Ffprobe.require()?;
    let out = command(&ffprobe)
        .args(["-v", "error", "-of", "json", "-show_format", "-show_streams"])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .at(&ffprobe)?;
    if !out.status.success() {
        return Err(Error::ToolFailed {
            tool: "ffprobe".into(),
            stderr_tail: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }
    serde_json::from_slice(&out.stdout).map_err(|e| Error::Parse(format!("ffprobe output: {e}")))
}

/// Media duration in seconds, if ffprobe can tell.
pub fn duration(path: &Path) -> Option<f64> {
    probe(path).ok()?["format"]["duration"].as_str()?.parse().ok()
}

/// Bit rate of the first video stream, in bits/s.
pub fn video_bitrate(path: &Path) -> Option<u64> {
    let p = probe(path).ok()?;
    p["streams"]
        .as_array()?
        .iter()
        .find(|s| s["codec_type"] == "video")?["bit_rate"]
        .as_str()?
        .parse()
        .ok()
        .filter(|b| *b > 0)
}

/// One `file '…'` line for the concat demuxer. Backslash is an escape there, so use `/`.
pub fn concat_line(path: &Path) -> String {
    let p = path.to_string_lossy().replace('\\', "/").replace('\'', r"'\''");
    format!("file '{p}'\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn out_time_ignores_na_negative_and_other_keys() {
        assert_eq!(parse_out_time("out_time_us=N/A"), None);
        assert_eq!(parse_out_time("out_time_us=-23220"), None);
        assert_eq!(parse_out_time("out_time_ms=1000"), None);
        assert_eq!(parse_out_time("progress=continue"), None);
        assert_eq!(parse_out_time("out_time_us=2500000"), Some(2.5));
    }

    #[test]
    fn concat_line_escapes_quote_and_backslash() {
        assert_eq!(concat_line(Path::new(r"C:\v\it's.mp4")), "file 'C:/v/it'\\''s.mp4'\n");
    }

    #[test]
    fn display_cmd_quotes_when_needed() {
        let args = vec!["-i".into(), "a b.mp4".into(), "concat:x|y".into()];
        assert_eq!(display_cmd("ffmpeg", &args), "ffmpeg -i 'a b.mp4' 'concat:x|y'");
    }
}
