//! `discmaster` command line. Progress on stderr, output paths on stdout; `--json` prints one event per line.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

use anyhow::Context;
use clap::{Parser, Subcommand, ValueEnum};
use discmaster_core::convert::{self, AudioFormat, VideoPreset};
use discmaster_core::rip::{self, DiscKind};
use discmaster_core::{Error, Job, ProgressEvent, Result, cue, data, drives, ffmpeg, files, launcher, map, toc};

/// Rip and recover Video CD, DVD and Audio CD. Existing output files are overwritten.
#[derive(Parser)]
#[command(name = "discmaster", version)]
struct Cli {
    /// Print machine-readable JSON on stdout (jobs print one event per line).
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List optical drives.
    Drives,
    /// Rip a disc. DRIVE is a device (/dev/sr0, D:) or a mounted disc folder.
    Rip {
        drive: String,
        #[arg(long = "type", value_enum, default_value_t = Kind::Auto)]
        kind: Kind,
        /// Video format for Video CDs (DVDs always become MP4).
        #[arg(long, value_enum, default_value_t = Video::Mp4)]
        video: Video,
        /// Audio format for Audio CDs.
        #[arg(short, long, value_enum, default_value_t = Audio::Mp3)]
        format: Audio,
        /// Output folder.
        #[arg(short, long)]
        out: PathBuf,
    },
    /// Split a BIN/CUE image into tracks (audio to WAV, Video CD to MPEG).
    Split {
        cue: PathBuf,
        /// Output folder.
        #[arg(short, long)]
        out: PathBuf,
        /// Keep MODE2 tracks as raw .bin instead of extracting MPEG.
        #[arg(long)]
        raw: bool,
    },
    /// Convert a cdrdao/Brasero .toc to .cue.
    Toc2cue {
        toc: PathBuf,
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Turn raw Video CD (XA) images into one repaired video.
    Xa {
        #[arg(required = true)]
        inputs: Vec<PathBuf>,
        #[arg(short, long)]
        out: PathBuf,
        #[arg(long, value_enum, default_value_t = Video::Mp4)]
        video: Video,
    },
    /// Repair the timestamps of a stuttering or out-of-sync video.
    Fix {
        input: PathBuf,
        #[arg(short, long)]
        out: PathBuf,
        #[arg(long, value_enum, default_value_t = Video::Mp4)]
        video: Video,
    },
    /// Join videos in the given order.
    Stitch {
        #[arg(required = true, num_args = 2..)]
        inputs: Vec<PathBuf>,
        #[arg(short, long)]
        out: PathBuf,
        /// Re-encode to H.264/AAC (needed when clips differ in size or codec).
        #[arg(long)]
        reencode: bool,
    },
    /// Extract audio from a file, or from every media file in a folder.
    Audio {
        input: PathBuf,
        /// Output file, or output folder when INPUT is a folder.
        #[arg(short, long)]
        out: PathBuf,
        #[arg(short, long, value_enum, default_value_t = Audio::Mp3)]
        format: Audio,
    },
    /// Add DiscMaster to the app menu (Start menu on Windows). Run it again after moving the program.
    Install,
    /// Open the drive tray (on Linux the disc is unmounted first).
    Eject { drive: String },
    /// Time how fast the drive reads the disc in it (data CDs, DVDs and, on Linux, Video CDs).
    Speed { drive: String },
    /// List the files on a disc or in an ISO image, biggest first.
    Files {
        /// A drive, or an .iso file.
        source: String,
        /// How many folder levels to show.
        #[arg(long, default_value_t = 2)]
        depth: u8,
    },
    /// Show where the data sits on the disc; with --scan, also which parts read slowly or not at all.
    Map {
        drive: String,
        /// Read the whole disc and time every part.
        #[arg(long)]
        scan: bool,
    },
    /// Show ffprobe stream information as JSON.
    Probe { file: PathBuf },
}

#[derive(Clone, Copy, ValueEnum)]
enum Kind {
    Auto,
    Vcd,
    Dvd,
    Cd,
    /// Save the disc as an ISO image.
    Data,
}

#[derive(Clone, Copy, ValueEnum)]
enum Video {
    Mp4,
    Mpeg1,
}

#[derive(Clone, Copy, ValueEnum)]
enum Audio {
    Mp3,
    Wav,
    Flac,
    Aac,
}

impl From<Video> for VideoPreset {
    fn from(v: Video) -> Self {
        match v {
            Video::Mp4 => Self::Mp4,
            Video::Mpeg1 => Self::Mpeg1,
        }
    }
}

impl From<Audio> for AudioFormat {
    fn from(a: Audio) -> Self {
        match a {
            Audio::Mp3 => Self::Mp3,
            Audio::Wav => Self::Wav,
            Audio::Flac => Self::Flac,
            Audio::Aac => Self::Aac,
        }
    }
}

/// (mount point, device) for a drive argument.
fn resolve_drive(arg: &str) -> (Option<PathBuf>, Option<String>) {
    let same = |s: &str| s.trim_end_matches(['\\', '/']).eq_ignore_ascii_case(arg.trim_end_matches(['\\', '/']));
    let known =
        drives::list().into_iter().find(|d| same(&d.device) || d.mount.as_ref().is_some_and(|m| same(&m.to_string_lossy())));
    match known {
        Some(d) => (d.mount, Some(d.device)),
        None if Path::new(arg).is_dir() => (Some(arg.into()), None),
        None => (None, Some(arg.into())),
    }
}

fn rip_cmd(drive: &str, kind: Kind, video: Video, fmt: Audio, out: &Path, job: &Job) -> Result<Vec<PathBuf>> {
    #[allow(unused_mut)]
    let (mut mount, device) = resolve_drive(drive);
    #[cfg(not(windows))]
    if let (None, Some(dev), false) = (&mount, &device, matches!(kind, Kind::Cd))
        && rip::detect(None, Some(dev)).is_none()
        && drives::mount(dev).is_ok()
    {
        mount = resolve_drive(drive).0;
    }
    let kind = match kind {
        Kind::Vcd => DiscKind::Vcd,
        Kind::Dvd => DiscKind::Dvd,
        Kind::Cd => DiscKind::AudioCd,
        Kind::Data => DiscKind::Data,
        Kind::Auto => rip::detect(mount.as_deref(), device.as_deref()).map(|d| d.kind).ok_or_else(|| {
            Error::Parse(format!(
                "Could not recognise a disc in {drive}. Check that a Video CD or DVD is mounted, or use --type vcd|dvd|cd."
            ))
        })?,
    };
    rip::rip_disc(kind, mount.as_deref(), device.as_deref(), out, video.into(), fmt.into(), job)
}

#[allow(clippy::cast_precision_loss)] // display only
fn human(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 30 => format!("{:.2} GB", b as f64 / f64::from(1u32 << 30)),
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / f64::from(1u32 << 20)),
        b => format!("{:.0} KB", b as f64 / 1024.0),
    }
}

fn show_tree(node: &files::Node, indent: &str, depth: u8) {
    for c in node.children.iter().take(12) {
        println!("{indent}{:>10}  {}{}", human(c.size), c.name, if c.dir { "/" } else { "" });
        if c.dir && depth > 1 {
            show_tree(c, &format!("{indent}  "), depth - 1);
        }
    }
    if node.children.len() > 12 {
        println!("{indent}{:>10}  and {} more", "", node.children.len() - 12);
    }
}

/// Run `op` on a worker thread and print its events until it finishes.
fn run_job(json: bool, cancel: &Arc<AtomicBool>, op: impl FnOnce(&Job) -> Result<Vec<PathBuf>> + Send + 'static) -> ExitCode {
    let (tx, rx) = mpsc::channel();
    let job = Job::new(tx, cancel.clone());
    std::thread::spawn(move || job.finish(&op(&job)));

    let mut code = ExitCode::FAILURE;
    let mut percent_shown = false;
    for ev in rx {
        match &ev {
            ProgressEvent::Done { .. } => code = ExitCode::SUCCESS,
            ProgressEvent::Failed { .. } if cancel.load(Ordering::Relaxed) => code = ExitCode::from(130),
            _ => {}
        }
        if json {
            println!("{}", serde_json::to_string(&ev).expect("events are plain data"));
            continue;
        }
        if let ProgressEvent::Percent { pct, eta_secs } = ev {
            let eta = eta_secs.map(|s| format!("  ETA {}:{:02}", s / 60, s % 60)).unwrap_or_default();
            eprint!("\r  {pct:5.1}%{eta}    ");
            let _ = std::io::stderr().flush();
            percent_shown = true;
            continue;
        }
        if std::mem::take(&mut percent_shown) {
            eprintln!();
        }
        match ev {
            ProgressEvent::Stage { name, idx, total } => eprintln!("[{idx}/{total}] {name}"),
            ProgressEvent::Log { line } => eprintln!("{line}"),
            ProgressEvent::Failed { error } => eprintln!("error: {error}"),
            ProgressEvent::Done { outputs } => outputs.iter().for_each(|o| println!("{}", o.display())),
            ProgressEvent::Percent { .. } => {}
        }
    }
    code
}

fn main() -> anyhow::Result<ExitCode> {
    let Cli { json, cmd } = Cli::parse();
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    // The default Ctrl+C kills us without unwinding, so ffmpeg and partial files would be left behind.
    ctrlc::set_handler(move || {
        if flag.swap(true, Ordering::Relaxed) {
            std::process::exit(130);
        }
        eprintln!("\nCancelling... (press Ctrl+C again to quit at once)");
    })
    .context("installing the Ctrl+C handler")?;

    Ok(match cmd {
        Cmd::Drives => {
            let list = drives::list();
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else if list.is_empty() {
                eprintln!("No optical drives found.");
            } else {
                for d in list {
                    let mount = d.mount.map_or("not mounted".into(), |m| m.display().to_string());
                    println!("{}\t{}\t{mount}", d.device, d.name);
                }
            }
            ExitCode::SUCCESS
        }
        Cmd::Files { source, depth } => {
            let source = if Path::new(&source).is_file() { source } else { resolve_drive(&source).1.unwrap_or(source) };
            let tree = files::tree(&source)?;
            println!("{} files, {}", tree.count_files(), human(tree.size));
            show_tree(&tree, "  ", depth);
            ExitCode::SUCCESS
        }
        Cmd::Map { drive, scan } => {
            let device = resolve_drive(&drive).1.unwrap_or(drive);
            let m = map::layout(&device)?;
            println!(
                "{} sectors used of a standard {} sectors ({:.0}%), out to {:.1} mm",
                m.used,
                m.capacity,
                f64::from(m.used) * 100.0 / f64::from(m.capacity),
                m.radius_mm(m.used)
            );
            for r in &m.regions {
                println!("  {}: {:.1} to {:.1} mm", r.name, m.radius_mm(r.start), m.radius_mm(r.end));
            }
            if !scan {
                return Ok(ExitCode::SUCCESS);
            }
            let s = map::Scan::new(&m);
            let (mm, ss) = (m.clone(), s.clone());
            let code = run_job(json, &cancel, move |j| map::scan(&device, &mm, &ss, j).map(|()| Vec::new()));
            // Results by ring, inner to outer.
            let cells = s.cells.lock().map(|c| c.clone()).unwrap_or_default();
            let (inner, outer) = (m.inner_mm(), m.radius_mm(m.used));
            for z in 0..10u8 {
                let (a, b) = (inner + (outer - inner) * f32::from(z) / 10.0, inner + (outer - inner) * f32::from(z + 1) / 10.0);
                let (s0, s1) = (m.sector_at(a) / s.cell, m.sector_at(b).div_ceil(s.cell));
                let ring: Vec<_> = cells.iter().skip(s0 as usize).take((s1 - s0) as usize).collect();
                let n = |h| ring.iter().filter(|c| ***c == h).count();
                println!(
                    "  {a:4.1}-{b:4.1} mm: {} fine, {} slow, {} unreadable",
                    n(map::Health::Good),
                    n(map::Health::Slow),
                    n(map::Health::Unreadable)
                );
            }
            code
        }
        Cmd::Speed { drive } => {
            let device = resolve_drive(&drive).1.unwrap_or(drive);
            run_job(json, &cancel, move |j| data::speed_test(&device, j).map(|_| Vec::new()))
        }
        Cmd::Eject { drive } => {
            drives::eject(&resolve_drive(&drive).1.unwrap_or(drive))?;
            ExitCode::SUCCESS
        }
        Cmd::Install => {
            println!("{}", launcher::install()?.display());
            ExitCode::SUCCESS
        }
        Cmd::Probe { file } => {
            println!("{}", serde_json::to_string_pretty(&ffmpeg::probe(&file)?)?);
            ExitCode::SUCCESS
        }
        Cmd::Rip { drive, kind, video, format, out } => {
            run_job(json, &cancel, move |j| rip_cmd(&drive, kind, video, format, &out, j))
        }
        Cmd::Split { cue, out, raw } => run_job(json, &cancel, move |j| cue::split(&cue, &out, !raw, j)),
        Cmd::Toc2cue { toc, out } => run_job(json, &cancel, move |j| Ok(vec![toc::convert(&toc, out.as_deref(), j)?])),
        Cmd::Xa { inputs, out, video } => run_job(json, &cancel, move |j| {
            convert::xa_to_video(&inputs, &out, video.into(), j)?;
            Ok(vec![out])
        }),
        Cmd::Fix { input, out, video } => run_job(json, &cancel, move |j| {
            convert::fix_video(&input, &out, video.into(), j)?;
            Ok(vec![out])
        }),
        Cmd::Stitch { inputs, out, reencode } => run_job(json, &cancel, move |j| {
            convert::stitch(&inputs, &out, reencode, j)?;
            Ok(vec![out])
        }),
        Cmd::Audio { input, out, format } => run_job(json, &cancel, move |j| {
            if input.is_dir() {
                return convert::extract_audio_batch(&input, &out, format.into(), j);
            }
            convert::extract_audio(&input, &out, format.into(), j)?;
            Ok(vec![out])
        }),
    })
}
