//! Memory-bounded, DEFLATE-compressed LRU cache for HTML pages and images.
//! Uses `miniz_oxide` DEFLATE compression with strict decompression size caps
//! and shrinks backing buffers on clear so RAM returns to the OS immediately.

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use miniz_oxide::deflate::compress_to_vec;
use miniz_oxide::inflate::decompress_to_vec_with_limit;

const MAX_PAGES: usize = 32;
const MAX_PAGE_BYTES: usize = 3 * 1024 * 1024;
const MAX_RAW_PAGE_BYTES: usize = 3 * 1024 * 1024;
const MAX_COMPRESSED_PAGE_BYTES: usize = 1536 * 1024;
const PAGE_TTL: Duration = Duration::from_secs(300);

const MAX_IMAGES: usize = 36;
const MAX_IMAGE_BYTES: usize = 3 * 1024 * 1024;
const MAX_SINGLE_IMAGE_BYTES: usize = 1024 * 1024;

#[derive(Clone, Debug)]
pub struct CachedPage {
    pub final_url: String,
    pub status: u32,
    pub body: String,
}

struct CompressedPage {
    url: String,
    final_url: String,
    status: u32,
    body_z: Vec<u8>,
    stored: Instant,
}

struct PageCache {
    entries: VecDeque<CompressedPage>,
    total_bytes: usize,
}

impl PageCache {
    fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            total_bytes: 0,
        }
    }

    fn prune_expired(&mut self, now: Instant) {
        let mut new_bytes = 0usize;
        self.entries.retain(|e| {
            let alive = now.duration_since(e.stored) <= PAGE_TTL;
            if alive {
                new_bytes = new_bytes.saturating_add(e.body_z.len());
            }
            alive
        });
        self.total_bytes = new_bytes;
    }

    fn has(&mut self, url: &str) -> bool {
        let now = Instant::now();
        let Some(pos) = self.entries.iter().position(|e| e.url == url) else {
            return false;
        };
        if now.duration_since(self.entries[pos].stored) > PAGE_TTL {
            if let Some(old) = self.entries.remove(pos) {
                self.total_bytes = self.total_bytes.saturating_sub(old.body_z.len());
            }
            return false;
        }
        true
    }

    fn get(&mut self, url: &str) -> Option<CachedPage> {
        let now = Instant::now();
        let pos = self.entries.iter().position(|e| e.url == url)?;
        if now.duration_since(self.entries[pos].stored) > PAGE_TTL {
            if let Some(old) = self.entries.remove(pos) {
                self.total_bytes = self.total_bytes.saturating_sub(old.body_z.len());
            }
            return None;
        }
        let item = self.entries.remove(pos)?;
        let raw = match decompress_to_vec_with_limit(&item.body_z, MAX_RAW_PAGE_BYTES) {
            Ok(v) => v,
            Err(_) => {
                self.total_bytes = self.total_bytes.saturating_sub(item.body_z.len());
                return None;
            }
        };
        let Ok(body) = String::from_utf8(raw) else {
            self.total_bytes = self.total_bytes.saturating_sub(item.body_z.len());
            return None;
        };
        let res = CachedPage {
            final_url: item.final_url.clone(),
            status: item.status,
            body,
        };
        self.entries.push_back(item);
        Some(res)
    }

    fn put(&mut self, url: String, final_url: String, status: u32, body: &str) {
        if body.len() > MAX_RAW_PAGE_BYTES {
            return;
        }
        let body_z = compress_to_vec(body.as_bytes(), 1);
        let z_len = body_z.len();
        if z_len > MAX_COMPRESSED_PAGE_BYTES {
            return;
        }
        let now = Instant::now();
        self.prune_expired(now);
        if let Some(pos) = self.entries.iter().position(|e| e.url == url) {
            if let Some(old) = self.entries.remove(pos) {
                self.total_bytes = self.total_bytes.saturating_sub(old.body_z.len());
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(z_len);
        self.entries.push_back(CompressedPage {
            url,
            final_url,
            status,
            body_z,
            stored: now,
        });
        while self.entries.len() > MAX_PAGES || self.total_bytes > MAX_PAGE_BYTES {
            if let Some(old) = self.entries.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(old.body_z.len());
            } else {
                break;
            }
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.entries.shrink_to_fit();
        self.total_bytes = 0;
    }
}

struct ImgEntry {
    url: String,
    bytes: Vec<u8>,
}

struct ImgCache {
    entries: VecDeque<ImgEntry>,
    total_bytes: usize,
}

impl ImgCache {
    fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            total_bytes: 0,
        }
    }

    fn get(&mut self, url: &str) -> Option<Vec<u8>> {
        let pos = self.entries.iter().position(|e| e.url == url)?;
        let item = self.entries.remove(pos)?;
        let bytes = item.bytes.clone();
        self.entries.push_back(item);
        Some(bytes)
    }

    fn put(&mut self, url: String, bytes: Vec<u8>) {
        if url.len() > 2048 || bytes.is_empty() || bytes.len() > MAX_SINGLE_IMAGE_BYTES {
            return;
        }
        if let Some(pos) = self.entries.iter().position(|e| e.url == url) {
            if let Some(old) = self.entries.remove(pos) {
                self.total_bytes = self.total_bytes.saturating_sub(old.bytes.len());
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes.len());
        self.entries.push_back(ImgEntry { url, bytes });
        while self.entries.len() > MAX_IMAGES || self.total_bytes > MAX_IMAGE_BYTES {
            if let Some(old) = self.entries.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(old.bytes.len());
            } else {
                break;
            }
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.entries.shrink_to_fit();
        self.total_bytes = 0;
    }
}

static PAGES: OnceLock<Mutex<PageCache>> = OnceLock::new();
static IMAGES: OnceLock<Mutex<ImgCache>> = OnceLock::new();

fn pages() -> &'static Mutex<PageCache> {
    PAGES.get_or_init(|| Mutex::new(PageCache::new()))
}

fn images() -> &'static Mutex<ImgCache> {
    IMAGES.get_or_init(|| Mutex::new(ImgCache::new()))
}

pub fn get_page(url: &str) -> Option<CachedPage> {
    pages().lock().ok()?.get(url)
}

pub fn put_page(url: String, final_url: String, status: u32, body: String) {
    if let Ok(mut c) = pages().lock() {
        c.put(url, final_url, status, &body);
    }
}

pub fn has_page(url: &str) -> bool {
    pages().lock().ok().is_some_and(|mut c| c.has(url))
}

pub fn get_image(url: &str) -> Option<Vec<u8>> {
    images().lock().ok()?.get(url)
}

pub fn put_image(url: String, bytes: Vec<u8>) {
    if let Ok(mut c) = images().lock() {
        c.put(url, bytes);
    }
}

pub fn stats() -> (usize, usize, usize, usize) {
    let (pc, pb) = pages()
        .lock()
        .ok()
        .map(|c| (c.entries.len(), c.total_bytes))
        .unwrap_or((0, 0));
    let (ic, ib) = images()
        .lock()
        .ok()
        .map(|c| (c.entries.len(), c.total_bytes))
        .unwrap_or((0, 0));
    (pc, pb, ic, ib)
}

pub fn clear_all() {
    if let Ok(mut c) = pages().lock() {
        c.clear();
    }
    if let Ok(mut c) = images().lock() {
        c.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_cache_roundtrip_and_clear() {
        let mut c = PageCache::new();
        let u = "https://cache-test.example/a".to_string();
        c.put(u.clone(), u.clone(), 200, "<h1>Hello</h1>");
        assert!(c.has(&u));
        let hit = c.get(&u).expect("missing cache hit");
        assert_eq!(hit.body, "<h1>Hello</h1>");
        assert_eq!(hit.status, 200);
        c.clear();
        assert!(!c.has(&u));
        assert_eq!(c.total_bytes, 0);
    }

    #[test]
    fn expired_page_evicted_on_has_check() {
        let mut c = PageCache::new();
        let u = "https://expired.example/".to_string();
        c.put(u.clone(), u.clone(), 200, "<p>old</p>");
        c.entries[0].stored = Instant::now() - (PAGE_TTL + Duration::from_secs(1));
        assert!(!c.has(&u));
        assert_eq!(c.total_bytes, 0);
        assert!(c.entries.is_empty());
    }

    #[test]
    fn deflate_compression_smaller() {
        let mut c = PageCache::new();
        let big = "<div class='card'>Lumen HTML sample block</div>".repeat(120);
        let u = "https://deflate-test.example/".to_string();
        c.put(u.clone(), u.clone(), 200, &big);
        assert!(
            c.total_bytes < big.len() * 40 / 100,
            "compressed size ({}) should be < 40% of original ({})",
            c.total_bytes,
            big.len()
        );
        let hit = c.get(&u).unwrap();
        assert_eq!(hit.body, big);
    }

    #[test]
    fn image_cache_enforces_byte_cap() {
        let mut c = ImgCache::new();
        for i in 0..8 {
            c.put(format!("https://img.example/{i}.png"), vec![1u8; 512 * 1024]);
        }
        assert!(c.total_bytes <= MAX_IMAGE_BYTES);
        assert!(c.get("https://img.example/0.png").is_none());
        assert!(c.get("https://img.example/7.png").is_some());
        c.clear();
        assert_eq!(c.total_bytes, 0);
    }
}
