//! Byte-for-byte parity with the legacy Python engine.
//! Fixtures come from `tests/fixtures/gen.py` (run it again after changing it).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc;

use discmaster_core::{Job, cue, sector, toc};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures")
}

fn job() -> Job {
    let (tx, rx) = mpsc::channel();
    std::mem::forget(rx); // keep the channel open; tests ignore events
    Job::new(tx, Arc::default())
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("dm-golden-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn assert_same(got: &Path, want: &Path) {
    let (g, w) = (std::fs::read(got).unwrap(), std::fs::read(want).unwrap());
    assert!(g == w, "{} differs from {} ({} vs {} bytes)", got.display(), want.display(), g.len(), w.len());
}

fn assert_dirs_same(got: &Path, want: &Path) {
    let mut names: Vec<_> = std::fs::read_dir(want).unwrap().map(|e| e.unwrap().file_name()).collect();
    names.sort();
    let mut got_names: Vec<_> = std::fs::read_dir(got).unwrap().map(|e| e.unwrap().file_name()).collect();
    got_names.sort();
    assert_eq!(got_names, names);
    for n in names {
        assert_same(&got.join(&n), &want.join(&n));
    }
}

#[test]
fn split_single_file_matches_python() {
    let out = tmp("split");
    cue::split(&fixtures().join("image.cue"), &out, true, &job()).unwrap();
    assert_dirs_same(&out, &fixtures().join("golden/split"));
}

#[test]
fn split_multi_file_ends_tracks_at_their_own_eof() {
    let out = tmp("multi");
    cue::split(&fixtures().join("multi/multi.cue"), &out, true, &job()).unwrap();
    assert_dirs_same(&out, &fixtures().join("golden/multi"));
}

#[test]
fn toc_to_cue_matches_python() {
    let out = tmp("toc").join("image.cue");
    toc::convert(&fixtures().join("image.toc"), Some(&out), &job()).unwrap();
    assert_same(&out, &fixtures().join("golden/image.cue"));
}

#[test]
fn xa_extract_matches_python() {
    let out = tmp("xa").join("xa.mpg");
    sector::extract_xa_file(&fixtures().join("xa.bin"), &out, &job()).unwrap();
    assert_same(&out, &fixtures().join("golden/xa.mpg"));
}

#[test]
fn xa_detection() {
    // xa.bin has a trailing partial sector, so it is not sector-aligned.
    assert!(!sector::is_xa_image(&fixtures().join("xa.bin")));
    assert!(sector::is_xa_image(&fixtures().join("multi/Track 01.bin")));
    assert!(!sector::is_xa_image(&fixtures().join("image.cue")));
}
