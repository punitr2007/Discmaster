//! DVD-Video: main title selection and CSS (copy protection) detection.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::error::IoAt;
use crate::{Error, Result};

const PACK: usize = 2048;
const CSS_SCAN_BYTES: u64 = 256 * 1024;

/// VOB parts (`VTS_NN_1..9.VOB`) of the title set with the largest total size, in order.
/// The largest title set is almost always the main feature; `_0` menu VOBs are skipped.
pub fn main_title(video_ts: &Path) -> Result<Vec<PathBuf>> {
    let mut sets: BTreeMap<u8, (u64, Vec<(u8, PathBuf)>)> = BTreeMap::new();
    for entry in std::fs::read_dir(video_ts).at(video_ts)?.flatten() {
        let name = entry.file_name().to_string_lossy().to_ascii_uppercase();
        let Some(rest) = name.strip_prefix("VTS_").and_then(|r| r.strip_suffix(".VOB")) else { continue };
        let Some((set, part)) = rest.split_once('_') else { continue };
        let (Ok(set), Ok(part)) = (set.parse::<u8>(), part.parse::<u8>()) else { continue };
        if part == 0 {
            continue;
        }
        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
        let slot = sets.entry(set).or_default();
        slot.0 += size;
        slot.1.push((part, entry.path()));
    }
    let (_, (_, mut parts)) = sets
        .into_iter()
        .max_by_key(|(_, (size, _))| *size)
        .ok_or_else(|| Error::Parse(format!("No title VOB files in {}", video_ts.display())))?;
    parts.sort();
    Ok(parts.into_iter().map(|(_, p)| p).collect())
}

/// `Err(EncryptedDvd)` when the start of `vob` is CSS-scrambled or unreadable
/// (drives refuse scrambled sectors until the disc is authenticated).
pub fn check_css(vob: &Path) -> Result<()> {
    let mut buf = Vec::new();
    File::open(vob).at(vob)?.take(CSS_SCAN_BYTES).read_to_end(&mut buf).map_err(|_| Error::EncryptedDvd)?;
    if buf.chunks(PACK).any(pack_scrambled) { Err(Error::EncryptedDvd) } else { Ok(()) }
}

/// Walk the packets of one MPEG-2 program-stream pack; true if a video/audio PES is scrambled.
fn pack_scrambled(pack: &[u8]) -> bool {
    if pack.len() < 14 || !pack.starts_with(&[0, 0, 1, 0xBA]) {
        return false;
    }
    let mut i = 14 + usize::from(pack[13] & 0x07); // MPEG-2 pack header + stuffing
    while i + 6 < pack.len() {
        if pack[i..i + 3] != [0, 0, 1] {
            return false;
        }
        let id = pack[i + 3];
        // PES_scrambling_control sits in the first flags byte after the 6-byte PES start.
        if matches!(id, 0xE0..=0xEF | 0xC0..=0xDF | 0xBD) && pack[i + 6] & 0x30 != 0 {
            return true;
        }
        // System header (0xBB), nav (0xBF), padding (0xBE) and clear PES: skip by length.
        i += 6 + usize::from(u16::from_be_bytes([pack[i + 4], pack[i + 5]]));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(stuffing: u8, packets: &[(u8, u8, usize)]) -> Vec<u8> {
        let mut p = vec![0, 0, 1, 0xBA, 0x44, 0, 4, 0, 4, 1, 1, 0x89, 0xC3, 0xF8 | stuffing];
        p.extend(std::iter::repeat_n(0xFF, stuffing.into()));
        for &(id, flags, len) in packets {
            p.extend([0, 0, 1, id]);
            p.extend(u16::try_from(len).unwrap().to_be_bytes());
            let mut body = vec![0u8; len];
            if let Some(b) = body.first_mut() {
                *b = flags;
            }
            p.extend(body);
        }
        p.resize(PACK, 0);
        p
    }

    #[test]
    fn nav_then_scrambled_video_with_stuffing_and_system_header() {
        let nav = pack(0, &[(0xBB, 0, 18), (0xBF, 0x30, 980), (0xBF, 0, 1018)]);
        assert!(!pack_scrambled(&nav), "nav packs never count, even with stray bits");
        let video = pack(3, &[(0xBB, 0x30, 12), (0xE0, 0x80 | 0x10, 2000)]);
        assert!(pack_scrambled(&video));
        let clear = pack(2, &[(0xBB, 0, 12), (0xE0, 0x80, 1000), (0xBD, 0x80, 900)]);
        assert!(!pack_scrambled(&clear));
        let audio = pack(0, &[(0xC0, 0xA0, 500)]);
        assert!(pack_scrambled(&audio));
    }

    #[test]
    fn check_css_on_files() {
        let dir = std::env::temp_dir().join(format!("dm-css-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let nav = pack(0, &[(0xBF, 0, 2000)]);
        let clear = [nav.clone(), pack(1, &[(0xE0, 0x80, 1500)])].concat();
        let scrambled = [nav, pack(1, &[(0xE0, 0x90, 1500)])].concat();
        std::fs::write(dir.join("c.vob"), clear).unwrap();
        std::fs::write(dir.join("s.vob"), scrambled).unwrap();
        assert!(check_css(&dir.join("c.vob")).is_ok());
        assert!(matches!(check_css(&dir.join("s.vob")), Err(Error::EncryptedDvd)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn picks_largest_title_set_and_skips_menus() {
        let dir = std::env::temp_dir().join(format!("dm-vts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (n, size) in [("VTS_01_0.VOB", 900), ("VTS_01_1.VOB", 10), ("VTS_02_2.VOB", 50), ("vts_02_1.vob", 50)] {
            std::fs::write(dir.join(n), vec![0u8; size]).unwrap();
        }
        let names: Vec<_> = main_title(&dir).unwrap().iter().map(|p| p.file_name().unwrap().to_owned()).collect();
        assert_eq!(names, ["vts_02_1.vob", "VTS_02_2.VOB"]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
