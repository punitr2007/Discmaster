//! Ripping from a fake drive, including damaged and removed discs. No hardware needed.

use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

use discmaster_core::convert::{AudioFormat, VideoPreset};
use discmaster_core::fake_drive as fake;
use discmaster_core::rip::{self, Disc, DiscKind};
use discmaster_core::{Error, Job, ProgressEvent, Result, cdda, ffmpeg};

const SECTOR: usize = 2352;

/// Audio whose every sector is different and never silent.
fn pcm(sectors: usize, seed: usize) -> Vec<u8> {
    (0..sectors * SECTOR).map(|i| ((i / SECTOR * 7 + i % 13 + seed) % 255) as u8 + 1).collect()
}

/// Rip the fake disc the way the app does. Returns the result and the log.
fn rip(dir: &Path, audio: AudioFormat) -> (Result<Vec<PathBuf>>, Vec<String>) {
    let drive = fake::drive(dir);
    let disc = rip::detect(drive.mount.as_deref(), Some(&drive.device)).expect("disc is recognised");
    let (tx, rx) = mpsc::channel();
    let job = Job::new(tx, Arc::default());
    let out = dir.join("out");
    let r = rip::rip_disc(disc.kind, drive.mount.as_deref(), Some(&drive.device), &out, VideoPreset::Mp4, audio, &job);
    let log = rx.try_iter().filter_map(|e| if let ProgressEvent::Log { line } = e { Some(line) } else { None }).collect();
    (r, log)
}

fn samples(wav: &Path) -> Vec<u8> {
    let b = std::fs::read(wav).unwrap();
    assert_eq!(&b[..4], b"RIFF");
    b[44..].to_vec()
}

fn warnings(log: &[String]) -> Vec<&String> {
    log.iter().filter(|l| l.starts_with("[WARNING]")).collect()
}

#[test]
fn audio_cd_is_copied_exactly() {
    let d = fake::temp_dir("fake-audio");
    let tracks = [pcm(90, 1), pcm(41, 2), pcm(5, 3)]; // not multiples of the read size
    fake::audio_cd(&d, &tracks).unwrap();
    let drive = fake::drive(&d);
    assert_eq!(rip::detect(None, Some(&drive.device)), Some(Disc { kind: DiscKind::AudioCd, tracks: 3, bytes: 0 }));
    let toc = cdda::read_toc(&drive.device).unwrap();
    assert_eq!(
        toc.iter().map(|t| (t.number, t.start_lba, t.sectors)).collect::<Vec<_>>(),
        [(1, 0, 90), (2, 90, 41), (3, 131, 5)]
    );

    let (files, log) = rip(&d, AudioFormat::Wav);
    let files = files.unwrap();
    assert!(warnings(&log).is_empty(), "{log:?}");
    for (file, want) in files.iter().zip(&tracks) {
        assert!(samples(file) == *want, "{} differs from the disc", file.display());
    }
}

#[test]
fn scratches_cost_only_the_damaged_sectors() {
    let d = fake::temp_dir("fake-scratch");
    let mut want = pcm(90, 1);
    fake::audio_cd(&d, std::slice::from_ref(&want)).unwrap();
    std::fs::write(d.join("faults"), "flaky 7 3\nbad 25\nbad 60\n").unwrap();
    for bad in [25, 60] {
        want[bad * SECTOR..(bad + 1) * SECTOR].fill(0);
    }
    let (files, log) = rip(&d, AudioFormat::Wav);
    assert!(samples(&files.unwrap()[0]) == want, "only sectors 25 and 60 may be silent; 7 is readable on retry");
    assert_eq!(warnings(&log).len(), 1);
    assert!(warnings(&log)[0].contains("2 unreadable sectors"), "{log:?}");
}

#[test]
fn removing_the_disc_is_reported_and_leaves_no_broken_file() {
    let d = fake::temp_dir("fake-removed");
    fake::audio_cd(&d, &[pcm(90, 1), pcm(90, 2)]).unwrap();
    std::fs::write(d.join("faults"), "removed-at 30").unwrap();
    assert!(rip(&d, AudioFormat::Wav).0.is_err(), "silence must not pass for a rip");
    assert_eq!(std::fs::read_dir(d.join("out")).unwrap().count(), 0);

    // Pulled out during track 2: track 1 is kept.
    std::fs::write(d.join("faults"), "removed-at 120").unwrap();
    let (files, log) = rip(&d, AudioFormat::Wav);
    assert_eq!(files.unwrap(), [d.join("out/Track_01.wav")]);
    assert_eq!(warnings(&log).len(), 1);
    assert_eq!(std::fs::read_dir(d.join("out")).unwrap().count(), 1);
}

#[test]
fn video_cd_is_ripped_with_and_without_damage() {
    let Some(mpeg) = fake::clip("ntsc-vcd", 3) else { return };
    let d = fake::temp_dir("fake-vcd");
    fake::video_cd(&d, &[mpeg.clone(), mpeg]).unwrap();
    // Linux reads sectors from the drive; Windows reads the .DAT files, which have no fake faults.
    if cfg!(not(windows)) {
        std::fs::write(d.join("faults"), "bad 60\nbad 61\n").unwrap();
    }
    let (files, log) = rip(&d, AudioFormat::Mp3);
    let files = files.unwrap();
    assert_eq!(files.len(), 2);
    for f in &files {
        let secs = ffmpeg::duration(f).unwrap();
        assert!((2.7..3.3).contains(&secs), "{} lasts {secs} s", f.display());
    }
    let expected = usize::from(cfg!(not(windows)));
    assert_eq!(warnings(&log).iter().filter(|w| w.contains("2 unreadable sectors")).count(), expected, "{log:?}");
}

#[test]
fn copy_protected_dvd_is_refused() {
    let d = fake::temp_dir("fake-css");
    let video_ts = d.join("files/VIDEO_TS");
    std::fs::create_dir_all(&video_ts).unwrap();
    let mut pack = vec![0u8; 2048];
    pack[..14].copy_from_slice(&[0, 0, 1, 0xBA, 0x44, 0, 4, 0, 4, 1, 1, 0x89, 0xC3, 0xF8]);
    pack[14..21].copy_from_slice(&[0, 0, 1, 0xE0, 0x07, 0xEC, 0x90]); // scrambled video packet
    std::fs::write(video_ts.join("VTS_01_1.VOB"), pack).unwrap();
    assert!(matches!(rip(&d, AudioFormat::Mp3).0, Err(Error::EncryptedDvd)));
}

/// Discs burnt on Windows often lock their own folders (`dr--r--r--`); Linux then refuses every file.
#[cfg(unix)]
#[test]
fn locked_disc_folders_are_remounted_readable() {
    use std::os::unix::fs::PermissionsExt;
    let d = fake::temp_dir("fake-locked");
    let video_ts = d.join("files/VIDEO_TS");
    std::fs::create_dir_all(&video_ts).unwrap();
    let mut pack = vec![0u8; 2048];
    pack[..14].copy_from_slice(&[0, 0, 1, 0xBA, 0x44, 0, 4, 0, 4, 1, 1, 0x89, 0xC3, 0xF8]);
    pack[14..21].copy_from_slice(&[0, 0, 1, 0xE0, 0x07, 0xEC, 0x90]); // scrambled: the rip stops right after reading it
    std::fs::write(video_ts.join("VTS_01_1.VOB"), pack).unwrap();
    std::fs::set_permissions(&video_ts, std::fs::Permissions::from_mode(0o444)).unwrap();
    if std::fs::File::open(video_ts.join("VTS_01_1.VOB")).is_ok() {
        return; // running as root, which ignores permissions
    }

    let (r, log) = rip(&d, AudioFormat::Mp3);
    assert!(matches!(r, Err(Error::EncryptedDvd)), "the VOB was read after remounting: {r:?}");
    assert!(log.iter().any(|l| l.contains("Mounting it again")), "{log:?}");
    assert_eq!(std::fs::metadata(&video_ts).unwrap().permissions().mode() & 0o777, 0o555);
}

/// A 40-sector data disc labelled `label`: ISO 9660 descriptor at 16, El Torito boot record at 17.
fn iso(label: &str) -> Vec<u8> {
    let mut d: Vec<u8> = (0..40 * 2048).map(|i| (i % 251) as u8).collect();
    d[16 * 2048 + 1..16 * 2048 + 6].copy_from_slice(b"CD001");
    let mut name = [b' '; 32];
    name[..label.len()].copy_from_slice(label.as_bytes());
    d[16 * 2048 + 40..16 * 2048 + 72].copy_from_slice(&name);
    d[17 * 2048 + 1..17 * 2048 + 6].copy_from_slice(b"CD001");
    d[17 * 2048 + 7..17 * 2048 + 30].copy_from_slice(b"EL TORITO SPECIFICATION");
    d
}

#[test]
fn data_disc_is_saved_as_an_exact_iso() {
    let d = fake::temp_dir("fake-data");
    let want = iso("WIN_SETUP");
    fake::data_disc(&d, &want).unwrap();
    let drive = fake::drive(&d);
    assert_eq!(
        rip::detect(drive.mount.as_deref(), Some(&drive.device)),
        Some(Disc { kind: DiscKind::Data, tracks: 1, bytes: 40 * 2048 })
    );
    assert_eq!(rip::detect(None, Some(&drive.device)), None, "unmounted: it may be a Video CD or DVD, so mount first");

    let (files, log) = rip(&d, AudioFormat::Mp3);
    assert_eq!(files.unwrap(), [d.join("out/WIN_SETUP.iso")]);
    assert!(std::fs::read(d.join("out/WIN_SETUP.iso")).unwrap() == want, "byte-for-byte copy");
    assert!(log.iter().any(|l| l.contains("bootable") && !l.contains("not bootable")), "{log:?}");
    assert!(warnings(&log).is_empty(), "{log:?}");
}

#[test]
fn data_disc_damage_and_removal() {
    let d = fake::temp_dir("fake-data-bad");
    let mut want = iso("BACKUP");
    fake::data_disc(&d, &want).unwrap();
    std::fs::write(d.join("faults"), "bad 30\nbad 31\n").unwrap();
    want[30 * 2048..32 * 2048].fill(0);
    let (files, log) = rip(&d, AudioFormat::Mp3);
    assert!(std::fs::read(&files.unwrap()[0]).unwrap() == want, "only sectors 30 and 31 are zeros");
    assert!(warnings(&log).iter().any(|w| w.contains("2 unreadable sectors")), "{log:?}");

    std::fs::remove_dir_all(d.join("out")).unwrap();
    std::fs::write(d.join("faults"), "removed-at 20").unwrap();
    assert!(rip(&d, AudioFormat::Mp3).0.is_err(), "a pulled disc is an error, not a zero-filled ISO");
    assert_eq!(std::fs::read_dir(d.join("out")).unwrap().count(), 0, "no partial file is left");
}

#[test]
fn speed_test_times_data_discs_and_video_cds() {
    let d = fake::temp_dir("fake-speed");
    let big: Vec<u8> = (0..20 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
    fake::data_disc(&d, &big).unwrap();
    let (tx, rx) = mpsc::channel();
    let job = Job::new(tx, Arc::default());
    let device = fake::drive(&d).device;
    let speeds = discmaster_core::data::speed_test(&device, &job).unwrap();
    assert_eq!(speeds.iter().map(|s| s.zone).collect::<Vec<_>>(), ["Inner edge", "Middle", "Outer edge"]);
    assert!(speeds.iter().all(|s| s.bytes_per_sec > 0.0 && s.times > 0.0));
    let logged = rx.try_iter().filter(|e| matches!(e, ProgressEvent::Log { line } if line.contains("x CD,"))).count();
    assert_eq!(logged, 3);

    // Video CD tracks refuse plain reads, so they are timed through raw reads.
    let v = fake::temp_dir("fake-speed-vcd");
    fake::video_cd(&v, &[vec![0u8; 6000 * 2324]]).unwrap();
    assert_eq!(discmaster_core::data::speed_test(&fake::drive(&v).device, &job).unwrap().len(), 3);

    let a = fake::temp_dir("fake-speed-audio");
    fake::audio_cd(&a, &[pcm(90, 1)]).unwrap();
    let err = discmaster_core::data::speed_test(&fake::drive(&a).device, &job).unwrap_err().to_string();
    assert!(err.contains("too small"), "{err}");
}

#[test]
fn a_big_dvd_is_mapped_and_timed_to_its_real_end() {
    let d = fake::temp_dir("fake-big-dvd");
    fake::data_disc(&d, &vec![0u8; 10_240 * 2048]).unwrap();
    std::fs::write(d.join("faults"), "toc-end 1151849").unwrap(); // 255:59:74, as real drives report any DVD over 2.36 GB
    let device = fake::drive(&d).device;
    assert_eq!(discmaster_core::map::layout(&device).unwrap().used, 10_240);
    let (tx, _rx) = mpsc::channel();
    assert_eq!(discmaster_core::data::speed_test(&device, &Job::new(tx, Arc::default())).unwrap().len(), 3);
}

#[test]
fn disc_map_finds_wear_and_damage() {
    use discmaster_core::map::{self, Health, Scan};
    let d = fake::temp_dir("fake-map");
    let iso: Vec<u8> = (0..400 * 2048).map(|i| (i % 251) as u8).collect();
    fake::data_disc(&d, &iso).unwrap();
    std::fs::write(d.join("faults"), "bad 100\nslow 300 300\n").unwrap();
    let device = fake::drive(&d).device;
    let m = map::layout(&device).unwrap();
    assert_eq!((m.used, m.regions.len()), (400, 1));
    let scan = Scan::new(&m);
    let (tx, _rx) = mpsc::channel();
    map::scan(&device, &m, &scan, &Job::new(tx, Arc::default())).unwrap();
    let cells = scan.cells.lock().unwrap().clone(); // a copy: counts() takes the lock itself
    assert_eq!(cells[(100 / scan.cell) as usize], Health::Unreadable);
    assert_eq!(cells[(300 / scan.cell) as usize], Health::Slow);
    assert_eq!(scan.counts(), (cells.len() - 2, 1, 1));
}

/// Linux reads every CD sector raw, so an Audio CD can be scanned too.
#[cfg(not(windows))]
#[test]
fn disc_map_scans_an_audio_cd() {
    use discmaster_core::map::{self, Health, Scan};
    let d = fake::temp_dir("fake-map-audio");
    fake::audio_cd(&d, &[pcm(300, 1), pcm(200, 2)]).unwrap();
    std::fs::write(d.join("faults"), "bad 450\n").unwrap();
    let device = fake::drive(&d).device;
    let m = map::layout(&device).unwrap();
    assert_eq!(
        m.regions.iter().map(|r| (r.name.as_str(), r.start, r.end)).collect::<Vec<_>>(),
        [("Track 1 (audio)", 0, 300), ("Track 2 (audio)", 300, 500)]
    );
    let scan = Scan::new(&m);
    let (tx, _rx) = mpsc::channel();
    map::scan(&device, &m, &scan, &Job::new(tx, Arc::default())).unwrap();
    assert_eq!(scan.cells.lock().unwrap()[(450 / scan.cell) as usize], Health::Unreadable);
    assert_eq!(scan.counts().2, 1);
}

#[test]
fn file_tree_largest_first_and_split_files_joined() {
    use discmaster_core::files;
    for joliet in [false, true] {
        let path = std::env::temp_dir().join(format!("dm-files-{joliet}-{}.iso", std::process::id()));
        std::fs::write(&path, fake::sample_iso(joliet)).unwrap();
        let t = files::tree(path.to_str().unwrap()).unwrap();
        let names: Vec<_> = t.children.iter().map(|c| (c.name.as_str(), c.size)).collect();
        assert_eq!(names, [("SETUP", 12_000), ("README.TXT", 100)], "joliet {joliet}");
        let setup: Vec<_> = t.children[0].children.iter().map(|c| (c.name.as_str(), c.size)).collect();
        assert_eq!(setup, [("BIG.CAB", 9000), ("A.EXE", 3000)], "a file split in two parts is one file");
        assert_eq!((t.size, t.count_files()), (12_100, 3));
        std::fs::remove_file(path).unwrap();
    }
    // A Windows-style disc: the real files are in UDF, ISO 9660 only has a README.
    let path = std::env::temp_dir().join(format!("dm-files-udf-{}.iso", std::process::id()));
    std::fs::write(&path, fake::sample_udf_iso()).unwrap();
    let t = files::tree(path.to_str().unwrap()).unwrap();
    let names: Vec<_> = t.children.iter().map(|c| (c.name.as_str(), c.size)).collect();
    assert_eq!(names, [("SETUP", 15_000), ("README.TXT", 100)], "UDF tree, not the decoy");
    let setup: Vec<_> = t.children[0].children.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(setup, ["BIG.CAB", "A.EXE", "COPY.EXE"], "two names sharing one file entry both count");
    std::fs::remove_file(path).unwrap();
    // The same works straight from a disc in the drive.
    let d = fake::temp_dir("fake-files");
    fake::data_disc(&d, &fake::sample_iso(true)).unwrap();
    assert_eq!(files::tree(&fake::drive(&d).device).unwrap().count_files(), 3);
    let plain = fake::temp_dir("fake-nofiles");
    fake::data_disc(&plain, &vec![0u8; 40 * 2048]).unwrap();
    assert!(files::tree(&fake::drive(&plain).device).unwrap_err().to_string().contains("no ISO 9660 or UDF file list"));
}
