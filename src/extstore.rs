//! One-click Chrome Web Store (CRX3/CRX2) & Firefox Add-ons (AMO API + XPI)
//! extension downloader with Zip-Slip-safe, CRC-32-verified, symlink-rejecting,
//! overlap-checked unpacking and risky-permission inspection.
//! Zero external ZIP crates — pure-Rust ZIP parser + `miniz_oxide` DEFLATE.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::json::{Json, app_dir, parse_json};
use crate::net;
use crate::store;

const MAX_MANIFEST_BYTES: u64 = 2 * 1024 * 1024;
const MAX_TOTAL_UNCOMP: usize = 48 * 1024 * 1024;
const MAX_ENTRY_UNCOMP: usize = 20 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 2500;

/// Compile-time IEEE 802.3 / ISO 3309 CRC-32 lookup table (polynomial 0xEDB88320).
const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut c = i as u32;
        let mut j = 0;
        while j < 8 {
            c = if (c & 1) != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            j += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

/// Computes IEEE CRC-32 checksum in pure Rust with zero heap allocations.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        let idx = ((crc ^ b as u32) & 0xFF) as usize;
        crc = CRC32_TABLE[idx] ^ (crc >> 8);
    }
    !crc
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreKind {
    Chrome,
    Firefox,
}

#[derive(Clone, Debug)]
pub struct StoreEntry {
    pub name: &'static str,
    pub desc: &'static str,
    pub kind: StoreKind,
    pub id_or_slug: &'static str,
}

#[derive(Clone, Debug)]
pub struct AmoHit {
    pub name: String,
    pub slug: String,
    pub summary: String,
    pub users: u64,
}

pub const CATALOG: [StoreEntry; 10] = [
    StoreEntry {
        name: "uBlock Origin Lite",
        desc: "Ultra-fast MV3 ad and tracker blocker (low RAM)",
        kind: StoreKind::Chrome,
        id_or_slug: "ddkjiahejlhfcafbddmgiahcphecmpfh",
    },
    StoreEntry {
        name: "SponsorBlock (YouTube)",
        desc: "Automatically skips sponsored segments on YouTube",
        kind: StoreKind::Chrome,
        id_or_slug: "mnjggcdmjocbbbhaepdhchncahnbgone",
    },
    StoreEntry {
        name: "Dark Reader",
        desc: "Dark mode theme for every website",
        kind: StoreKind::Chrome,
        id_or_slug: "eimadpbcbfnmbkopoojfekhnkhdbieeh",
    },
    StoreEntry {
        name: "Return YouTube Dislike",
        desc: "Restores the YouTube dislike counter",
        kind: StoreKind::Chrome,
        id_or_slug: "gebbhagfogifgggkldgodflihgfeippi",
    },
    StoreEntry {
        name: "Bitwarden Password Manager",
        desc: "Open-source secure password vault",
        kind: StoreKind::Chrome,
        id_or_slug: "nngceckbapebfimnlniiiahkandclblb",
    },
    StoreEntry {
        name: "Enhancer for YouTube",
        desc: "YouTube quality, speed, and volume controls",
        kind: StoreKind::Chrome,
        id_or_slug: "ponfpcnoihfmfllpaingbgckeeldkhle",
    },
    StoreEntry {
        name: "Dark Reader (Firefox XPI)",
        desc: "Firefox WebExtension build — 1-click XPI install",
        kind: StoreKind::Firefox,
        id_or_slug: "darkreader",
    },
    StoreEntry {
        name: "SponsorBlock (Firefox XPI)",
        desc: "Firefox AMO edition — YouTube sponsor skipper",
        kind: StoreKind::Firefox,
        id_or_slug: "sponsorblock",
    },
    StoreEntry {
        name: "Return YouTube Dislike (Firefox)",
        desc: "Firefox AMO edition",
        kind: StoreKind::Firefox,
        id_or_slug: "return-youtube-dislikes",
    },
    StoreEntry {
        name: "Bitwarden (Firefox XPI)",
        desc: "Firefox AMO password manager add-on",
        kind: StoreKind::Firefox,
        id_or_slug: "bitwarden-password-manager",
    },
];

fn is_chrome_ext_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| (b'a'..=b'p').contains(&b))
}

fn sanitize_slug(s: &str) -> Option<String> {
    let clean: String = s
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if clean.is_empty() || clean.len() > 96 {
        None
    } else {
        Some(clean)
    }
}

/// Recognizes Chrome Web Store / Firefox Add-ons URLs or raw extension IDs.
pub fn detect_store_target(input: &str) -> Option<(StoreKind, String)> {
    let t = input.trim();
    if t.is_empty() {
        return None;
    }
    if is_chrome_ext_id(t) {
        return Some((StoreKind::Chrome, t.to_string()));
    }
    if let Some(slug) = t.strip_prefix("amo:").and_then(sanitize_slug) {
        return Some((StoreKind::Firefox, slug));
    }
    if let Some(id) = t.strip_prefix("cws:") {
        if is_chrome_ext_id(id.trim()) {
            return Some((StoreKind::Chrome, id.trim().to_string()));
        }
    }
    let lower = t.to_ascii_lowercase();
    if lower.contains("chromewebstore.google.com/detail/")
        || lower.contains("chrome.google.com/webstore/detail/")
    {
        let base = t.split(['?', '#']).next().unwrap_or(t);
        for seg in base.split('/').rev() {
            if is_chrome_ext_id(seg) {
                return Some((StoreKind::Chrome, seg.to_string()));
            }
        }
    }
    if lower.contains("addons.mozilla.org/") {
        if let Some(idx) = lower.find("/addon/") {
            let rest = &t[idx + "/addon/".len()..];
            let seg = rest.split(['/', '?', '#']).next().unwrap_or("");
            if let Some(slug) = sanitize_slug(seg) {
                return Some((StoreKind::Firefox, slug));
            }
        }
    }
    None
}

#[inline]
fn u16_le(b: &[u8], off: usize) -> Option<u16> {
    let end = off.checked_add(2)?;
    let s = b.get(off..end)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

#[inline]
fn u32_le(b: &[u8], off: usize) -> Option<u32> {
    let end = off.checked_add(4)?;
    let s = b.get(off..end)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn is_windows_reserved_stem(seg: &str) -> bool {
    let stem = seg.split('.').next().unwrap_or(seg);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM0"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT0"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn is_safe_rel_zip_path(name: &str) -> bool {
    if name.is_empty()
        || name.starts_with('/')
        || name.starts_with('\\')
        || name.contains(':')
        || name.contains('\0')
        || name.len() > 240
        || name
            .chars()
            .any(|c| c.is_control() || matches!(c, '*' | '?' | '"' | '<' | '>' | '|'))
    {
        return false;
    }
    let norm = name.replace('\\', "/");
    let mut depth = 0usize;
    for part in norm.split('/') {
        if part == ".." || part == "." || part.ends_with('.') || part.ends_with(' ') {
            return false;
        }
        if !part.is_empty() {
            if is_windows_reserved_stem(part) {
                return false;
            }
            depth += 1;
            if depth > 16 {
                return false;
            }
        }
    }
    true
}

fn extract_zip_entries(zip: &[u8], dest_dir: &Path) -> Result<usize, String> {
    if zip.len() < 22 {
        return Err("ZIP file too short".into());
    }
    let min_off = zip.len().saturating_sub(65_560);
    let eocd = (min_off..=zip.len() - 22)
        .rev()
        .find(|&i| zip.get(i..i + 4) == Some(b"PK\x05\x06"))
        .ok_or_else(|| "missing ZIP central directory".to_string())?;

    let disk_no = u16_le(zip, eocd + 4).ok_or_else(|| "EOCD error".to_string())?;
    let cd_disk = u16_le(zip, eocd + 6).ok_or_else(|| "EOCD error".to_string())?;
    if disk_no != 0 || cd_disk != 0 {
        return Err("multi-disk ZIP archives are rejected".into());
    }
    let cd_count = u16_le(zip, eocd + 10).ok_or_else(|| "EOCD error".to_string())? as usize;
    let cd_size = u32_le(zip, eocd + 12).ok_or_else(|| "EOCD size error".to_string())? as usize;
    let cd_offset = u32_le(zip, eocd + 16).ok_or_else(|| "EOCD offset".to_string())? as usize;
    if cd_count > MAX_ZIP_ENTRIES
        || cd_offset.checked_add(cd_size).is_none_or(|end| end > zip.len())
        || cd_offset > eocd
    {
        return Err("too many files or invalid ZIP offset".into());
    }

    let mut pos = cd_offset;
    let mut files_written = 0usize;
    let mut total_uncomp = 0usize;
    let mut used_ranges: BTreeMap<usize, usize> = BTreeMap::new();

    for _ in 0..cd_count {
        let sig_end = pos
            .checked_add(4)
            .ok_or_else(|| "ZIP offset overflow".to_string())?;
        if zip.get(pos..sig_end) != Some(b"PK\x01\x02") {
            return Err("invalid Central Directory record".into());
        }
        let cd_flags = u16_le(zip, pos.checked_add(8).ok_or_else(|| "CD overflow".to_string())?)
            .ok_or_else(|| "CD error".to_string())?;
        let method = u16_le(zip, pos.checked_add(10).ok_or_else(|| "CD overflow".to_string())?)
            .ok_or_else(|| "CD error".to_string())?;
        let cd_crc = u32_le(zip, pos.checked_add(16).ok_or_else(|| "CD overflow".to_string())?)
            .ok_or_else(|| "CD error".to_string())?;
        let comp_size = u32_le(zip, pos.checked_add(20).ok_or_else(|| "CD overflow".to_string())?)
            .ok_or_else(|| "CD error".to_string())? as usize;
        let uncomp_size = u32_le(zip, pos.checked_add(24).ok_or_else(|| "CD overflow".to_string())?)
            .ok_or_else(|| "CD error".to_string())? as usize;
        let name_len = u16_le(zip, pos.checked_add(28).ok_or_else(|| "CD overflow".to_string())?)
            .ok_or_else(|| "CD error".to_string())? as usize;
        let extra_len = u16_le(zip, pos.checked_add(30).ok_or_else(|| "CD overflow".to_string())?)
            .ok_or_else(|| "CD error".to_string())? as usize;
        let comment_len = u16_le(zip, pos.checked_add(32).ok_or_else(|| "CD overflow".to_string())?)
            .ok_or_else(|| "CD error".to_string())? as usize;
        let external_attr =
            u32_le(zip, pos.checked_add(38).ok_or_else(|| "CD overflow".to_string())?)
                .ok_or_else(|| "CD error".to_string())?;
        let lh_off = u32_le(zip, pos.checked_add(42).ok_or_else(|| "CD overflow".to_string())?)
            .ok_or_else(|| "CD error".to_string())? as usize;

        if (cd_flags & 0x0001) != 0 {
            return Err("encrypted ZIP entries are rejected".into());
        }

        let unix_mode = external_attr >> 16;
        let ftype = unix_mode & 0o170000;
        if ftype == 0o120000 {
            return Err("Unix symlink entry rejected".into());
        }
        if ftype != 0 && ftype != 0o100000 && ftype != 0o040000 {
            return Err("special Unix file entry rejected".into());
        }

        let name_start = pos
            .checked_add(46)
            .ok_or_else(|| "CD overflow".to_string())?;
        let name_end = name_start
            .checked_add(name_len)
            .ok_or_else(|| "CD filename overflow".to_string())?;
        let name_bytes = zip
            .get(name_start..name_end)
            .ok_or_else(|| "truncated filename".to_string())?;
        let name = std::str::from_utf8(name_bytes)
            .map_err(|_| "invalid UTF-8 ZIP filename".to_string())?;
        pos = name_end
            .checked_add(extra_len)
            .and_then(|v| v.checked_add(comment_len))
            .ok_or_else(|| "CD record overflow".to_string())?;

        if name.ends_with('/') || name.ends_with('\\') {
            continue;
        }
        if !is_safe_rel_zip_path(name) {
            return Err(format!("unsafe path rejected (Zip-Slip): {name}"));
        }
        if uncomp_size > MAX_ENTRY_UNCOMP
            || total_uncomp
                .checked_add(uncomp_size)
                .is_none_or(|t| t > MAX_TOTAL_UNCOMP)
        {
            return Err("unpacked extension too large (> 48 MB)".into());
        }
        if method == 8 && uncomp_size > comp_size.saturating_mul(128).max(262_144) {
            return Err(format!("compression ratio bomb rejected: {name}"));
        }

        let lh_sig_end = lh_off
            .checked_add(4)
            .ok_or_else(|| "local header offset overflow".to_string())?;
        if zip.get(lh_off..lh_sig_end) != Some(b"PK\x03\x04") {
            return Err(format!("invalid local header: {name}"));
        }
        let lh_flags = u16_le(zip, lh_off.checked_add(6).ok_or_else(|| "LH overflow".to_string())?)
            .ok_or_else(|| "LH error".to_string())?;
        let lh_method = u16_le(zip, lh_off.checked_add(8).ok_or_else(|| "LH overflow".to_string())?)
            .ok_or_else(|| "LH error".to_string())?;
        let lh_crc = u32_le(zip, lh_off.checked_add(14).ok_or_else(|| "LH overflow".to_string())?)
            .ok_or_else(|| "LH error".to_string())?;
        let lh_comp = u32_le(zip, lh_off.checked_add(18).ok_or_else(|| "LH overflow".to_string())?)
            .ok_or_else(|| "LH error".to_string())? as usize;
        let lh_uncomp = u32_le(zip, lh_off.checked_add(22).ok_or_else(|| "LH overflow".to_string())?)
            .ok_or_else(|| "LH error".to_string())? as usize;
        let lf_name = u16_le(zip, lh_off.checked_add(26).ok_or_else(|| "LH overflow".to_string())?)
            .ok_or_else(|| "LH error".to_string())? as usize;
        let lf_extra = u16_le(zip, lh_off.checked_add(28).ok_or_else(|| "LH overflow".to_string())?)
            .ok_or_else(|| "LH error".to_string())? as usize;

        if lh_method != method {
            return Err(format!(
                "mismatched local/central compression method: {name}"
            ));
        }
        let has_data_desc = (lh_flags & 0x0008) != 0;
        if !has_data_desc && (lh_crc != cd_crc || lh_comp != comp_size || lh_uncomp != uncomp_size)
        {
            return Err(format!("mismatched local/central metadata: {name}"));
        }

        let lh_name_start = lh_off
            .checked_add(30)
            .ok_or_else(|| "LH name overflow".to_string())?;
        let lh_name_end = lh_name_start
            .checked_add(lf_name)
            .ok_or_else(|| "LH name end overflow".to_string())?;
        let lh_name_bytes = zip
            .get(lh_name_start..lh_name_end)
            .ok_or_else(|| format!("truncated local filename: {name}"))?;
        if lh_name_bytes != name_bytes {
            return Err(format!("local header filename mismatch: {name}"));
        }

        let data_start = lh_name_end
            .checked_add(lf_extra)
            .ok_or_else(|| "LH data offset overflow".to_string())?;
        let data_end = data_start
            .checked_add(comp_size)
            .ok_or_else(|| "LH data end overflow".to_string())?;
        if data_end > cd_offset {
            return Err(format!("entry body overlaps central directory: {name}"));
        }
        // Reject overlapping ZIP entry data ranges (prevents overlapping-CD expansion bombs).
        if data_end > data_start {
            if let Some((_, &prev_end)) = used_ranges.range(..=data_start).next_back() {
                if prev_end > data_start {
                    return Err(format!("overlapping ZIP entry rejected: {name}"));
                }
            }
            if let Some((&next_start, _)) = used_ranges.range(data_start..).next() {
                if next_start < data_end {
                    return Err(format!("overlapping ZIP entry rejected: {name}"));
                }
            }
            used_ranges.insert(data_start, data_end);
        }

        let comp_slice = zip
            .get(data_start..data_end)
            .ok_or_else(|| format!("truncated entry body: {name}"))?;

        let plain: Vec<u8> = match method {
            0 => comp_slice.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(comp_slice, uncomp_size)
                .map_err(|e| format!("DEFLATE error ({name}): {e:?}"))?,
            other => {
                return Err(format!("unsupported ZIP compression ({other}): {name}"));
            }
        };
        if plain.len() != uncomp_size {
            return Err(format!("mismatched uncompressed entry size: {name}"));
        }
        let actual_crc = crc32(&plain);
        if actual_crc != cd_crc {
            return Err(format!(
                "CRC-32 mismatch ({name}): expected {cd_crc:#010x}, got {actual_crc:#010x}"
            ));
        }

        total_uncomp = total_uncomp
            .checked_add(plain.len())
            .ok_or_else(|| "total size overflow".to_string())?;
        if total_uncomp > MAX_TOTAL_UNCOMP {
            return Err("unpacked archive exceeds size limit".into());
        }

        let mut target = dest_dir.to_path_buf();
        for seg in name.replace('\\', "/").split('/') {
            if !seg.is_empty() {
                target.push(seg);
            }
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("mkdir error ({name}): {e}"))?;
        }
        std::fs::write(&target, &plain).map_err(|e| format!("write error ({name}): {e}"))?;
        files_written += 1;
    }

    if !dest_dir.join("manifest.json").is_file() {
        return Err("missing manifest.json inside unpacked extension".into());
    }
    Ok(files_written)
}

/// Unpacks a Chrome CRX2/CRX3 or Firefox XPI/ZIP archive into `dest_dir`.
/// Enforces strict Zip-Slip, symlink, CRC-32, LH/CD agreement, overlap, overflow, and DoS limits.
/// Always removes partial `dest_dir` contents if extraction fails.
pub fn extract_crx_or_zip(data: &[u8], dest_dir: &Path) -> Result<usize, String> {
    let zip_start = if data.starts_with(b"Cr24") {
        let ver = u32_le(data, 4).ok_or_else(|| "truncated CRX header".to_string())?;
        if ver == 3 {
            let hdr_len =
                u32_le(data, 8).ok_or_else(|| "truncated CRX3 header".to_string())? as usize;
            12usize
                .checked_add(hdr_len)
                .ok_or_else(|| "overflowing CRX3".to_string())?
        } else if ver == 2 {
            let pub_len = u32_le(data, 8).ok_or_else(|| "truncated CRX2".to_string())? as usize;
            let sig_len = u32_le(data, 12).ok_or_else(|| "truncated CRX2".to_string())? as usize;
            16usize
                .checked_add(pub_len)
                .and_then(|v| v.checked_add(sig_len))
                .ok_or_else(|| "overflowing CRX2".to_string())?
        } else {
            return Err(format!("unknown CRX version: {ver}"));
        }
    } else if let Some(pos) = data.windows(4).take(64).position(|w| w == b"PK\x03\x04") {
        pos
    } else {
        return Err("invalid CRX/ZIP signature".into());
    };

    let zip = data
        .get(zip_start..)
        .ok_or_else(|| "truncated ZIP data".to_string())?;

    let _ = std::fs::remove_dir_all(dest_dir);
    std::fs::create_dir_all(dest_dir).map_err(|e| format!("target dir error: {e}"))?;

    match extract_zip_entries(zip, dest_dir) {
        Ok(cnt) => Ok(cnt),
        Err(e) => {
            let _ = std::fs::remove_dir_all(dest_dir);
            Err(e)
        }
    }
}

fn read_text_capped(path: &Path, max_bytes: u64) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

pub fn read_manifest_name(ext_dir: &Path, fallback: &str) -> String {
    let Some(raw) = read_text_capped(&ext_dir.join("manifest.json"), MAX_MANIFEST_BYTES) else {
        return fallback.to_string();
    };
    let Ok(j) = parse_json(&raw) else {
        return fallback.to_string();
    };
    let raw_name = j.get("name").and_then(Json::as_str).unwrap_or(fallback);
    if let Some(inner) = raw_name
        .strip_prefix("__MSG_")
        .and_then(|s| s.strip_suffix("__"))
    {
        if !inner.is_empty()
            && inner
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            for lang in ["en", "en_US", "en_GB"] {
                let p = ext_dir.join("_locales").join(lang).join("messages.json");
                if let Some(mraw) = read_text_capped(&p, MAX_MANIFEST_BYTES) {
                    if let Ok(mj) = parse_json(&mraw) {
                        if let Some(msg) = mj
                            .get(inner)
                            .and_then(|v| v.get("message"))
                            .and_then(Json::as_str)
                        {
                            return msg.to_string();
                        }
                    }
                }
            }
        }
    }
    raw_name.to_string()
}

/// Returns high-risk permissions declared in `manifest.json` (`permissions` / `host_permissions`)
/// so the UI can warn users before installing or enabling powerful extensions.
pub fn read_manifest_risky_permissions(ext_dir: &Path) -> Vec<String> {
    const RISKY: [&str; 17] = [
        "<all_urls>",
        "*://*/*",
        "http://*/*",
        "https://*/*",
        "cookies",
        "debugger",
        "nativeMessaging",
        "webRequest",
        "webRequestBlocking",
        "scripting",
        "clipboardRead",
        "management",
        "proxy",
        "privacy",
        "history",
        "bookmarks",
        "downloads",
    ];
    let Some(raw) = read_text_capped(&ext_dir.join("manifest.json"), MAX_MANIFEST_BYTES) else {
        return Vec::new();
    };
    let Ok(j) = parse_json(&raw) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for field in ["permissions", "host_permissions", "optional_host_permissions"] {
        if let Some(arr) = j.get(field).and_then(Json::as_arr) {
            for item in arr {
                if let Some(p) = item.as_str() {
                    if RISKY.iter().any(|&r| r.eq_ignore_ascii_case(p))
                        && !found.iter().any(|x: &String| x.eq_ignore_ascii_case(p))
                    {
                        found.push(p.to_string());
                    }
                }
            }
        }
    }
    found
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExtUiInfo {
    pub popup: Option<String>,
    pub options: Option<String>,
}

fn clean_rel_ui_path(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.contains("://") || trimmed.starts_with("//") || trimmed.contains(':') {
        return None;
    }
    let s = trimmed.trim_start_matches("./").trim_start_matches('/');
    if s.is_empty()
        || s.contains("..")
        || s.contains('\\')
        || s.contains('\0')
        || s.chars().any(|c| c.is_control())
    {
        return None;
    }
    for seg in s.split('/') {
        if seg == "." || seg == ".." || seg.ends_with('.') || seg.ends_with(' ') {
            return None;
        }
        if !seg.is_empty() && is_windows_reserved_stem(seg) {
            return None;
        }
    }
    Some(s.to_string())
}

/// Reads `default_popup` and `options_ui.page` / `options_page` relative paths from `manifest.json`.
pub fn read_manifest_ui(ext_dir: &Path) -> ExtUiInfo {
    let Some(raw) = read_text_capped(&ext_dir.join("manifest.json"), MAX_MANIFEST_BYTES) else {
        return ExtUiInfo::default();
    };
    let Ok(j) = parse_json(&raw) else {
        return ExtUiInfo::default();
    };
    let popup = clean_rel_ui_path(
        j.get("action")
            .and_then(|v| v.get("default_popup"))
            .and_then(Json::as_str)
            .or_else(|| {
                j.get("browser_action")
                    .and_then(|v| v.get("default_popup"))
                    .and_then(Json::as_str)
            })
            .or_else(|| {
                j.get("page_action")
                    .and_then(|v| v.get("default_popup"))
                    .and_then(Json::as_str)
            }),
    );
    let options = clean_rel_ui_path(
        j.get("options_ui")
            .and_then(|v| v.get("page"))
            .and_then(Json::as_str)
            .or_else(|| j.get("options_page").and_then(Json::as_str)),
    );
    ExtUiInfo { popup, options }
}

/// One-click install from Chrome Web Store (downloads CRX3/CRX2, verifies post-redirect CDN, unpacks).
pub fn install_from_chrome(id_or_url: &str) -> Result<(String, PathBuf), String> {
    let (kind, id) = detect_store_target(id_or_url)
        .ok_or_else(|| "invalid Chrome Web Store ID or URL".to_string())?;
    if kind != StoreKind::Chrome {
        return install_from_firefox(id_or_url);
    }

    let urls = [
        format!(
            "https://clients2.google.com/service/update2/crx?response=redirect&os=win&arch=x64&os_arch=x64&nacl_arch=x86-64&prod=chromecrx&prodchannel=unknown&prodversion=135.0.7049.0&acceptformat=crx2,crx3&x=id%3D{id}%26uc"
        ),
        format!(
            "https://clients2.google.com/service/update2/crx?response=redirect&prodversion=135.0.7049.0&acceptformat=crx2,crx3&x=id%3D{id}%26uc"
        ),
        format!(
            "https://edge.microsoft.com/extensionwebstorebase/v1/crx?response=redirect&x=id%3D{id}%26installsource%3Dondemand%26uc"
        ),
    ];

    let mut crx_bytes: Option<Vec<u8>> = None;
    let mut last_err = String::from("Chrome Web Store download failed");
    for dl_url in &urls {
        match net::fetch_binary(dl_url, 25 * 1024 * 1024) {
            Ok((200, final_u, bytes)) if bytes.len() >= 128 => {
                if !is_trusted_extension_cdn(&final_u) {
                    last_err = "Chrome Web Store redirect to untrusted host blocked".into();
                    continue;
                }
                crx_bytes = Some(bytes);
                break;
            }
            Ok((st, _, b)) => {
                last_err = format!("Chrome Web Store HTTP {st} ({} bytes)", b.len());
            }
            Err(e) => {
                last_err = e;
            }
        }
    }
    let bytes = crx_bytes.ok_or(last_err)?;

    let dest = app_dir().join("wv2_extensions").join(format!("cws_{id}"));
    let _cnt = extract_crx_or_zip(&bytes, &dest)?;
    let name = read_manifest_name(&dest, &id);
    store::add_wv2_extension_dir(&dest.to_string_lossy());
    Ok((name, dest))
}

fn fnv64_hex(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in s.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:08x}")
}

/// Strictly allowlists official extension store CDN hosts (no wildcard `*.googleusercontent.com`).
pub(crate) fn is_trusted_extension_cdn(url: &str) -> bool {
    let Some(rest) = url.trim().strip_prefix("https://") else {
        return false;
    };
    let host = rest
        .split(['/', '?', '#', ':'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        host.as_str(),
        "clients2.google.com"
            | "clients2.googleusercontent.com"
            | "chromewebstore.google.com"
            | "addons.mozilla.org"
            | "addons.cdn.mozilla.net"
            | "edge.microsoft.com"
    )
}

/// Installs a store listing URL or verified HTTPS `.crx`/`.xpi` store download URL.
pub fn install_from_direct_url(url: &str) -> Result<(String, PathBuf), String> {
    let u = url.trim();
    if let Some((kind, id)) = detect_store_target(u) {
        return match kind {
            StoreKind::Chrome => install_from_chrome(&id),
            StoreKind::Firefox => install_from_firefox(&id),
        };
    }
    if !is_trusted_extension_cdn(u) {
        return Err("untrusted extension download host blocked".into());
    }
    let (st, final_u, bytes) = net::fetch_binary(u, 25 * 1024 * 1024)?;
    if !is_trusted_extension_cdn(&final_u) {
        return Err("extension redirect to untrusted host blocked".into());
    }
    if st != 200 || bytes.len() < 64 {
        return Err(format!("Extension download failed (HTTP {st})"));
    }
    let stem: String = u
        .split('?')
        .next()
        .unwrap_or(u)
        .rsplit('/')
        .next()
        .unwrap_or("addon")
        .trim_end_matches(".xpi")
        .trim_end_matches(".crx")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(24)
        .collect();
    let folder = if stem.is_empty() {
        format!("dl_{}", fnv64_hex(u))
    } else {
        format!("dl_{stem}_{}", fnv64_hex(u))
    };
    let dest = app_dir().join("wv2_extensions").join(folder);
    let _cnt = extract_crx_or_zip(&bytes, &dest)?;
    let name = read_manifest_name(&dest, &stem);
    store::add_wv2_extension_dir(&dest.to_string_lossy());
    Ok((name, dest))
}

fn pick_localized_str(val: Option<&Json>) -> Option<String> {
    let v = val?;
    if let Some(s) = v.as_str() {
        return Some(s.to_string());
    }
    if let Some(obj) = v.as_obj() {
        for key in ["en-US", "en-GB", "en"] {
            if let Some((_, jv)) = obj.iter().find(|(k, _)| k == key) {
                if let Some(s) = jv.as_str() {
                    return Some(s.to_string());
                }
            }
        }
        if let Some((_, jv)) = obj.first() {
            if let Some(s) = jv.as_str() {
                return Some(s.to_string());
            }
        }
    }
    None
}

/// Live search via the Firefox Add-ons (AMO v5 API).
pub fn search_firefox_addons(query: &str) -> Result<Vec<AmoHit>, String> {
    let q = query.trim();
    if q.is_empty() {
        return Err("empty search query".into());
    }
    let url = format!(
        "https://addons.mozilla.org/api/v5/addons/search/?q={}&type=extension&page_size=10&sort=users",
        net::url_encode(q)
    );
    let (status, body) = net::fetch_text(&url, 1024 * 1024)?;
    if status != 200 {
        return Err(format!("Firefox AMO API error (HTTP {status})"));
    }
    let root = parse_json(&body)?;
    let results = root
        .get("results")
        .and_then(Json::as_arr)
        .ok_or_else(|| "missing AMO results array".to_string())?;

    let mut out = Vec::new();
    for item in results {
        let slug = item
            .get("slug")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_string();
        if slug.is_empty() {
            continue;
        }
        let name = pick_localized_str(item.get("name")).unwrap_or_else(|| slug.clone());
        let summary = pick_localized_str(item.get("summary")).unwrap_or_default();
        let users = match item.get("average_daily_users") {
            Some(Json::Num(n)) if n.is_finite() && *n >= 0.0 => *n as u64,
            _ => 0,
        };
        let xpi_url = item
            .get("current_version")
            .and_then(|v| v.get("file"))
            .and_then(|f| f.get("url"))
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_string();
        if !xpi_url.is_empty() {
            out.push(AmoHit {
                name,
                slug,
                summary,
                users,
            });
        }
    }
    Ok(out)
}

/// One-click install from a Firefox Add-ons (AMO) slug or URL (verifies CDN both pre- and post-redirect).
pub fn install_from_firefox(slug_or_url: &str) -> Result<(String, PathBuf), String> {
    let slug = match detect_store_target(slug_or_url) {
        Some((StoreKind::Firefox, s)) => s,
        _ => sanitize_slug(slug_or_url)
            .ok_or_else(|| "invalid Firefox Add-ons slug or URL".to_string())?,
    };
    let meta_url = format!("https://addons.mozilla.org/api/v5/addons/addon/{slug}/");
    let (st, body) = net::fetch_text(&meta_url, 512 * 1024)?;
    if st != 200 {
        return Err(format!("Firefox Add-on not found (HTTP {st})"));
    }
    let root = parse_json(&body)?;
    let xpi_url = root
        .get("current_version")
        .and_then(|v| v.get("file"))
        .and_then(|f| f.get("url"))
        .and_then(Json::as_str)
        .ok_or_else(|| "no downloadable XPI file for this add-on".to_string())?
        .to_string();
    if !is_trusted_extension_cdn(&xpi_url) {
        return Err("untrusted XPI download host blocked".into());
    }
    let api_name = pick_localized_str(root.get("name")).unwrap_or_else(|| slug.clone());

    let (dl_st, final_u, bytes) = net::fetch_binary(&xpi_url, 25 * 1024 * 1024)?;
    if !is_trusted_extension_cdn(&final_u) {
        return Err("XPI redirect to untrusted host blocked".into());
    }
    if dl_st != 200 || bytes.len() < 64 {
        return Err(format!("XPI download error (HTTP {dl_st})"));
    }
    let dest = app_dir().join("wv2_extensions").join(format!("amo_{slug}"));
    let _cnt = extract_crx_or_zip(&bytes, &dest)?;
    let name = read_manifest_name(&dest, &api_name);
    store::add_wv2_extension_dir(&dest.to_string_lossy());
    Ok((name, dest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use miniz_oxide::deflate::compress_to_vec;

    struct ZipEntrySpec<'a> {
        cd_name: &'a str,
        lh_name: &'a str,
        plain: &'a [u8],
        use_deflate: bool,
        crc_override: Option<u32>,
        ext_attr: u32,
    }

    fn build_custom_zip(entries: &[ZipEntrySpec<'_>]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for e in entries {
            let lh_off = out.len() as u32;
            let (method, comp) = if e.use_deflate {
                (8u16, compress_to_vec(e.plain, 3))
            } else {
                (0u16, e.plain.to_vec())
            };
            let crc = e.crc_override.unwrap_or_else(|| crc32(e.plain));
            let lh_nb = e.lh_name.as_bytes();
            let cd_nb = e.cd_name.as_bytes();

            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            out.extend_from_slice(&(e.plain.len() as u32).to_le_bytes());
            out.extend_from_slice(&(lh_nb.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(lh_nb);
            out.extend_from_slice(&comp);

            cd.extend_from_slice(b"PK\x01\x02");
            cd.extend_from_slice(&0x0314u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&method.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(e.plain.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(cd_nb.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&e.ext_attr.to_le_bytes());
            cd.extend_from_slice(&lh_off.to_le_bytes());
            cd.extend_from_slice(cd_nb);
        }
        let cd_off = out.len() as u32;
        let cd_size = cd.len() as u32;
        out.extend_from_slice(&cd);
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn build_synthetic_zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let specs: Vec<_> = entries
            .iter()
            .map(|&(name, plain, use_deflate)| ZipEntrySpec {
                cd_name: name,
                lh_name: name,
                plain,
                use_deflate,
                crc_override: None,
                ext_attr: 0o100644u32 << 16,
            })
            .collect();
        build_custom_zip(&specs)
    }

    #[test]
    fn crc32_standard_vector() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0x0000_0000);
    }

    #[test]
    fn cdn_strict_exact_match_and_reserved_com0() {
        assert!(is_trusted_extension_cdn(
            "https://clients2.googleusercontent.com/crx/blobs/abc"
        ));
        assert!(!is_trusted_extension_cdn(
            "https://evil.googleusercontent.com/x.crx"
        ));
        assert!(is_trusted_extension_cdn(
            "https://addons.cdn.mozilla.net/files/x.xpi"
        ));
        assert!(!is_trusted_extension_cdn(
            "http://addons.cdn.mozilla.net/files/x.xpi"
        ));
        assert!(!is_safe_rel_zip_path("COM0.js"));
        assert!(!is_safe_rel_zip_path("LPT0.txt"));
    }

    #[test]
    fn crx3_zip_unpack_and_overlap_bomb_rejected() {
        let zip = build_synthetic_zip(&[
            (
                "manifest.json",
                br#"{"manifest_version":3,"name":"TestCRX","version":"1.0"}"#,
                true,
            ),
            ("sub/content.js", b"console.log('ok');", false),
        ]);
        let mut crx3 = Vec::new();
        crx3.extend_from_slice(b"Cr24");
        crx3.extend_from_slice(&3u32.to_le_bytes());
        let fake_hdr = b"\x00\x01\x02\x03\x04\x05";
        crx3.extend_from_slice(&(fake_hdr.len() as u32).to_le_bytes());
        crx3.extend_from_slice(fake_hdr);
        crx3.extend_from_slice(&zip);

        let dir = std::env::temp_dir().join(format!("lumen_crx3_test_{}", std::process::id()));
        let cnt = extract_crx_or_zip(&crx3, &dir).unwrap();
        assert_eq!(cnt, 2);
        let _ = std::fs::remove_dir_all(&dir);

        // Two CD entries referencing the exact same local header offset must be rejected as overlapping.
        let mut single = build_synthetic_zip(&[("a.js", b"12345678", false)]);
        let eocd = single.len() - 22;
        let cd_off = u32_le(&single, eocd + 16).unwrap() as usize;
        let cd_size = u32_le(&single, eocd + 12).unwrap() as usize;
        let first_cd = single[cd_off..cd_off + cd_size].to_vec();
        let mut overlap = single[..cd_off].to_vec();
        overlap.extend_from_slice(&first_cd);
        overlap.extend_from_slice(&first_cd);
        let new_cd_size = (first_cd.len() * 2) as u32;
        let mut tail = single[eocd..].to_vec();
        tail[8..10].copy_from_slice(&2u16.to_le_bytes());
        tail[10..12].copy_from_slice(&2u16.to_le_bytes());
        tail[12..16].copy_from_slice(&new_cd_size.to_le_bytes());
        overlap.extend_from_slice(&tail);
        single.clear();

        let dir_ov = std::env::temp_dir().join(format!("lumen_ov_test_{}", std::process::id()));
        let err = extract_crx_or_zip(&overlap, &dir_ov).unwrap_err();
        assert!(err.contains("overlapping"));
        assert!(!dir_ov.exists());

        // Prepended polyglot > 64 bytes rejected
        let mut poly = vec![0u8; 128];
        poly.extend_from_slice(&zip);
        let dir_poly = std::env::temp_dir().join(format!("lumen_poly_test_{}", std::process::id()));
        assert!(extract_crx_or_zip(&poly, &dir_poly).is_err());
    }

    #[test]
    fn risky_permissions_detected() {
        let dir = std::env::temp_dir().join(format!("lumen_perm_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("manifest.json"),
            r#"{"manifest_version":3,"name":"PowerExt","permissions":["cookies","storage","debugger"],"host_permissions":["<all_urls>"]}"#,
        )
        .unwrap();
        let perms = read_manifest_risky_permissions(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(perms.iter().any(|p| p == "cookies"));
        assert!(perms.iter().any(|p| p == "debugger"));
        assert!(perms.iter().any(|p| p == "<all_urls>"));
        assert!(!perms.iter().any(|p| p == "storage"));
    }

    #[test]
    fn manifest_ui_parsing() {
        let base = std::env::temp_dir().join(format!("lumen_ui_test_{}", std::process::id()));
        let mv3 = base.join("mv3");
        let mv2 = base.join("mv2");
        let _ = std::fs::create_dir_all(&mv3);
        let _ = std::fs::create_dir_all(&mv2);
        let _ = std::fs::write(
            mv3.join("manifest.json"),
            r#"{"manifest_version":3,"name":"uBOL","action":{"default_popup":"./popup.html"},"options_ui":{"page":"/dashboard.html"}}"#,
        );
        let _ = std::fs::write(
            mv2.join("manifest.json"),
            r#"{"manifest_version":2,"name":"OldExt","browser_action":{"default_popup":"panel.html"},"options_page":"opts.html"}"#,
        );
        assert_eq!(
            read_manifest_ui(&mv3),
            ExtUiInfo {
                popup: Some("popup.html".into()),
                options: Some("dashboard.html".into()),
            }
        );
        assert_eq!(
            read_manifest_ui(&mv2),
            ExtUiInfo {
                popup: Some("panel.html".into()),
                options: Some("opts.html".into()),
            }
        );
        assert_eq!(clean_rel_ui_path(Some("C:popup.html")), None);
        assert_eq!(clean_rel_ui_path(Some("COM0.html")), None);
        let _ = std::fs::remove_dir_all(&base);
    }
}
