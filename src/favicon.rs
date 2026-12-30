//! Website favicon fetcher with bounded in-memory + disk cache (zero external crates).
//! Enforces `security::classify` SSRF checks before any disk or network lookup,
//! caches hits and 404 misses in RAM so UI never respawns wasted threads, and
//! fetches direct `/favicon.ico` first to reuse pooled HTTP/2 sockets privately.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::json::app_dir;
use crate::net;
use crate::security;

const MAX_MEM_ENTRIES: usize = 64;
const MAX_MEM_BYTES: usize = 512 * 1024;
const MAX_FAVICON_BYTES: usize = 128 * 1024;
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
        let (val, at) = self.entries.get(host)?;
        if val.is_none() && at.elapsed() > NEG_CACHE_TTL {
            self.entries.remove(host);
            return None;
        }
        Some(val.clone())
    }

    fn insert(&mut self, host: String, val: Option<Vec<u8>>) {
        if let Some((Some(old), _)) = self.entries.remove(&host) {
            self.total_bytes = self.total_bytes.saturating_sub(old.len());
        }
        let add_len = val.as_ref().map_or(0, Vec::len);
        if add_len > MAX_FAVICON_BYTES {
            return;
        }
        while self.entries.len() >= MAX_MEM_ENTRIES
            || self.total_bytes.saturating_add(add_len) > MAX_MEM_BYTES
        {
            let Some(evict_k) = self.entries.keys().next().cloned() else {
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

fn looks_like_image(b: &[u8]) -> bool {
    if b.len() < 16 {
        return false;
    }
    b.starts_with(b"\x89PNG")
        || b.starts_with(b"\x00\x00\x01\x00")
        || b.starts_with(b"\x00\x00\x02\x00")
        || b.starts_with(b"GIF8")
        || b.starts_with(b"\xFF\xD8\xFF")
        || b.starts_with(b"BM")
        || (b.len() >= 12 && b.starts_with(b"RIFF") && &b[8..12] == b"WEBP")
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
    let cached = std::fs::read(&path).ok()?;
    if (16..=MAX_FAVICON_BYTES).contains(&cached.len()) && looks_like_image(&cached) {
        if let Ok(mut cache) = mem_cache().lock() {
            cache.insert(clean, Some(cached.clone()));
        }
        Some(cached)
    } else {
        None
    }
}

fn write_cache_atomic(path: &PathBuf, data: &[u8]) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, data).is_ok() {
        if std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::remove_file(path);
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

/// Fetches a site favicon (RAM -> disk -> direct `/favicon.ico` -> Google s2 fallback).
pub fn fetch_favicon_bytes(host: &str) -> Option<Vec<u8>> {
    let clean = normalized_public_host(host)?;
    if let Ok(mut cache) = mem_cache().lock() {
        if let Some(hit) = cache.get(&clean) {
            return hit;
        }
    }
    let path = cache_path(&clean);
    if let Ok(cached) = std::fs::read(&path) {
        if (16..=MAX_FAVICON_BYTES).contains(&cached.len()) && looks_like_image(&cached) {
            if let Ok(mut cache) = mem_cache().lock() {
                cache.insert(clean, Some(cached.clone()));
            }
            return Some(cached);
        }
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
    if picked.is_none() {
        let s2_url = format!("https://www.google.com/s2/favicons?domain={clean}&sz=32");
        if matches!(security::classify(&s2_url), Ok(security::Target::Web(_))) {
            if let Ok((st, _final, bytes)) = net::fetch_binary(&s2_url, MAX_FAVICON_BYTES) {
                if st == 200 && bytes.len() >= 16 && looks_like_image(&bytes) {
                    picked = Some(bytes);
                }
            }
        }
    }

    if let Some(ref data) = picked {
        write_cache_atomic(&path, data);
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
    fn magic_bytes_and_negative_mem_cache() {
        assert!(looks_like_image(b"\x89PNG\r\n\x1a\n00000000"));
        assert!(looks_like_image(b"RIFF\x24\x00\x00\x00WEBPVP8 "));
        assert!(!looks_like_image(b"<html>404 Not Found</html>"));

        let mut c = FavMemCache::new();
        c.insert("missing.example".into(), None);
        assert_eq!(c.get("missing.example"), Some(None));
        c.entries.get_mut("missing.example").unwrap().1 =
            Instant::now() - (NEG_CACHE_TTL + Duration::from_secs(1));
        assert_eq!(c.get("missing.example"), None);
    }
}
