//! End-to-end flows against the real ffmpeg. Skipped when ffmpeg/ffprobe are not installed.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use discmaster_core::convert::{self, AudioFormat, VideoPreset};
use discmaster_core::fake_drive as fake;
use discmaster_core::ffmpeg::{self, Tool};
use discmaster_core::rip::{self, DiscKind};
use discmaster_core::{Error, Job, ProgressEvent};

fn have_tools() -> bool {
    Tool::Ffmpeg.find().is_some() && Tool::Ffprobe.find().is_some()
}

fn job() -> (Job, Arc<AtomicBool>) {
    let (tx, rx) = mpsc::channel();
    std::mem::forget(rx);
    let cancel = Arc::new(AtomicBool::new(false));
    (Job::new(tx, cancel.clone()), cancel)
}

fn dir(name: &str) -> PathBuf {
    fake::temp_dir(&format!("ff-{name}"))
}

/// NTSC Video CD-style MPEG-1 program stream (2324-byte packs).
fn make_vcd_mpg(path: &Path, secs: u32) {
    std::fs::write(path, fake::clip("ntsc-vcd", secs).unwrap()).unwrap();
}

fn dims(path: &Path) -> (u64, u64) {
    let p = ffmpeg::probe(path).unwrap();
    let v = p["streams"].as_array().unwrap().iter().find(|s| s["codec_type"] == "video").unwrap();
    (v["width"].as_u64().unwrap(), v["height"].as_u64().unwrap())
}

#[test]
fn fix_keeps_ntsc_resolution_and_extracts_audio() {
    if !have_tools() {
        return;
    }
    let d = dir("fix");
    let src = d.join("in.mpg");
    make_vcd_mpg(&src, 2);
    let (j, _) = job();
    for preset in [VideoPreset::Mp4, VideoPreset::Mpeg1] {
        let out = d.join(format!("out.{}", preset.ext()));
        convert::fix_video(&src, &out, preset, &j).unwrap();
        assert_eq!(dims(&out), (352, 240), "{preset:?} must not rescale NTSC");
    }
    let mp3 = d.join("a.mp3");
    convert::extract_audio(&src, &mp3, AudioFormat::Mp3, &j).unwrap();
    assert!(ffmpeg::duration(&mp3).unwrap() > 1.5);
}

#[test]
fn stitch_copy_joins_in_order() {
    if !have_tools() {
        return;
    }
    let d = dir("stitch");
    let (a, b) = (d.join("it's a.mpg"), d.join("b.mpg"));
    make_vcd_mpg(&a, 2);
    make_vcd_mpg(&b, 2);
    let out = d.join("joined.mpg");
    let (j, _) = job();
    convert::stitch(&[a, b], &out, false, &j).unwrap();
    let dur = ffmpeg::duration(&out).unwrap();
    assert!((3.5..4.6).contains(&dur), "duration {dur}");
    assert!(!out.with_extension("concat.txt").exists(), "concat list must be cleaned up");
}

/// The missing clip stands in for a disc that cannot be read any further: ffmpeg reports success for both.
#[test]
fn a_result_that_is_cut_short_is_kept_with_a_warning() {
    if !have_tools() {
        return;
    }
    let d = dir("short");
    let a = d.join("a.mpg");
    make_vcd_mpg(&a, 2);
    let out = d.join("joined.mpg");
    let (tx, rx) = mpsc::channel();
    let j = Job::new(tx, Arc::default());
    let warnings = || {
        rx.try_iter()
            .filter(|e| matches!(e, ProgressEvent::Log { line } if line.contains("[WARNING] The source could not be read")))
            .count()
    };
    convert::stitch(&[a.clone(), d.join("missing.mpg")], &out, false, &j).unwrap();
    assert!(out.exists());
    assert_eq!(warnings(), 1);
    convert::stitch(&[a.clone(), a], &out, false, &j).unwrap();
    assert_eq!(warnings(), 0, "a complete result has no warning");
}

/// A scratch can change the picture size in one MPEG header. That must not shorten the video.
#[test]
fn a_damaged_picture_size_keeps_sound_and_picture_together() {
    if !have_tools() {
        return;
    }
    let d = dir("size");
    let mut mpeg = fake::clip("ntsc-vcd", 6).unwrap();
    let headers: Vec<usize> = (0..mpeg.len() - 7).filter(|&i| mpeg[i..i + 7] == [0, 0, 1, 0xB3, 0x16, 0, 0xF0]).collect();
    mpeg[headers[headers.len() / 2] + 4] = 0x15; // 352 becomes 336
    let (src, out) = (d.join("in.mpg"), d.join("out.mp4"));
    std::fs::write(&src, mpeg).unwrap();
    convert::fix_video(&src, &out, VideoPreset::Mp4, &job().0).unwrap();
    let p = ffmpeg::probe(&out).unwrap();
    let secs: Vec<f64> =
        p["streams"].as_array().unwrap().iter().map(|s| s["duration"].as_str().unwrap().parse().unwrap()).collect();
    assert!((secs[0] - secs[1]).abs() < 0.5, "video and audio last {secs:?} s");
    assert_eq!(dims(&out), (352, 240));
}

#[test]
fn xa_image_to_mp4() {
    if !have_tools() {
        return;
    }
    let d = dir("xa");
    let mpg = d.join("v.mpg");
    make_vcd_mpg(&mpg, 2);
    let img = fake::xa_sectors(&std::fs::read(&mpg).unwrap());
    let riff = fake::windows_dat(&img);
    std::fs::create_dir_all(d.join("disc/MPEGAV")).unwrap();
    std::fs::write(d.join("disc/MPEGAV/AVSEQ01.DAT"), riff).unwrap();
    let bin = d.join("track.bin");
    std::fs::write(&bin, img).unwrap();
    let out = d.join("track.mp4");
    let (j, _) = job();
    convert::xa_to_video(std::slice::from_ref(&bin), &out, VideoPreset::Mp4, &j).unwrap();
    assert_eq!(dims(&out), (352, 240));
    assert!(!out.with_extension("xa-part.mpg").exists(), "temp stream must be cleaned up");

    let ripped =
        rip::rip_disc(DiscKind::Vcd, Some(&d.join("disc")), None, &d.join("out"), VideoPreset::Mp4, AudioFormat::Mp3, &j)
            .unwrap();
    assert_eq!(std::fs::read(&ripped[0]).unwrap(), std::fs::read(&out).unwrap(), "a .DAT and a raw image give the same video");
}

#[test]
fn cancel_mid_encode_removes_output() {
    if !have_tools() {
        return;
    }
    let d = dir("cancel");
    let src = d.join("long.mpg");
    make_vcd_mpg(&src, 120);
    let out = d.join("out.mp4");
    let (j, cancel) = job();
    let worker = {
        let (src, out) = (src.clone(), out.clone());
        std::thread::spawn(move || convert::fix_video(&src, &out, VideoPreset::Mp4, &j))
    };
    std::thread::sleep(Duration::from_millis(700));
    cancel.store(true, Ordering::Relaxed);
    let r = worker.join().unwrap();
    assert!(matches!(r, Err(Error::Cancelled)), "{r:?}");
    assert!(!out.exists(), "partial output must be deleted");
}

#[test]
fn output_equal_to_input_is_refused_and_source_survives() {
    let d = dir("same");
    let f = d.join("only copy.wav");
    std::fs::write(&f, b"precious").unwrap();
    let (j, _) = job();
    let list = [f.clone(), d.join("b.wav")];
    assert!(convert::fix_video(&f, &f, VideoPreset::Mp4, &j).is_err());
    assert!(convert::extract_audio(&f, &f, AudioFormat::Wav, &j).is_err());
    assert!(convert::stitch(&list, &f, true, &j).is_err());
    assert!(convert::xa_to_video(&list, &f, VideoPreset::Mp4, &j).is_err());
    let _ = convert::extract_audio_batch(&d, &d, AudioFormat::Wav, &j);
    assert_eq!(std::fs::read(&f).unwrap(), b"precious");
}
