//! The file list of a disc or image, as a tree with sizes (for the sunburst view).
//! UDF is read first: Windows setup discs keep their real files there and put only a README
//! in ISO 9660. Otherwise ISO 9660, preferring Joliet names (long and non-English names).

use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::error::IoAt;
use crate::{Error, Result, data};

const SECTOR: u64 = 2048;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub name: String,
    /// Bytes, including everything inside a folder.
    pub size: u64,
    pub dir: bool,
    /// Largest first.
    pub children: Vec<Node>,
}

impl Node {
    pub fn count_files(&self) -> usize {
        if self.dir { self.children.iter().map(Node::count_files).sum() } else { 1 }
    }
}

/// Reads whole sectors from a disc or an image file.
type ReadSector<'a> = Box<dyn FnMut(u64, &mut [u8]) -> std::io::Result<()> + 'a>;

/// The files on the disc in `device`, or in the `.iso` file at that path.
pub fn tree(source: &str) -> Result<Node> {
    let path = Path::new(source);
    if path.is_file() {
        let mut f = File::open(path).at(path)?;
        let read: ReadSector = Box::new(move |lba, buf| {
            f.seek(SeekFrom::Start(lba * SECTOR))?;
            f.read_exact(buf)
        });
        return walk(read, source);
    }
    let disc = data::open_for_files(source).at(path)?;
    walk(Box::new(move |lba, buf| disc.read_at(buf, lba * SECTOR)), source)
}

fn walk(mut read: ReadSector, source: &str) -> Result<Node> {
    if let Some(tree) = udf(&mut read) {
        return Ok(tree);
    }
    let no_list = || Error::Parse(format!("{source} has no ISO 9660 or UDF file list."));
    // Volume descriptors start at sector 16 and end with type 255.
    let mut root = None;
    let mut sector = [0u8; SECTOR as usize];
    for lba in 16..32 {
        read(lba, &mut sector).map_err(|_| no_list())?;
        if &sector[1..6] != b"CD001" {
            break;
        }
        let joliet = sector[0] == 2 && sector[88] == 0x25 && sector[89] == 0x2F && matches!(sector[90], 0x40 | 0x43 | 0x45);
        if sector[0] == 1 && root.is_none() || joliet {
            root = Some((record(&sector[156..190]).ok_or_else(no_list)?, joliet));
        }
        if sector[0] == 255 {
            break;
        }
    }
    let ((extent, size, _), joliet) = root.ok_or_else(no_list)?;
    let mut seen = HashSet::new();
    let mut top = dir(&mut read, extent, size, joliet, 0, &mut seen)?;
    top.name = "/".into();
    Ok(top)
}

/// (extent, data length, is directory) of a directory record.
fn record(r: &[u8]) -> Option<(u32, u32, bool)> {
    (r.len() >= 34).then(|| {
        let le = |i: usize| u32::from_le_bytes([r[i], r[i + 1], r[i + 2], r[i + 3]]);
        (le(2), le(10), r[25] & 0x02 != 0)
    })
}

fn dir(read: &mut ReadSector, extent: u32, size: u32, joliet: bool, depth: u8, seen: &mut HashSet<u32>) -> Result<Node> {
    // A damaged disc must not send us round in circles.
    if depth > 32 || !seen.insert(extent) {
        return Ok(Node { name: String::new(), size: 0, dir: true, children: Vec::new() });
    }
    let mut bytes = vec![0u8; size.div_ceil(SECTOR as u32) as usize * SECTOR as usize];
    for (i, chunk) in bytes.chunks_mut(SECTOR as usize).enumerate() {
        read(u64::from(extent) + i as u64, chunk)?;
    }
    let mut children: Vec<Node> = Vec::new();
    for sector in bytes.chunks(SECTOR as usize) {
        let mut at = 0;
        // Records never cross a sector boundary; a zero length means "rest of sector unused".
        while at + 34 <= sector.len() && sector[at] != 0 {
            let r = &sector[at..at + usize::from(sector[at])];
            at += r.len();
            let Some((ext, len, is_dir)) = record(r) else { continue };
            let raw = r.get(33..33 + usize::from(r[32])).unwrap_or_default();
            if raw == [0] || raw == [1] {
                continue; // "." and ".."
            }
            let mut name = if joliet {
                let units: Vec<u16> = raw.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
                String::from_utf16_lossy(&units)
            } else {
                String::from_utf8_lossy(raw).into_owned()
            };
            if let Some(i) = name.rfind(';') {
                name.truncate(i); // file version, e.g. "SETUP.EXE;1"
            }
            let name = name.trim_end_matches('.').to_string();
            // Files over 4 GB are stored as several records with the same name: add them up.
            if let Some(last) = children.last_mut().filter(|n| !is_dir && !n.dir && n.name == name) {
                last.size += u64::from(len);
                continue;
            }
            children.push(if is_dir {
                let mut d = dir(read, ext, len, joliet, depth + 1, seen)?;
                d.name = name;
                d
            } else {
                Node { name, size: u64::from(len), dir: false, children: Vec::new() }
            });
        }
    }
    children.sort_by_key(|n| std::cmp::Reverse(n.size));
    Ok(Node { name: String::new(), size: children.iter().map(|c| c.size).sum(), dir: true, children })
}

// ── UDF (ECMA-167), as on DVDs and Windows setup media ──────────────────

fn u16le(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32le(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

/// Read one sector and check its descriptor tag.
fn tagged(read: &mut ReadSector, lba: u64, tag: u16) -> Option<Vec<u8>> {
    let mut s = vec![0u8; SECTOR as usize];
    read(lba, &mut s).ok()?;
    (u16le(&s, 0) == tag).then_some(s)
}

/// The whole tree, or `None` if this is not a UDF disc this reader understands.
fn udf(read: &mut ReadSector) -> Option<Node> {
    let avdp = tagged(read, 256, 2)?;
    let (vds_len, vds_at) = (u32le(&avdp, 16), u32le(&avdp, 20));
    let (mut part_start, mut fsd) = (None, None);
    for i in 0..u64::from(vds_len).div_ceil(SECTOR).min(64) {
        let mut s = vec![0u8; SECTOR as usize];
        read(u64::from(vds_at) + i, &mut s).ok()?;
        match u16le(&s, 0) {
            5 => part_start = Some(u32le(&s, 188)), // Partition Descriptor
            6 => fsd = Some(u32le(&s, 252)),        // Logical Volume Descriptor: File Set Descriptor block
            8 => break,                             // Terminating Descriptor
            _ => {}
        }
    }
    // shortcut: one physical partition, as on DVDs and Windows media; UDF 2.5 metadata partitions (Blu-ray) are not read
    let start = u64::from(part_start?);
    let fsd = tagged(read, start + u64::from(fsd?), 256)?;
    let mut seen = HashSet::new();
    let mut root = udf_node(read, start, u32le(&fsd, 404), 0, &mut seen)?;
    root.name = "/".into();
    Some(root)
}

/// A file or folder from its File Entry (tag 261) or Extended File Entry (tag 266).
fn udf_node(read: &mut ReadSector, start: u64, lbn: u32, depth: u8, seen: &mut HashSet<u32>) -> Option<Node> {
    let mut fe = vec![0u8; SECTOR as usize];
    read(start + u64::from(lbn), &mut fe).ok()?;
    let (len_ea, len_ad, base) = match u16le(&fe, 0) {
        261 => (u32le(&fe, 168), u32le(&fe, 172), 176),
        266 => (u32le(&fe, 208), u32le(&fe, 212), 216),
        _ => return None,
    };
    let size = u64::from_le_bytes(fe[56..64].try_into().ok()?);
    if fe[27] != 4 {
        // Several names may share one file entry (Windows media do this): each counts.
        return Some(Node { name: String::new(), size, dir: false, children: Vec::new() });
    }
    // Only a folder can lead back into itself.
    if depth > 32 || !seen.insert(lbn) {
        return Some(Node { name: String::new(), size: 0, dir: true, children: Vec::new() });
    }
    // Directory contents: embedded in the entry, or in extents given by short or long allocation descriptors.
    let ads = fe.get(base + len_ea as usize..base + (len_ea + len_ad) as usize)?;
    let mut data = Vec::new();
    match u16le(&fe, 34) & 7 {
        3 => data.extend_from_slice(ads),
        kind @ (0 | 1) => {
            let step = if kind == 0 { 8 } else { 16 };
            for ad in ads.chunks_exact(step) {
                let (len, pos) = (u64::from(u32le(ad, 0) & 0x3FFF_FFFF), u32le(ad, 4));
                for i in 0..len.div_ceil(SECTOR).min(4096) {
                    let mut s = vec![0u8; SECTOR as usize];
                    read(start + u64::from(pos) + i, &mut s).ok()?;
                    data.extend_from_slice(&s);
                }
            }
        }
        _ => return None,
    }
    data.truncate(usize::try_from(size).ok()?.min(data.len()));

    let mut children = Vec::new();
    let mut at = 0;
    // File Identifier Descriptors, each padded to 4 bytes.
    while at + 38 <= data.len() && u16le(&data, at) == 257 {
        let fid = &data[at..];
        let (flags, len_fi, child, len_iu) = (fid[18], usize::from(fid[19]), u32le(fid, 24), usize::from(u16le(fid, 36)));
        at += (38 + len_iu + len_fi).div_ceil(4) * 4;
        if flags & 0x0C != 0 || len_fi == 0 {
            continue; // parent entry or deleted
        }
        let raw = fid.get(38 + len_iu..38 + len_iu + len_fi)?;
        let name = match raw[0] {
            16 => {
                String::from_utf16_lossy(&raw[1..].as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect::<Vec<_>>())
            }
            _ => String::from_utf8_lossy(&raw[1..]).into_owned(), // 8: one byte per character
        };
        let mut node = udf_node(read, start, child, depth + 1, seen)?;
        node.name = name;
        children.push(node);
    }
    children.sort_by_key(|n| std::cmp::Reverse(n.size));
    Some(Node { name: String::new(), size: children.iter().map(|c| c.size).sum(), dir: true, children })
}
