//! Make a fake disc to try DiscMaster without a drive:
//!   cargo run -p discmaster-core --features fake-drive --example fake-disc -- vcd|audio|dvd FOLDER

use std::path::Path;

use discmaster_core::fake_drive as fake;

/// `secs` seconds of a stereo tone, in whole sectors.
fn tone(hz: f64, secs: u32) -> Vec<u8> {
    (0..secs * 44_100)
        .flat_map(|i| {
            let v = (f64::from(i) * hz * std::f64::consts::TAU / 44_100.0).sin() * 8000.0;
            let s = (v as i16).to_le_bytes();
            [s[0], s[1], s[0], s[1]]
        })
        .collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [kind, dir] = &args[..] else { return Err("usage: fake-disc vcd|audio|dvd FOLDER".into()) };
    let dir = std::path::absolute(dir)?;
    if dir.exists() {
        return Err(format!("{} already exists", dir.display()).into());
    }
    let clip = |target, secs| fake::clip(target, secs).ok_or("ffmpeg is needed to make a video disc");
    match kind.as_str() {
        "audio" => fake::audio_cd(&dir, &[tone(440.0, 10), tone(660.0, 8), tone(880.0, 6)])?,
        "vcd" => fake::video_cd(&dir, &[clip("ntsc-vcd", 20)?, clip("ntsc-vcd", 10)?])?,
        "dvd" => {
            let video_ts = Path::new(&dir).join("files/VIDEO_TS");
            std::fs::create_dir_all(&video_ts)?;
            std::fs::write(video_ts.join("VTS_01_1.VOB"), clip("ntsc-dvd", 20)?)?;
        }
        _ => return Err(format!("unknown disc type: {kind}").into()),
    }
    println!("Fake disc ready. Set DISCMASTER_FAKE_DRIVE={} and run DiscMaster with --features fake-drive.", dir.display());
    Ok(())
}
