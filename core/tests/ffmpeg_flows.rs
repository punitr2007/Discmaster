//! End-to-end flows against the real ffmpeg. Skipped when ffmpeg/ffprobe are not installed.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use discmaster_core::convert::{self, AudioFormat, VideoPreset};
use discmaster_core::ffmpeg::{self, Tool};
use discmaster_core::rip::{self, DiscKind};
use discmaster_core::sector::{CD_SYNC, SECTOR_SIZE, XA_PAYLOAD};
use discmaster_core::{Error, Job};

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
    let d = std::env::temp_dir().join(format!("dm-ff-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// NTSC Video CD-style MPEG-1 program stream (2324-byte packs).
fn make_vcd_mpg(path: &Path, secs: u32) {
    let ok = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!("testsrc=duration={secs}:size=352x240:rate=30000/1001"))
        .args(["-f", "lavfi", "-i"])
        .arg(format!("sine=duration={secs}:sample_rate=44100"))
        .args(["-target", "ntsc-vcd"])
        .arg(path)
        .status()
        .unwrap()
        .success();
    assert!(ok, "could not create test clip");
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

#[test]
fn xa_image_to_mp4() {
    if !have_tools() {
        return;
    }
    let d = dir("xa");
    let mpg = d.join("v.mpg");
    make_vcd_mpg(&mpg, 2);
    // Wrap each 2324-byte pack into a raw Mode 2 Form 2 sector, as a VCD BIN dump stores it.
    let data = std::fs::read(&mpg).unwrap();
    let mut img = Vec::new();
    for chunk in data.chunks(XA_PAYLOAD) {
        let mut s = vec![0u8; SECTOR_SIZE];
        s[..12].copy_from_slice(&CD_SYNC);
        s[15] = 2;
        s[18] = 0x64;
        s[22] = 0x64;
        s[24..24 + chunk.len()].copy_from_slice(chunk);
        img.extend(s);
    }
    // The same track as Windows copies it from the disc: a 44-byte RIFF/CDXA header, then the sectors.
    let mut riff = b"RIFF\0\0\0\0CDXAfmt \x10\0\0\0".to_vec();
    riff.resize(44, 0);
    riff.extend(&img);
    std::fs::create_dir_all(d.join("disc/MPEGAV")).unwrap();
    std::fs::write(d.join("disc/MPEGAV/AVSEQ01.DAT"), riff).unwrap();
    let bin = d.join("track.bin");
    std::fs::write(&bin, img).unwrap();
    let out = d.join("track.mp4");
    let (j, _) = job();
    convert::xa_to_video(std::slice::from_ref(&bin), &out, VideoPreset::Mp4, &j).unwrap();
    assert_eq!(dims(&out), (352, 240));
    assert!(!out.with_extension("xa-part.mpg").exists(), "temp stream must be cleaned up");

    let ripped = rip::rip_disc(DiscKind::Vcd, Some(&d.join("disc")), None, &d.join("out"), VideoPreset::Mp4, AudioFormat::Mp3, &j).unwrap();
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
