//! Reads files out of the Release zip for the update (issue #37): the ZIP that
//! `scripts/release-zip.mjs` writes, entries stored or deflated, no ZIP64, no encryption. The zip's
//! SHA-256 was already checked against the signed Update manifest; this still checks every size
//! and CRC-32 it reads.
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const END: u32 = 0x0605_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const LOCAL: u32 = 0x0403_4b50;

struct Entry {
    name: String,
    method: u16,
    crc: u32,
    size: u64,
    plain: u64,
    offset: u64,
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// The central directory's entries.
fn entries(file: &mut File) -> Result<Vec<Entry>, String> {
    let length = file.metadata().map_err(|e| e.to_string())?.len();
    // The end record is the last 22 bytes, or ends in a comment of at most 64 KiB.
    let tail = length.min(22 + 0xffff);
    let mut end = vec![0u8; tail as usize];
    file.seek(SeekFrom::Start(length - tail)).map_err(|e| e.to_string())?;
    file.read_exact(&mut end).map_err(|e| e.to_string())?;
    let at = (0..end.len().saturating_sub(21)).rev().find(|&i| u32_at(&end, i) == END).ok_or("not a zip")?;
    let count = u16_at(&end, at + 10) as usize;
    let (size, start) = (u32_at(&end, at + 12) as usize, u32_at(&end, at + 16) as u64);
    if start + size as u64 > length {
        return Err("not a zip".into());
    }
    let mut directory = vec![0u8; size];
    file.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
    file.read_exact(&mut directory).map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(count);
    let mut at = 0;
    for _ in 0..count {
        if at + 46 > directory.len() || u32_at(&directory, at) != CENTRAL {
            return Err("a broken zip".into());
        }
        let name_length = u16_at(&directory, at + 28) as usize;
        let skip = name_length + u16_at(&directory, at + 30) as usize + u16_at(&directory, at + 32) as usize;
        if at + 46 + skip > directory.len() {
            return Err("a broken zip".into());
        }
        out.push(Entry {
            name: String::from_utf8_lossy(&directory[at + 46..at + 46 + name_length]).into_owned(),
            method: u16_at(&directory, at + 10),
            crc: u32_at(&directory, at + 16),
            size: u32_at(&directory, at + 20) as u64,
            plain: u32_at(&directory, at + 24) as u64,
            offset: u32_at(&directory, at + 42) as u64,
        });
        at += 46 + skip;
    }
    Ok(out)
}

/// Writes each `(name, dest)` of `wanted` from the zip at `zip` to `dest`. Any missing name, an
/// unknown method, a wrong size or CRC fails, and deletes every `dest` already written.
pub fn extract(zip: &Path, wanted: &[(&str, PathBuf)]) -> Result<(), String> {
    let result = extract_all(zip, wanted);
    if result.is_err() {
        for (_, dest) in wanted {
            let _ = std::fs::remove_file(dest);
        }
    }
    result
}

fn extract_all(zip: &Path, wanted: &[(&str, PathBuf)]) -> Result<(), String> {
    let mut file = File::open(zip).map_err(|e| e.to_string())?;
    let entries = entries(&mut file)?;
    for (name, dest) in wanted {
        let entry = entries.iter().find(|e| e.name == *name).ok_or_else(|| format!("{name} is not in the zip"))?;
        let mut local = [0u8; 30];
        file.seek(SeekFrom::Start(entry.offset)).map_err(|e| e.to_string())?;
        file.read_exact(&mut local).map_err(|e| e.to_string())?;
        if u32_at(&local, 0) != LOCAL {
            return Err(format!("{name}: a broken zip"));
        }
        let data = entry.offset + 30 + u16_at(&local, 26) as u64 + u16_at(&local, 28) as u64;
        file.seek(SeekFrom::Start(data)).map_err(|e| e.to_string())?;
        let raw = (&mut file).take(entry.size);
        let mut reader: Box<dyn Read> = match entry.method {
            0 => Box::new(raw),
            8 => Box::new(flate2::read::DeflateDecoder::new(raw)),
            m => return Err(format!("{name}: compression method {m}")),
        };
        let mut out = File::create(dest).map_err(|e| e.to_string())?;
        let mut crc = flate2::Crc::new();
        let mut chunk = vec![0u8; 1 << 16];
        let mut written = 0u64;
        loop {
            let n = reader.read(&mut chunk).map_err(|e| format!("{name}: {e}"))?;
            if n == 0 {
                break;
            }
            written += n as u64;
            if written > entry.plain {
                return Err(format!("{name}: larger than the zip says"));
            }
            crc.update(&chunk[..n]);
            out.write_all(&chunk[..n]).map_err(|e| e.to_string())?;
        }
        out.flush().map_err(|e| e.to_string())?;
        if written != entry.plain || crc.sum() != entry.crc {
            return Err(format!("{name}: damaged in the zip"));
        }
    }
    Ok(())
}

/// Whether the zip at `zip` has an entry called `name`; false when it can't be read.
pub fn has(zip: &Path, name: &str) -> bool {
    File::open(zip).ok().and_then(|mut file| entries(&mut file).ok()).is_some_and(|entries| entries.iter().any(|e| e.name == name))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A zip laid out as `scripts/release-zip.mjs` lays it out: each entry deflated, or stored
    /// when that is no smaller.
    pub(crate) fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let (mut locals, mut central) = (Vec::new(), Vec::new());
        for (name, bytes) in entries {
            let mut deflate = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
            deflate.write_all(bytes).unwrap();
            let deflated = deflate.finish().unwrap();
            let stored = deflated.len() >= bytes.len();
            let data: &[u8] = if stored { bytes } else { &deflated };
            let mut crc = flate2::Crc::new();
            crc.update(bytes);
            let mut fields = Vec::new();
            fields.extend(20u16.to_le_bytes());
            fields.extend(0u16.to_le_bytes());
            fields.extend((if stored { 0u16 } else { 8 }).to_le_bytes());
            fields.extend([0, 0, 0x21, 0]);
            fields.extend(crc.sum().to_le_bytes());
            fields.extend((data.len() as u32).to_le_bytes());
            fields.extend((bytes.len() as u32).to_le_bytes());
            fields.extend((name.len() as u16).to_le_bytes());
            let offset = locals.len() as u32;
            locals.extend(LOCAL.to_le_bytes());
            locals.extend(&fields);
            locals.extend(0u16.to_le_bytes());
            locals.extend(name.as_bytes());
            locals.extend(data);
            central.extend(CENTRAL.to_le_bytes());
            central.extend(20u16.to_le_bytes());
            central.extend(&fields);
            central.extend([0u8; 12]);
            central.extend(offset.to_le_bytes());
            central.extend(name.as_bytes());
        }
        let start = locals.len() as u32;
        let mut zip = locals;
        zip.extend(&central);
        zip.extend(END.to_le_bytes());
        zip.extend([0u8; 4]);
        zip.extend((entries.len() as u16).to_le_bytes());
        zip.extend((entries.len() as u16).to_le_bytes());
        zip.extend((central.len() as u32).to_le_bytes());
        zip.extend(start.to_le_bytes());
        zip.extend(0u16.to_le_bytes());
        zip
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("screen-share-unzip-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// tests/fixtures/release.zip is `zip()` of scripts/release-zip.mjs over four entries: Live6ix.exe
    /// ("Live6ix.exe of the fixture\n" 100 times, so deflated), ffmpeg.exe and mediamtx.exe (one
    /// line each) and `sourcePointer("0.2.0")` as FFMPEG-SOURCE.txt.
    #[test]
    fn a_zip_from_release_zip_mjs_gives_its_files_back() {
        let dir = scratch("fixture");
        let zip = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/release.zip");
        let wanted = [("Live6ix.exe", dir.join("a")), ("ffmpeg.exe", dir.join("b")), ("mediamtx.exe", dir.join("c")), ("FFMPEG-SOURCE.txt", dir.join("d"))];
        extract(&zip, &wanted).unwrap();
        assert_eq!(std::fs::read(dir.join("a")).unwrap(), b"Live6ix.exe of the fixture\n".repeat(100));
        assert_eq!(std::fs::read(dir.join("b")).unwrap(), b"ffmpeg.exe of the fixture\n");
        assert_eq!(std::fs::read(dir.join("c")).unwrap(), b"mediamtx.exe of the fixture\n");
        assert!(std::fs::read_to_string(dir.join("d")).unwrap().contains("/releases/download/v0.2.0/ffmpeg-source.tar"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn stored_and_deflated_entries_round_trip() {
        let dir = scratch("round");
        let big: Vec<u8> = (0..200_000u32).map(|i| (i / 3) as u8).collect();
        std::fs::write(dir.join("z.zip"), zip_of(&[("big", &big), ("tiny", b"x"), ("empty", b"")])).unwrap();
        extract(&dir.join("z.zip"), &[("tiny", dir.join("t")), ("big", dir.join("b")), ("empty", dir.join("e"))]).unwrap();
        assert_eq!(std::fs::read(dir.join("b")).unwrap(), big);
        assert_eq!(std::fs::read(dir.join("t")).unwrap(), b"x");
        assert_eq!(std::fs::read(dir.join("e")).unwrap(), b"");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn has_finds_an_entry_by_its_whole_name() {
        let dir = scratch("has");
        std::fs::write(dir.join("z.zip"), zip_of(&[("live6ix-open.exe", b"app")])).unwrap();
        assert!(has(&dir.join("z.zip"), "live6ix-open.exe"));
        assert!(!has(&dir.join("z.zip"), "live6ix-open"));
        assert!(!has(&dir.join("missing.zip"), "live6ix-open.exe"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_entry_or_a_damaged_one_fails_and_leaves_nothing() {
        let dir = scratch("bad");
        let bytes = zip_of(&[("a.exe", b"aaaa aaaa aaaa aaaa aaaa aaaa"), ("b.exe", b"bbbb")]);
        std::fs::write(dir.join("z.zip"), &bytes).unwrap();
        let wanted = [("a.exe", dir.join("a")), ("c.exe", dir.join("c"))];
        assert_eq!(extract(&dir.join("z.zip"), &wanted).unwrap_err(), "c.exe is not in the zip");
        assert!(!dir.join("a").exists(), "a.exe written before the failure is deleted");
        // One byte of b.exe's stored data flipped: its CRC no longer matches.
        let mut damaged = bytes.clone();
        let at = damaged.windows(4).position(|w| w == b"bbbb").unwrap();
        damaged[at] = b'X';
        std::fs::write(dir.join("d.zip"), &damaged).unwrap();
        assert_eq!(extract(&dir.join("d.zip"), &[("b.exe", dir.join("b"))]).unwrap_err(), "b.exe: damaged in the zip");
        assert!(!dir.join("b").exists());
        for junk in [&b"<html>not a zip</html>"[..], &[], &bytes[..bytes.len() - 30]] {
            std::fs::write(dir.join("j.zip"), junk).unwrap();
            assert!(extract(&dir.join("j.zip"), &[("a.exe", dir.join("a"))]).is_err(), "{junk:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
