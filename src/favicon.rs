//! Website favicon fetcher with bounded in-memory + disk cache (zero external crates).
//! Enforces `security::classify` SSRF checks before any disk or network lookup,
//! fetches direct origin `/favicon.ico` only (zero third-party domain leakage),
//! caches hits and 404 misses in RAM with LRU/expired eviction, and uses atomic writes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use crate::json::{app_dir, write_atomic};
use crate::net;
use crate::security;

const MAX_MEM_ENTRIES: usize = 64;
const MAX_MEM_BYTES: usize = 512 * 1024;
const MAX_FAVICON_BYTES: usize = 128 * 1024;
const MAX_DISK_FILES: usize = 500;
const PRUNE_TARGET_FILES: usize = 400;
const NEG_CACHE_TTL: Duration = Duration::from_secs(600);

struct FavMemCache {
    entries: HashMap<String, (Option<Vec<u8>>, Instant)>,
    total_bytes: usize,
}

impl FavMemCache {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            total_bytes: 0,
        }
    }

    fn get(&mut self, host: &str) -> Option<Option<Vec<u8>>> {
        let (val, at) = self.entries.get_mut(host)?;
        if val.is_none() && at.elapsed() > NEG_CACHE_TTL {
            self.entries.remove(host);
            return None;
        }
        // Touch timestamp so active icons are retained over stale entries.
        *at = Instant::now();
        Some(val.clone())
    }

    fn purge_expired_negatives(&mut self) {
        let now = Instant::now();
        self.entries
            .retain(|_, (v, at)| v.is_some() || now.duration_since(*at) <= NEG_CACHE_TTL);
    }

    fn insert(&mut self, host: String, val: Option<Vec<u8>>) {
        if let Some((Some(old), _)) = self.entries.remove(&host) {
            self.total_bytes = self.total_bytes.saturating_sub(old.len());
        }
        let add_len = val.as_ref().map_or(0, Vec::len);
        if add_len > MAX_FAVICON_BYTES {
            return;
        }
        if self.entries.len() >= MAX_MEM_ENTRIES {
            self.purge_expired_negatives();
        }
        while self.entries.len() >= MAX_MEM_ENTRIES
            || self.total_bytes.saturating_add(add_len) > MAX_MEM_BYTES
        {
            let Some(evict_k) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, at))| *at)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some((Some(old), _)) = self.entries.remove(&evict_k) {
                self.total_bytes = self.total_bytes.saturating_sub(old.len());
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(add_len);
        self.entries.insert(host, (val, Instant::now()));
    }
}

static MEM_CACHE: OnceLock<Mutex<FavMemCache>> = OnceLock::new();

fn mem_cache() -> &'static Mutex<FavMemCache> {
    MEM_CACHE.get_or_init(|| Mutex::new(FavMemCache::new()))
}

fn fnv64(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    format!("{h:016x}")
}

fn normalized_public_host(host: &str) -> Option<String> {
    let clean = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if clean.is_empty() || clean.len() > 200 || !clean.contains('.') {
        return None;
    }
    if clean
        .split('.')
        .any(|lbl| lbl.is_empty() || lbl.len() > 63 || lbl.starts_with('-') || lbl.ends_with('-'))
    {
        return None;
    }
    if !clean
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return None;
    }
    match security::classify(&format!("https://{clean}/")) {
        Ok(security::Target::Web(_)) => Some(clean),
        _ => None,
    }
}

pub fn cache_path(host: &str) -> PathBuf {
    let clean = host.trim().trim_end_matches('.').to_ascii_lowercase();
    app_dir().join("favicons").join(format!("{}.img", fnv64(&clean)))
}

/// Validates magic bytes for formats supported by stock Windows GDI+ (PNG/ICO/GIF/JPEG/BMP).
/// Explicitly excludes WebP so undecodable icons are never cached as dead entries.
fn looks_like_image(b: &[u8]) -> bool {
    if b.len() < 16 {
        return false;
    }
    b.starts_with(b"\x89PNG\r\n\x1a\n")
        || b.starts_with(b"\x00\x00\x01\x00")
        || b.starts_with(b"\x00\x00\x02\x00")
        || b.starts_with(b"GIF87a")
        || b.starts_with(b"GIF89a")
        || b.starts_with(b"\xFF\xD8\xFF")
        || b.starts_with(b"BM")
}

fn read_bounded_favicon(path: &Path) -> Option<Vec<u8>> {
    let len = std::fs::metadata(path).ok()?.len();
    if !(16..=MAX_FAVICON_BYTES as u64).contains(&len) {
        return None;
    }
    let data = std::fs::read(path).ok()?;
    if (16..=MAX_FAVICON_BYTES).contains(&data.len()) && looks_like_image(&data) {
        Some(data)
    } else {
        None
    }
}

fn prune_disk_cache(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, SystemTime)> = Vec::new();
    for ent in rd.flatten() {
        let p = ent.path();
        if p.extension().and_then(|e| e.to_str()) == Some("img") {
            let mtime = ent
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            files.push((p, mtime));
        }
    }
    if files.len() <= MAX_DISK_FILES {
        return;
    }
    files.sort_by_key(|(_, t)| *t);
    let remove_cnt = files.len().saturating_sub(PRUNE_TARGET_FILES);
    for (p, _) in files.into_iter().take(remove_cnt) {
        let _ = std::fs::remove_file(p);
    }
}

/// Returns already-cached favicon bytes from memory or disk without spawning network work.
pub fn load_cached_favicon(host: &str) -> Option<Vec<u8>> {
    let clean = normalized_public_host(host)?;
    if let Ok(mut cache) = mem_cache().lock() {
        if let Some(hit) = cache.get(&clean) {
            return hit;
        }
    }
    let path = cache_path(&clean);
    let cached = read_bounded_favicon(&path)?;
    if let Ok(mut cache) = mem_cache().lock() {
        cache.insert(clean, Some(cached.clone()));
    }
    Some(cached)
}

/// Fetches a site favicon (RAM -> disk -> direct origin `/favicon.ico` only; zero third-party leak).
pub fn fetch_favicon_bytes(host: &str) -> Option<Vec<u8>> {
    let clean = normalized_public_host(host)?;
    if let Ok(mut cache) = mem_cache().lock() {
        if let Some(hit) = cache.get(&clean) {
            return hit;
        }
    }
    let path = cache_path(&clean);
    if let Some(cached) = read_bounded_favicon(&path) {
        if let Ok(mut cache) = mem_cache().lock() {
            cache.insert(clean, Some(cached.clone()));
        }
        return Some(cached);
    }

    let mut picked: Option<Vec<u8>> = None;
    let direct_url = format!("https://{clean}/favicon.ico");
    if matches!(security::classify(&direct_url), Ok(security::Target::Web(_))) {
        if let Ok((st, _final, bytes)) = net::fetch_binary(&direct_url, MAX_FAVICON_BYTES) {
            if st == 200 && bytes.len() >= 16 && looks_like_image(&bytes) {
                picked = Some(bytes);
            }
        }
    }

    if let Some(ref data) = picked {
        if write_atomic(&path, data).is_ok() {
            if let Some(parent) = path.parent() {
                prune_disk_cache(parent);
            }
        }
    }
    if let Ok(mut cache) = mem_cache().lock() {
        cache.insert(clean, picked.clone());
    }
    picked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_and_obfuscated_ssrf_hosts_rejected() {
        for bad in [
            "",
            "localhost",
            "localhost.",
            "127.0.0.1",
            "192.168.1.10",
            "172.16.0.1",
            "100.64.0.1",
            "2130706433",
            "0x7f000001",
            "metadata.google.internal",
            "bad/host.com",
            "a..b.com",
            "-bad.com",
            "bad-.com",
        ] {
            assert!(normalized_public_host(bad).is_none(), "allowed bad host: {bad}");
            assert!(fetch_favicon_bytes(bad).is_none());
        }
        let p1 = cache_path("youtube.com");
        let p2 = cache_path("YOUTUBE.COM.");
        assert_eq!(p1, p2);
        assert!(p1.to_string_lossy().ends_with(".img"));
    }

    #[test]
    fn magic_bytes_lru_and_bounded_disk_read() {
        assert!(looks_like_image(b"\x89PNG\r\n\x1a\n00000000"));
        assert!(!looks_like_image(b"RIFF\x24\x00\x00\x00WEBPVP8 "));
        assert!(!looks_like_image(b"<html>404 Not Found</html>"));

        let mut c = FavMemCache::new();
        c.insert("old.example".into(), Some(b"\x89PNG\r\n\x1a\n00000000".to_vec()));
        c.entries.get_mut("old.example").unwrap().1 = Instant::now() - Duration::from_secs(30);
        c.insert("missing.example".into(), None);
        c.entries.get_mut("missing.example").unwrap().1 =
            Instant::now() - (NEG_CACHE_TTL + Duration::from_secs(1));
        assert_eq!(c.get("missing.example"), None);

        // Fill cache and ensure oldest entry is evicted before newer entry.
        for i in 0..MAX_MEM_ENTRIES {
            c.insert(format!("h{i}.example"), None);
        }
        assert!(c.entries.len() <= MAX_MEM_ENTRIES);
        assert!(!c.entries.contains_key("old.example"));

        let tmp = std::env::temp_dir().join(format!("lumen_fav_big_{}.img", std::process::id()));
        std::fs::write(&tmp, vec![0u8; MAX_FAVICON_BYTES + 64]).unwrap();
        assert!(read_bounded_favicon(&tmp).is_none());
        let _ = std::fs::remove_file(&tmp);
    }
}
