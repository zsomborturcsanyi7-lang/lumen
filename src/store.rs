//! Persistent local storage: history, bookmarks, reading list, session restore,
//! downloads, settings, profile hints, and extensions.
//! No database engine or SQLite — bounded, validated, atomic hex-encoded flat files.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::json::{app_dir, write_atomic};

const MAX_HISTORY: usize = 1000;
const MAX_BOOKMARKS: usize = 500;
const MAX_READING: usize = 500;
const MAX_SESSION_TABS: usize = 64;
const MAX_DOWNLOADS: usize = 100;
const MAX_EXT_DIRS: usize = 64;
const MAX_SHIELD_ALLOWLIST: usize = 200;

const MAX_LIST_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_SMALL_FILE_BYTES: u64 = 64 * 1024;
const MAX_URL_BYTES: usize = 2048;
const MAX_TITLE_BYTES: usize = 256;
const MAX_FILENAME_BYTES: usize = 260;
const MAX_PATH_BYTES: usize = 1024;

const HEX_TABLE: &[u8; 16] = b"0123456789abcdef";

#[inline]
fn hex(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX_TABLE[(b >> 4) as usize] as char);
        out.push(HEX_TABLE[(b & 0x0f) as usize] as char);
    }
    out
}

#[inline]
fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn unhex(s: &str) -> Option<String> {
    let b = s.as_bytes();
    if b.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(b.len() / 2);
    let mut i = 0usize;
    while i < b.len() {
        let hi = hex_nibble(b[i])?;
        let lo = hex_nibble(b[i + 1])?;
        out.push((hi << 4) | lo);
        i += 2;
    }
    String::from_utf8(out).ok()
}

fn read_bounded(path: &Path, max_bytes: u64) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > max_bytes {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

#[inline]
fn has_control_bytes(s: &str) -> bool {
    s.bytes().any(|b| b < 0x20 || b == 0x7F)
}

#[inline]
fn is_http_url(u: &str) -> bool {
    if u.is_empty() || u.len() > MAX_URL_BYTES || has_control_bytes(u) {
        return false;
    }
    let b = u.as_bytes();
    b.len() >= 8
        && (b[..7].eq_ignore_ascii_case(b"http://") || b[..8].eq_ignore_ascii_case(b"https://"))
}

#[inline]
fn cap_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

fn count_valid_lines(path: &Path, max_bytes: u64, expected_tabs: Option<usize>) -> usize {
    let Some(raw) = read_bounded(path, max_bytes) else {
        return 0;
    };
    raw.lines()
        .filter(|line| {
            !line.is_empty()
                && match expected_tabs {
                    Some(n) => line.bytes().filter(|&b| b == b'\t').count() == n,
                    None => true,
                }
        })
        .count()
}

fn history_path() -> PathBuf {
    app_dir().join("history.txt")
}
fn bookmarks_path() -> PathBuf {
    app_dir().join("bookmarks.txt")
}
fn reading_list_path() -> PathBuf {
    app_dir().join("reading_list.txt")
}
fn session_path() -> PathBuf {
    app_dir().join("session.txt")
}
fn downloads_path() -> PathBuf {
    app_dir().join("downloads.txt")
}
fn settings_path() -> PathBuf {
    app_dir().join("settings.txt")
}
fn wv2_ext_list_path() -> PathBuf {
    app_dir().join("wv2_extensions.txt")
}

pub fn add_history(url: &str) {
    if !is_http_url(url) {
        return;
    }
    let p = history_path();
    let mut lines: Vec<String> = read_bounded(&p, MAX_LIST_FILE_BYTES)
        .unwrap_or_default()
        .lines()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect();
    let encoded = hex(url);
    let oversized = lines.len() > MAX_HISTORY;
    if lines.last().map(|s| s.as_str()) == Some(encoded.as_str()) {
        if oversized {
            lines.drain(..lines.len() - MAX_HISTORY);
            let _ = write_atomic(&p, lines.join("\n").as_bytes());
        }
        return;
    }
    lines.push(encoded);
    if lines.len() > MAX_HISTORY {
        lines.drain(..lines.len() - MAX_HISTORY);
    }
    let _ = write_atomic(&p, lines.join("\n").as_bytes());
}

pub fn history() -> Vec<String> {
    read_bounded(&history_path(), MAX_LIST_FILE_BYTES)
        .unwrap_or_default()
        .lines()
        .filter_map(unhex)
        .filter(|u| is_http_url(u))
        .take(MAX_HISTORY)
        .collect()
}

pub fn history_count() -> usize {
    count_valid_lines(&history_path(), MAX_LIST_FILE_BYTES, None).min(MAX_HISTORY)
}

pub fn clear_history() {
    let _ = write_atomic(&history_path(), b"");
}

pub fn add_history_bulk(urls: &[String]) -> usize {
    let p = history_path();
    let mut lines: Vec<String> = read_bounded(&p, MAX_LIST_FILE_BYTES)
        .unwrap_or_default()
        .lines()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect();
    let mut seen: HashSet<String> = lines.iter().cloned().collect();
    let mut added = 0usize;
    for u in urls {
        if !is_http_url(u) {
            continue;
        }
        let h = hex(u);
        if seen.insert(h.clone()) {
            lines.push(h);
            added += 1;
        }
    }
    let trimmed = lines.len() > MAX_HISTORY;
    if trimmed {
        lines.drain(..lines.len() - MAX_HISTORY);
    }
    if added > 0 || trimmed {
        let _ = write_atomic(&p, lines.join("\n").as_bytes());
    }
    added
}

#[derive(Clone, Debug)]
pub struct Bookmark {
    pub label: String,
    pub url: String,
}

fn default_bookmarks() -> Vec<Bookmark> {
    [
        ("DuckDuckGo", "https://lite.duckduckgo.com/lite/"),
        ("YouTube", "https://www.youtube.com/"),
        ("Spotify", "https://open.spotify.com/"),
        ("Twitch", "https://www.twitch.tv/"),
        ("Example", "https://example.com/"),
        ("Wikipedia", "https://en.wikipedia.org/wiki/Main_Page"),
    ]
    .iter()
    .map(|(l, u)| Bookmark {
        label: l.to_string(),
        url: u.to_string(),
    })
    .collect()
}

fn load_bookmarks_from(path: &Path) -> Vec<Bookmark> {
    if !path.exists() {
        return default_bookmarks();
    }
    let Some(raw) = read_bounded(path, MAX_LIST_FILE_BYTES) else {
        return default_bookmarks();
    };
    // Empty existing file means the user explicitly removed all bookmarks (do not resurrect defaults).
    if raw.trim().is_empty() {
        return Vec::new();
    }
    let mut out: Vec<Bookmark> = Vec::new();
    for line in raw.lines() {
        if out.len() >= MAX_BOOKMARKS {
            break;
        }
        let mut p = line.splitn(2, '\t');
        if let (Some(l), Some(u)) = (p.next(), p.next()) {
            if let (Some(label), Some(url)) = (unhex(l), unhex(u)) {
                if is_http_url(&url) && !has_control_bytes(&label) {
                    out.push(Bookmark {
                        label: cap_utf8(&label, MAX_TITLE_BYTES),
                        url,
                    });
                }
            }
        }
    }
    // Non-empty file with zero valid entries indicates corruption -> fall back to defaults.
    if out.is_empty() {
        default_bookmarks()
    } else {
        out
    }
}

pub fn bookmarks() -> Vec<Bookmark> {
    load_bookmarks_from(&bookmarks_path())
}

fn save_bookmarks_to(path: &Path, all: &[Bookmark]) {
    let body = all
        .iter()
        .filter(|b| is_http_url(&b.url))
        .take(MAX_BOOKMARKS)
        .map(|b| format!("{}\t{}", hex(&b.label), hex(&b.url)))
        .collect::<Vec<_>>()
        .join("\n");
    let _ = write_atomic(path, body.as_bytes());
}

fn save_bookmarks(all: &[Bookmark]) {
    save_bookmarks_to(&bookmarks_path(), all);
}

pub fn add_bookmark(label: &str, url: &str) {
    if !is_http_url(url) {
        return;
    }
    let mut all = bookmarks();
    if all.len() >= MAX_BOOKMARKS || all.iter().any(|b| b.url == url) {
        return;
    }
    let clean_lbl: String = if label.trim().is_empty() {
        url.chars().take(32).collect()
    } else {
        label.trim().chars().take(36).collect()
    };
    all.push(Bookmark {
        label: clean_lbl,
        url: url.to_string(),
    });
    save_bookmarks(&all);
}

pub fn remove_bookmark(url: &str) {
    let mut all = bookmarks();
    let before = all.len();
    all.retain(|b| b.url != url);
    if all.len() != before {
        save_bookmarks(&all);
    }
}

pub fn add_bookmarks_bulk(items: &[(String, String)]) -> usize {
    let mut all = bookmarks();
    let mut seen: HashSet<String> = all.iter().map(|b| b.url.clone()).collect();
    let mut added = 0usize;
    for (label, url) in items {
        if all.len() >= MAX_BOOKMARKS {
            break;
        }
        if !is_http_url(url) {
            continue;
        }
        if seen.insert(url.clone()) {
            let clean_lbl: String = if label.trim().is_empty() {
                url.chars().take(32).collect()
            } else {
                label.trim().chars().take(36).collect()
            };
            all.push(Bookmark {
                label: clean_lbl,
                url: url.clone(),
            });
            added += 1;
        }
    }
    if added > 0 {
        save_bookmarks(&all);
    }
    added
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn format_bookmarks_html(items: &[Bookmark]) -> (String, usize) {
    let mut out = String::from(
        "<!DOCTYPE NETSCAPE-Bookmark-file-1>\n\
         <!-- Exported by Lumen Browser -->\n\
         <META HTTP-EQUIV=\"Content-Type\" CONTENT=\"text/html; charset=UTF-8\">\n\
         <TITLE>Bookmarks</TITLE>\n\
         <H1>Bookmarks</H1>\n\
         <DL><p>\n",
    );
    let mut exported = 0usize;
    for b in items {
        if !is_http_url(&b.url) {
            continue;
        }
        out.push_str("    <DT><A HREF=\"");
        out.push_str(&escape_html(&b.url));
        out.push_str("\">");
        out.push_str(&escape_html(&b.label));
        out.push_str("</A>\n");
        exported += 1;
    }
    out.push_str("</DL><p>\n");
    (out, exported)
}

/// Exports current bookmarks in standard Netscape Bookmark HTML format (XSS-escaped).
pub fn export_bookmarks_html(path: &Path) -> Result<usize, String> {
    let all = bookmarks();
    let (html, count) = format_bookmarks_html(&all);
    write_atomic(path, html.as_bytes())?;
    Ok(count)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadingItem {
    pub title: String,
    pub url: String,
}

fn load_reading_from(path: &Path) -> Vec<ReadingItem> {
    let raw = read_bounded(path, MAX_LIST_FILE_BYTES).unwrap_or_default();
    let mut out = Vec::new();
    for line in raw.lines() {
        if out.len() >= MAX_READING {
            break;
        }
        let mut p = line.splitn(2, '\t');
        if let (Some(t), Some(u)) = (p.next(), p.next()) {
            if let (Some(title), Some(url)) = (unhex(t), unhex(u)) {
                if is_http_url(&url) && !has_control_bytes(&title) {
                    out.push(ReadingItem {
                        title: cap_utf8(&title, MAX_TITLE_BYTES),
                        url,
                    });
                }
            }
        }
    }
    out
}

fn save_reading_to(path: &Path, items: &[ReadingItem]) {
    let body = items
        .iter()
        .filter(|r| is_http_url(&r.url))
        .take(MAX_READING)
        .map(|r| format!("{}\t{}", hex(&r.title), hex(&r.url)))
        .collect::<Vec<_>>()
        .join("\n");
    let _ = write_atomic(path, body.as_bytes());
}

pub fn reading_list() -> Vec<ReadingItem> {
    load_reading_from(&reading_list_path())
}

pub fn reading_count() -> usize {
    count_valid_lines(&reading_list_path(), MAX_LIST_FILE_BYTES, Some(1)).min(MAX_READING)
}

pub fn add_reading_item(title: &str, url: &str) {
    if !is_http_url(url) {
        return;
    }
    let p = reading_list_path();
    let mut all = load_reading_from(&p);
    all.retain(|r| r.url != url);
    let clean_title: String = if title.trim().is_empty() {
        url.chars().take(120).collect()
    } else {
        title.trim().chars().take(120).collect()
    };
    all.insert(
        0,
        ReadingItem {
            title: clean_title,
            url: url.to_string(),
        },
    );
    if all.len() > MAX_READING {
        all.truncate(MAX_READING);
    }
    save_reading_to(&p, &all);
}

pub fn remove_reading_item(url: &str) {
    let p = reading_list_path();
    let mut all = load_reading_from(&p);
    let before = all.len();
    all.retain(|r| r.url != url);
    if all.len() != before {
        save_reading_to(&p, &all);
    }
}

pub fn clear_reading() {
    let _ = write_atomic(&reading_list_path(), b"");
}

fn is_valid_session_url(u: &str) -> bool {
    if u.is_empty() || u.len() > MAX_URL_BYTES || has_control_bytes(u) {
        return false;
    }
    u == "about:blank" || is_http_url(u) || u.starts_with("lumen://")
}

fn save_session_to(path: &Path, urls_and_pinned: &[(String, bool)]) {
    let mut lines = Vec::new();
    for (u, pinned) in urls_and_pinned {
        if lines.len() >= MAX_SESSION_TABS {
            break;
        }
        if is_valid_session_url(u) {
            lines.push(format!("{}\t{}", hex(u), if *pinned { 1 } else { 0 }));
        }
    }
    let _ = write_atomic(path, lines.join("\n").as_bytes());
}

fn load_session_from(path: &Path) -> Vec<(String, bool)> {
    let raw = read_bounded(path, MAX_SMALL_FILE_BYTES).unwrap_or_default();
    let mut out = Vec::new();
    for line in raw.lines() {
        if out.len() >= MAX_SESSION_TABS {
            break;
        }
        let mut p = line.splitn(2, '\t');
        if let Some(u_hex) = p.next() {
            if let Some(url) = unhex(u_hex) {
                if is_valid_session_url(&url) {
                    let pinned = p.next().is_some_and(|v| v.trim() == "1");
                    out.push((url, pinned));
                }
            }
        }
    }
    out
}

pub fn save_session(urls_and_pinned: &[(String, bool)]) {
    save_session_to(&session_path(), urls_and_pinned);
}

pub fn load_session() -> Vec<(String, bool)> {
    load_session_from(&session_path())
}

pub fn clear_session() {
    let p = session_path();
    let _ = write_atomic(&p, b"");
}

#[derive(Clone, Debug)]
pub struct DownloadItem {
    pub filename: String,
    pub path: String,
    pub url: String,
    pub size_kb: usize,
}

pub fn downloads() -> Vec<DownloadItem> {
    let raw = read_bounded(&downloads_path(), MAX_LIST_FILE_BYTES).unwrap_or_default();
    let mut out = Vec::new();
    for line in raw.lines() {
        if out.len() >= MAX_DOWNLOADS {
            break;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() == 4 {
            if let (Some(f), Some(p), Some(u), Ok(kb)) = (
                unhex(parts[0]),
                unhex(parts[1]),
                unhex(parts[2]),
                parts[3].parse::<usize>(),
            ) {
                if (u.is_empty() || is_http_url(&u))
                    && !has_control_bytes(&f)
                    && !has_control_bytes(&p)
                {
                    out.push(DownloadItem {
                        filename: cap_utf8(&f, MAX_FILENAME_BYTES),
                        path: cap_utf8(&p, MAX_PATH_BYTES),
                        url: u,
                        size_kb: kb,
                    });
                }
            }
        }
    }
    out
}

pub fn downloads_count() -> usize {
    count_valid_lines(&downloads_path(), MAX_LIST_FILE_BYTES, Some(3)).min(MAX_DOWNLOADS)
}

pub fn clear_downloads() {
    let _ = write_atomic(&downloads_path(), b"");
}

pub fn add_download(filename: &str, path: &str, url: &str, size_kb: usize) {
    if (!url.is_empty() && !is_http_url(url)) || has_control_bytes(filename) || has_control_bytes(path)
    {
        return;
    }
    let mut all = downloads();
    all.push(DownloadItem {
        filename: cap_utf8(filename, MAX_FILENAME_BYTES),
        path: cap_utf8(path, MAX_PATH_BYTES),
        url: url.to_string(),
        size_kb,
    });
    if all.len() > MAX_DOWNLOADS {
        all.drain(..all.len() - MAX_DOWNLOADS);
    }
    let body = all
        .iter()
        .map(|d| {
            format!(
                "{}\t{}\t{}\t{}",
                hex(&d.filename),
                hex(&d.path),
                hex(&d.url),
                d.size_kb
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let _ = write_atomic(&downloads_path(), body.as_bytes());
}

pub(crate) fn filter_manifest_dirs_from_raw(raw: &str) -> Vec<String> {
    raw.lines()
        .filter_map(unhex)
        .filter(|p| p.len() <= MAX_PATH_BYTES && !has_control_bytes(p))
        .filter(|p| Path::new(p).join("manifest.json").exists())
        .take(MAX_EXT_DIRS)
        .collect()
}

/// Persistent list of unpacked Chrome/Edge MV2/MV3 extension directories for the Pro engine.
pub fn wv2_extension_dirs() -> Vec<String> {
    let list_path = wv2_ext_list_path();
    if list_path.exists() {
        let raw = read_bounded(&list_path, MAX_SMALL_FILE_BYTES).unwrap_or_default();
        return filter_manifest_dirs_from_raw(&raw);
    }
    let mut out = Vec::new();
    let base = app_dir().join("wv2_extensions");
    if let Ok(rd) = std::fs::read_dir(&base) {
        for ent in rd.flatten() {
            if out.len() >= MAX_EXT_DIRS {
                break;
            }
            let p = ent.path();
            if p.is_dir() && p.join("manifest.json").exists() {
                let s = p.to_string_lossy().into_owned();
                if !out.contains(&s) {
                    out.push(s);
                }
            }
        }
    }
    out
}

pub fn add_wv2_extension_dir(dir: &str) {
    if dir.is_empty() || dir.len() > MAX_PATH_BYTES || has_control_bytes(dir) {
        return;
    }
    let mut all = wv2_extension_dirs();
    if all.len() >= MAX_EXT_DIRS || all.iter().any(|d| d.eq_ignore_ascii_case(dir)) {
        return;
    }
    all.push(dir.to_string());
    save_wv2_extension_dirs(&all);
}

pub fn remove_wv2_extension_dir(dir: &str) {
    let mut all = wv2_extension_dirs();
    let before = all.len();
    all.retain(|d| !d.eq_ignore_ascii_case(dir));
    if all.len() != before {
        save_wv2_extension_dirs(&all);
    }
}

fn save_wv2_extension_dirs(all: &[String]) {
    let body = all
        .iter()
        .take(MAX_EXT_DIRS)
        .map(|s| hex(s))
        .collect::<Vec<_>>()
        .join("\n");
    let _ = write_atomic(&wv2_ext_list_path(), body.as_bytes());
}

pub(crate) fn clean_extension_dir_list(dirs: Vec<String>) -> (Vec<String>, usize) {
    let before = dirs.len();
    let mut kept = Vec::new();
    let mut seen_dirs = HashSet::new();
    let mut seen_names = HashSet::new();
    for d in dirs {
        let p = Path::new(&d);
        if !p.join("manifest.json").exists() {
            continue;
        }
        if crate::import::is_internal_or_system_extension_dir(p) {
            continue;
        }
        let d_low = d.trim().to_ascii_lowercase();
        if !seen_dirs.insert(d_low) {
            continue;
        }
        let norm_name = crate::extstore::read_manifest_name(p, &d)
            .trim()
            .to_ascii_lowercase();
        if !norm_name.is_empty() && !seen_names.insert(norm_name) {
            continue;
        }
        kept.push(d);
    }
    let removed = before.saturating_sub(kept.len());
    (kept, removed)
}

/// Removes missing, internal system, and duplicate-named extensions.
pub fn cleanup_wv2_extensions() -> usize {
    let orig = wv2_extension_dirs();
    let (kept, removed) = clean_extension_dir_list(orig);
    if removed > 0 {
        save_wv2_extension_dirs(&kept);
    }
    removed
}

fn sanitize_allowlist_host(raw: &str) -> Option<String> {
    let h = raw.trim().trim_end_matches('.').to_ascii_lowercase();
    if h.is_empty()
        || h.len() > 253
        || !h
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        None
    } else {
        Some(h)
    }
}

fn parse_allowlist(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        if out.len() >= MAX_SHIELD_ALLOWLIST {
            break;
        }
        if let Some(h) = sanitize_allowlist_host(part) {
            if !out.contains(&h) {
                out.push(h);
            }
        }
    }
    out
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub dark_mode: bool,
    pub accent_color: usize, // 0=Sapphire, 1=Emerald, 2=Violet, 3=Coral, 4=Graphite
    pub onboarded: bool,
    pub search_engine: usize, // 0=DuckDuckGo Lite, 1=Google, 2=Bing, 3=DuckDuckGo, 4=Brave, 5=Startpage, 6=Yahoo, 7=Wikipedia
    pub images_enabled: bool,
    pub engine_policy: usize, // 0=Always Full (Pro - Default), 1=Smart Hybrid (Auto), 2=Optional Lite (Ultra-Low RAM)
    pub adblock_enabled: bool,
    pub sleep_tabs_enabled: bool,
    pub realtime_compress: bool,
    pub google_account: String, // Empty = signed out; e.g. account label or email
    pub strip_tracking: bool,
    pub homograph_guard: bool,
    pub restore_session: bool,
    pub sleep_secs: u64,
    pub discard_secs: u64,
    pub shield_allowlist: Vec<String>,
    pub compact_tabs: bool,
    pub gpu_sandbox_oop: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            dark_mode: true,
            accent_color: 0,
            onboarded: false,
            search_engine: 0,
            images_enabled: true,
            engine_policy: 0,
            adblock_enabled: true,
            sleep_tabs_enabled: true,
            realtime_compress: true,
            google_account: String::new(),
            strip_tracking: true,
            homograph_guard: true,
            restore_session: false,
            sleep_secs: 10,
            discard_secs: 60,
            shield_allowlist: Vec::new(),
            compact_tabs: false,
            gpu_sandbox_oop: false,
        }
    }
}

pub const SEARCH_ENGINES: [(&str, &str); 8] = [
    ("DuckDuckGo Lite (Lightweight)", "https://lite.duckduckgo.com/lite/?q="),
    ("Google", "https://www.google.com/search?q="),
    ("Bing", "https://www.bing.com/search?q="),
    ("DuckDuckGo", "https://duckduckgo.com/?q="),
    ("Brave Search", "https://search.brave.com/search?q="),
    ("Startpage", "https://www.startpage.com/sp/search?query="),
    ("Yahoo", "https://search.yahoo.com/search?p="),
    ("Wikipedia", "https://en.wikipedia.org/w/index.php?search="),
];

fn parse_settings_str(raw: &str) -> Settings {
    let mut s = Settings::default();
    for line in raw.lines() {
        if let Some((k, v)) = line.split_once('=') {
            match k.trim() {
                "dark_mode" => s.dark_mode = v.trim() != "0",
                "accent_color" => {
                    if let Ok(n) = v.trim().parse::<usize>() {
                        s.accent_color = n % crate::theme::ACCENT_COUNT;
                    }
                }
                "onboarded" => s.onboarded = v.trim() != "0",
                "search_engine" => {
                    if let Ok(n) = v.trim().parse::<usize>() {
                        s.search_engine = n.min(SEARCH_ENGINES.len() - 1);
                    }
                }
                "images_enabled" => s.images_enabled = v.trim() != "0",
                "engine_policy" => {
                    if let Ok(n) = v.trim().parse::<usize>() {
                        s.engine_policy = n.min(2);
                    }
                }
                "adblock_enabled" => s.adblock_enabled = v.trim() != "0",
                "sleep_tabs_enabled" => s.sleep_tabs_enabled = v.trim() != "0",
                "realtime_compress" => s.realtime_compress = v.trim() != "0",
                "google_account" => {
                    if let Some(dec) = unhex(v.trim()) {
                        if !has_control_bytes(&dec) {
                            s.google_account = cap_utf8(&dec, MAX_TITLE_BYTES);
                        }
                    }
                }
                "strip_tracking" => s.strip_tracking = v.trim() != "0",
                "homograph_guard" => s.homograph_guard = v.trim() != "0",
                "restore_session" => s.restore_session = v.trim() != "0",
                "sleep_secs" => {
                    if let Ok(n) = v.trim().parse::<u64>() {
                        s.sleep_secs = n.clamp(3, 300);
                    }
                }
                "discard_secs" => {
                    if let Ok(n) = v.trim().parse::<u64>() {
                        s.discard_secs = n.clamp(15, 1800);
                    }
                }
                "shield_allowlist" => s.shield_allowlist = parse_allowlist(v),
                "compact_tabs" => s.compact_tabs = v.trim() != "0",
                "gpu_sandbox_oop" => s.gpu_sandbox_oop = v.trim() != "0",
                _ => {}
            }
        }
    }
    s
}

fn serialize_settings(s: &Settings) -> String {
    let allowlist = s
        .shield_allowlist
        .iter()
        .filter_map(|h| sanitize_allowlist_host(h))
        .take(MAX_SHIELD_ALLOWLIST)
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "dark_mode={}\naccent_color={}\nonboarded={}\nsearch_engine={}\nimages_enabled={}\nengine_policy={}\nadblock_enabled={}\nsleep_tabs_enabled={}\nrealtime_compress={}\ngoogle_account={}\nstrip_tracking={}\nhomograph_guard={}\nrestore_session={}\nsleep_secs={}\ndiscard_secs={}\nshield_allowlist={}\ncompact_tabs={}\ngpu_sandbox_oop={}\n",
        if s.dark_mode { 1 } else { 0 },
        s.accent_color % crate::theme::ACCENT_COUNT,
        if s.onboarded { 1 } else { 0 },
        s.search_engine,
        if s.images_enabled { 1 } else { 0 },
        s.engine_policy,
        if s.adblock_enabled { 1 } else { 0 },
        if s.sleep_tabs_enabled { 1 } else { 0 },
        if s.realtime_compress { 1 } else { 0 },
        hex(&s.google_account),
        if s.strip_tracking { 1 } else { 0 },
        if s.homograph_guard { 1 } else { 0 },
        if s.restore_session { 1 } else { 0 },
        s.sleep_secs.clamp(3, 300),
        s.discard_secs.clamp(15, 1800),
        allowlist,
        if s.compact_tabs { 1 } else { 0 },
        if s.gpu_sandbox_oop { 1 } else { 0 },
    )
}

pub fn load_settings() -> Settings {
    let raw = read_bounded(&settings_path(), MAX_SMALL_FILE_BYTES).unwrap_or_default();
    parse_settings_str(&raw)
}

pub fn save_settings(s: &Settings) {
    let _ = write_atomic(&settings_path(), serialize_settings(s).as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_roundtrip() {
        let samples = [
            "",
            "https://example.com/a?b=1",
            "Árvíztűrő tükörfúrógép 🚀",
            "\x00\x0a\x0d\t",
        ];
        for s in samples {
            let h = hex(s);
            assert_eq!(unhex(&h).as_deref(), Some(s));
        }
        assert_eq!(unhex("0g"), None);
        assert_eq!(unhex("abc"), None);
    }

    #[test]
    fn settings_roundtrip_and_backwards_compat() {
        let old = parse_settings_str("dark_mode=0\nengine_policy=2\n");
        assert!(!old.dark_mode);
        assert_eq!(old.engine_policy, 2);
        assert!(old.strip_tracking);
        assert!(old.homograph_guard);
        assert!(!old.restore_session);
        assert_eq!(old.sleep_secs, 10);
        assert_eq!(old.discard_secs, 60);
        assert!(old.shield_allowlist.is_empty());
        assert!(!old.compact_tabs);
        assert!(!old.gpu_sandbox_oop);

        let mut custom = Settings::default();
        custom.strip_tracking = false;
        custom.homograph_guard = false;
        custom.restore_session = true;
        custom.sleep_secs = 6;
        custom.discard_secs = 45;
        custom.compact_tabs = true;
        custom.gpu_sandbox_oop = true;
        custom.shield_allowlist = vec!["Example.COM".into(), "bad,host".into(), "news.org".into()];
        let parsed = parse_settings_str(&serialize_settings(&custom));
        assert!(!parsed.strip_tracking);
        assert!(!parsed.homograph_guard);
        assert!(parsed.restore_session);
        assert_eq!(parsed.sleep_secs, 6);
        assert_eq!(parsed.discard_secs, 45);
        assert!(parsed.compact_tabs);
        assert!(parsed.gpu_sandbox_oop);
        assert_eq!(parsed.shield_allowlist, vec!["example.com", "news.org"]);
    }

    #[test]
    fn reading_list_and_session_roundtrip() {
        let dir = std::env::temp_dir().join(format!("lumen_lists_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let rl_path = dir.join("reading.txt");
        let items = vec![
            ReadingItem {
                title: "Rust Book".into(),
                url: "https://doc.rust-lang.org/book/".into(),
            },
            ReadingItem {
                title: "XSS".into(),
                url: "javascript:alert(1)".into(),
            },
        ];
        save_reading_to(&rl_path, &items);
        let loaded_rl = load_reading_from(&rl_path);
        assert_eq!(loaded_rl.len(), 1);
        assert_eq!(loaded_rl[0].title, "Rust Book");
        assert_eq!(count_valid_lines(&rl_path, MAX_LIST_FILE_BYTES, Some(1)), 1);

        let sess_path = dir.join("session.txt");
        let tabs = vec![
            ("https://example.com/".to_string(), true),
            ("lumen://security".to_string(), false),
            ("javascript:evil()".to_string(), false),
        ];
        save_session_to(&sess_path, &tabs);
        let loaded_sess = load_session_from(&sess_path);
        assert_eq!(
            loaded_sess,
            vec![
                ("https://example.com/".to_string(), true),
                ("lumen://security".to_string(), false),
            ]
        );

        let (html, cnt) = format_bookmarks_html(&[
            Bookmark {
                label: "A & <B>".into(),
                url: "https://example.com/?x=1&y=2".into(),
            },
            Bookmark {
                label: "Evil".into(),
                url: "javascript:alert(1)".into(),
            },
        ]);
        assert_eq!(cnt, 1);
        assert!(html.contains("A &amp; &lt;B&gt;"));
        assert!(html.contains("https://example.com/?x=1&amp;y=2"));
        assert!(!html.contains("javascript:"));

        // Bookmarks: missing -> defaults; empty existing -> empty; corrupt -> defaults.
        let bm_missing = dir.join("bm_missing.txt");
        assert!(!load_bookmarks_from(&bm_missing).is_empty());
        let bm_empty = dir.join("bm_empty.txt");
        std::fs::write(&bm_empty, b"").unwrap();
        assert!(load_bookmarks_from(&bm_empty).is_empty());
        let bm_corrupt = dir.join("bm_corrupt.txt");
        std::fs::write(&bm_corrupt, b"not_hex\t!!!").unwrap();
        assert!(!load_bookmarks_from(&bm_corrupt).is_empty());

        // Oversized file rejected by read_bounded without allocating.
        let big = dir.join("big.txt");
        std::fs::write(&big, vec![b'a'; 128]).unwrap();
        assert!(read_bounded(&big, 64).is_none());

        assert!(!is_http_url("javascript:alert(1)"));
        assert!(!is_http_url("https://example.com/\r\nX"));
        assert!(is_http_url("https://example.com/ok"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ext_list_filtering_works() {
        let tmp = std::env::temp_dir().join(format!("lumen_store_test_{}", std::process::id()));
        let valid_dir = tmp.join("ext_ok");
        let missing_dir = tmp.join("ext_missing");
        let _ = std::fs::create_dir_all(&valid_dir);
        let _ = std::fs::write(valid_dir.join("manifest.json"), "{}");
        let raw = format!(
            "{}\n{}\n",
            hex(&valid_dir.to_string_lossy()),
            hex(&missing_dir.to_string_lossy())
        );
        let got = filter_manifest_dirs_from_raw(&raw);
        let _ = std::fs::remove_dir_all(&tmp);
        assert_eq!(got.len(), 1);
        assert!(got[0].ends_with("ext_ok"));
        assert!(filter_manifest_dirs_from_raw("").is_empty());
    }

    #[test]
    fn ext_cleanup_filters_duplicates_and_system() {
        let tmp = std::env::temp_dir().join(format!("lumen_cleanup_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let d1 = tmp.join("ext1");
        let d2 = tmp.join("ext2");
        let d_sys = tmp.join("sys");
        std::fs::create_dir_all(&d1).unwrap();
        std::fs::create_dir_all(&d2).unwrap();
        std::fs::create_dir_all(&d_sys).unwrap();
        std::fs::write(
            d1.join("manifest.json"),
            r#"{"name":"Cookie-Editor","version":"1.0"}"#,
        )
        .unwrap();
        std::fs::write(
            d2.join("manifest.json"),
            r#"{"name":"Cookie-Editor","version":"1.1"}"#,
        )
        .unwrap();
        std::fs::write(
            d_sys.join("manifest.json"),
            r#"{"name":"Microsoft Edge Helper","version":"1.0"}"#,
        )
        .unwrap();

        let (kept, removed) = clean_extension_dir_list(vec![
            d1.to_string_lossy().into_owned(),
            d2.to_string_lossy().into_owned(),
            d_sys.to_string_lossy().into_owned(),
            tmp.join("missing").to_string_lossy().into_owned(),
        ]);
        let _ = std::fs::remove_dir_all(&tmp);
        assert_eq!(removed, 3);
        assert_eq!(kept.len(), 1);
    }
}
