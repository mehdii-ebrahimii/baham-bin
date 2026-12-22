//! Content identity for local files: full BLAKE3 hash (byte-identical detection) and a
//! sampled fingerprint (fast "same file" check that reads only a few dozen KiB).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use cinema_core::media::MediaDescriptor;

use crate::MediaError;

const HASH_CHUNK: usize = 4 * 1024 * 1024;
const SAMPLE_SIZE: usize = 64 * 1024;
const SAMPLE_COUNT: usize = 16;

/// Full-file BLAKE3 hash, streaming in 4 MiB chunks (constant memory).
pub fn full_hash_file(path: &Path) -> Result<String, MediaError> {
    let mut f = File::open(path).map_err(|e| MediaError::Io(e.to_string()))?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; HASH_CHUNK];
    loop {
        let n = f.read(&mut buf).map_err(|e| MediaError::Io(e.to_string()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("blake3:{}", hasher.finalize().to_hex()))
}

/// Sampled fingerprint: 16 evenly spaced 64 KiB windows hashed together with their offsets.
/// Files up to 1 MiB are hashed completely (cheap). Identical files always match; different
/// encodes of the same film produce different fingerprints (so a mismatch is not an error,
/// see `evaluate_match`).
pub fn sampled_fingerprint(path: &Path) -> Result<String, MediaError> {
    let mut f = File::open(path).map_err(|e| MediaError::Io(e.to_string()))?;
    let size = f.metadata().map_err(|e| MediaError::Io(e.to_string()))?.len();
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"baham-bin-sample1\0");
    hasher.update(&size.to_le_bytes());
    let mut buf = vec![0u8; SAMPLE_SIZE];
    if size <= (SAMPLE_SIZE * SAMPLE_COUNT) as u64 {
        let mut pos = 0u64;
        loop {
            let n = f.read(&mut buf).map_err(|e| MediaError::Io(e.to_string()))?;
            if n == 0 {
                break;
            }
            hasher.update(&pos.to_le_bytes());
            hasher.update(&buf[..n]);
            pos += n as u64;
        }
    } else {
        let max_off = size - SAMPLE_SIZE as u64;
        for i in 0..SAMPLE_COUNT {
            let off = max_off * i as u64 / (SAMPLE_COUNT as u64 - 1);
            f.seek(SeekFrom::Start(off)).map_err(|e| MediaError::Io(e.to_string()))?;
            let mut filled = 0usize;
            while filled < SAMPLE_SIZE {
                let n = f.read(&mut buf[filled..]).map_err(|e| MediaError::Io(e.to_string()))?;
                if n == 0 {
                    break;
                }
                filled += n;
            }
            hasher.update(&off.to_le_bytes());
            hasher.update(&buf[..filled]);
        }
    }
    Ok(format!("sample1:{}", hasher.finalize().to_hex()))
}

/// Fill size / fingerprint / (optionally) full hash into a descriptor for a local file.
pub fn enrich_descriptor(desc: &mut MediaDescriptor, local_path: Option<&Path>, with_full_hash: bool) -> Result<(), MediaError> {
    let Some(path) = local_path else { return Ok(()) };
    if let Ok(meta) = std::fs::metadata(path) {
        desc.size_bytes = Some(meta.len());
    }
    desc.fingerprint = Some(sampled_fingerprint(path)?);
    if with_full_hash {
        desc.content_hash = Some(full_hash_file(path)?);
    }
    Ok(())
}

/// External subtitle files sitting next to the video: `<stem>.srt`, `<stem>.fa.ass`, ...
pub fn find_external_subtitles(video_path: &Path) -> Vec<PathBuf> {
    let Some(dir) = video_path.parent() else { return vec![] };
    let Some(stem) = video_path.file_stem().and_then(|s| s.to_str()) else { return vec![] };
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else { return vec![] };
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() || !crate::source::is_supported_subtitle_path(&p) {
            continue;
        }
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else { continue };
        if name.starts_with(stem) && name.as_bytes().get(stem.len()) == Some(&b'.') {
            out.push(p);
        }
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_file(name: &str, data: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cinema-fp-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        let mut f = File::create(&p).unwrap();
        f.write_all(data).unwrap();
        p
    }

    #[test]
    fn identical_files_match_and_changed_files_differ() {
        let data: Vec<u8> = (0..2_500_000u32).map(|i| (i * 31 % 251) as u8).collect();
        let a = temp_file("a.bin", &data);
        let b = temp_file("b.bin", &data);
        let mut changed = data.clone();
        // Flip a byte inside the first sampled window (sampled fingerprints only cover windows).
        changed[1_000] ^= 0xFF;
        let c = temp_file("c.bin", &changed);

        let ha = full_hash_file(&a).unwrap();
        let hb = full_hash_file(&b).unwrap();
        let hc = full_hash_file(&c).unwrap();
        assert!(ha.starts_with("blake3:"));
        assert_eq!(ha, hb);
        assert_ne!(ha, hc);

        let fa = sampled_fingerprint(&a).unwrap();
        let fb = sampled_fingerprint(&b).unwrap();
        let fc = sampled_fingerprint(&c).unwrap();
        assert!(fa.starts_with("sample1:"));
        assert_eq!(fa, fb);
        assert_ne!(fa, fc); // a change inside a sampled window is caught by the fingerprint
        assert_ne!(ha, hc); // the full hash catches any change

        std::fs::remove_dir_all(a.parent().unwrap()).ok();
    }

    #[test]
    fn enrich_fills_size_and_hashes() {
        let p = temp_file("small.bin", b"hello world");
        let mut d = MediaDescriptor::default();
        enrich_descriptor(&mut d, Some(&p), true).unwrap();
        assert_eq!(d.size_bytes, Some(11));
        assert!(d.fingerprint.unwrap().starts_with("sample1:"));
        assert!(d.content_hash.unwrap().starts_with("blake3:"));
        std::fs::remove_dir_all(p.parent().unwrap()).ok();
    }

    #[test]
    fn finds_matching_external_subtitles_only() {
        let dir = std::env::temp_dir().join(format!("cinema-sub-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["movie.mkv", "movie.srt", "movie.fa.ass", "movie2.srt", "other.vtt", "notes.txt"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let subs = find_external_subtitles(&dir.join("movie.mkv"));
        let names: Vec<String> = subs.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec!["movie.fa.ass".to_string(), "movie.srt".to_string()]);
        std::fs::remove_dir_all(&dir).ok();
    }
}
