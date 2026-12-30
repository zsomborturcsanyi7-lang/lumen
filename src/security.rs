//! Security boundary — core principle: **deny by default**.
//! Zero external crates, no regex: every check uses explicit Rust std validation.
//! Opens only user-requested HTTP/HTTPS targets or allowlisted `lumen://` pages,
//! rejecting unsafe schemes, homograph phishing domains, known offline threat hosts,
//! dangerous download names/extensions, and private/loopback SSRF addresses.

use std::net::IpAddr;
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Blank,
    Internal(String),
    Web(String),
}

const ALLOWED_INTERNAL: [&str; 11] = [
    "history",
    "bookmarks",
    "downloads",
    "settings",
    "extensions",
    "import",
    "welcome",
    "ticket",
    "security",
    "reading",
    "warning",
];

#[inline]
fn find_ci(hay: &str, needle: &str) -> Option<usize> {
    find_bytes_ci(hay.as_bytes(), needle.as_bytes())
}

#[inline]
fn find_bytes_ci(h: &[u8], n: &[u8]) -> Option<usize> {
    if n.is_empty() || n.len() > h.len() {
        return None;
    }
    let first = n[0].to_ascii_lowercase();
    let limit = h.len() - n.len();
    let mut i = 0usize;
    while i <= limit {
        if h[i].to_ascii_lowercase() == first
            && h[i + 1..i + n.len()]
                .iter()
                .zip(&n[1..])
                .all(|(a, b)| a.to_ascii_lowercase() == b.to_ascii_lowercase())
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn has_spoof_chars(s: &str) -> bool {
    s.chars().any(is_spoof_char)
}

#[inline]
fn is_spoof_char(c: char) -> bool {
    matches!(
        c,
        '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'
    )
}

#[inline]
fn normalize_unicode_dots(s: &str) -> String {
    if !s
        .chars()
        .any(|c| matches!(c, '\u{3002}' | '\u{FF0E}' | '\u{FF61}'))
    {
        return s.to_string();
    }
    s.chars()
        .map(|c| match c {
            '\u{3002}' | '\u{FF0E}' | '\u{FF61}' => '.',
            other => other,
        })
        .collect()
}

fn parse_ip_part(seg: &str) -> Option<u32> {
    if seg.is_empty() {
        return None;
    }
    if let Some(hex) = seg.strip_prefix("0x").or_else(|| seg.strip_prefix("0X")) {
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        return u32::from_str_radix(hex, 16).ok();
    }
    if seg.starts_with('0') && seg.len() > 1 {
        if !seg.bytes().all(|b| matches!(b, b'0'..=b'7')) {
            return None;
        }
        return u32::from_str_radix(seg, 8).ok();
    }
    if !seg.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    seg.parse::<u32>().ok()
}

/// Detects decimal (`2130706433`), hex (`0x7f000001`), octal (`0177.0.0.1`), and short IPv4 (`127.1`).
pub fn parse_obfuscated_ipv4(host: &str) -> Option<u32> {
    let norm = normalize_unicode_dots(host.trim());
    let h = norm.trim_end_matches('.');
    if h.is_empty() {
        return None;
    }
    let mut vals = [0u32; 4];
    let mut count = 0usize;
    for p in h.split('.') {
        if count >= 4 {
            return None;
        }
        vals[count] = parse_ip_part(p)?;
        count += 1;
    }
    match count {
        1 => Some(vals[0]),
        2 => {
            if vals[0] <= 0xff && vals[1] <= 0x00ff_ffff {
                Some((vals[0] << 24) | vals[1])
            } else {
                None
            }
        }
        3 => {
            if vals[0] <= 0xff && vals[1] <= 0xff && vals[2] <= 0xffff {
                Some((vals[0] << 24) | (vals[1] << 16) | vals[2])
            } else {
                None
            }
        }
        4 => {
            if vals.iter().all(|&v| v <= 0xff) {
                Some((vals[0] << 24) | (vals[1] << 16) | (vals[2] << 8) | vals[3])
            } else {
                None
            }
        }
        _ => None,
    }
}

fn is_private_ipv4_u32(ip: u32) -> bool {
    let a = (ip >> 24) as u8;
    let b = ((ip >> 16) & 0xff) as u8;
    a == 0
        || a == 10
        || a == 127
        || (a == 100 && (64..=127).contains(&b))
        || (a == 169 && b == 254)
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 168)
        || a >= 224
}

/// Checks whether a resolved `IpAddr` is loopback, private, link-local, CGNAT, multicast,
/// unspecified, IPv4-mapped/compatible private, or NAT64-embedded private.
pub fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_private_ipv4_u32(u32::from(v4)),
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            let oct = v6.octets();
            let tail_v4 = u32::from_be_bytes([oct[12], oct[13], oct[14], oct[15]]);
            let ipv4_compat = seg[0..6] == [0; 6] && is_private_ipv4_u32(tail_v4);
            let nat64_private = seg[0] == 0x0064 && seg[1] == 0xff9b && is_private_ipv4_u32(tail_v4);
            v6.is_loopback()
                || v6.is_unspecified()
                || (seg[0] & 0xfe00) == 0xfc00
                || (seg[0] & 0xffc0) == 0xfe80
                || v6.to_ipv4_mapped().is_some_and(|m| is_private_ipv4_u32(u32::from(m)))
                || ipv4_compat
                || nat64_private
        }
    }
}

fn is_private_host(host: &str) -> bool {
    let norm = normalize_unicode_dots(host);
    let h = norm.trim_end_matches('.').to_ascii_lowercase();
    if h.is_empty()
        || h == "localhost"
        || h.ends_with(".localhost")
        || h == "localhost.localdomain"
        || h == "metadata.google.internal"
        || h == "metadata.goog"
        || h == "instance-data"
    {
        return true;
    }
    if h.ends_with(".local")
        || h.ends_with(".internal")
        || h.ends_with(".arpa")
        || h.ends_with(".onion")
    {
        return true;
    }
    if let Some(ip) = parse_obfuscated_ipv4(&h) {
        return is_private_ipv4_u32(ip);
    }
    let clean_v6 = h.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = clean_v6.parse::<IpAddr>() {
        return is_private_ip(ip);
    }
    false
}

/// Pure-Rust FIPS 180-4 SHA-256 returning the first 8 bytes (used for offline threat DB lookups).
pub fn sha256_host_prefix(host: &str) -> [u8; 8] {
    let norm = normalize_unicode_dots(host.trim()).trim_end_matches('.').to_ascii_lowercase();
    let digest = sha256(norm.as_bytes());
    [
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ]
}

fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut msg = Vec::with_capacity(((data.len() + 9 + 63) / 64) * 64);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for chunk in msg.chunks_exact(64) {
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

const THREAT_DB_MAGIC: &[u8; 8] = b"LMNTDB01";
const THREAT_DB_MAX_ENTRIES: usize = 2_000_000;
const THREAT_DB_MAX_BYTES: u64 = 16 * 1024 * 1024 + 16;

/// Parses and validates an offline sorted SHA-256 host-prefix threat database (`LMNTDB01`).
/// Header: 8-byte magic + u32 LE version (`1`) + u32 LE entry_count. Body: sorted `[u8; 8]` prefixes.
pub fn parse_threat_db_bytes(data: &[u8]) -> Result<Vec<[u8; 8]>, String> {
    if data.len() < 16 {
        return Err("threat_db too short".into());
    }
    if &data[0..8] != THREAT_DB_MAGIC {
        return Err("invalid threat_db magic".into());
    }
    let ver = u32::from_le_bytes([data[8], data[9], data[10], data[11]]);
    if ver != 1 {
        return Err(format!("unsupported threat_db version: {ver}"));
    }
    let count = u32::from_le_bytes([data[12], data[13], data[14], data[15]]) as usize;
    if count > THREAT_DB_MAX_ENTRIES {
        return Err("threat_db exceeds entry cap".into());
    }
    let expected = 16usize
        .checked_add(count.checked_mul(8).ok_or_else(|| "threat_db size overflow".to_string())?)
        .ok_or_else(|| "threat_db size overflow".to_string())?;
    if data.len() != expected {
        return Err("threat_db length mismatch".into());
    }
    let mut entries = Vec::with_capacity(count);
    let body = &data[16..];
    for chunk in body.chunks_exact(8) {
        let e = [
            chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
        ];
        if let Some(prev) = entries.last() {
            if e < *prev {
                return Err("threat_db entries are not sorted".into());
            }
        }
        entries.push(e);
    }
    Ok(entries)
}

static THREAT_DB: OnceLock<Mutex<Option<Vec<[u8; 8]>>>> = OnceLock::new();

fn load_threat_db_from_disk() -> Vec<[u8; 8]> {
    let p = crate::json::app_dir().join("threat_db.bin");
    let Ok(meta) = std::fs::metadata(&p) else {
        return Vec::new();
    };
    if !meta.is_file() || meta.len() > THREAT_DB_MAX_BYTES {
        return Vec::new();
    }
    let Ok(bytes) = std::fs::read(&p) else {
        return Vec::new();
    };
    parse_threat_db_bytes(&bytes).unwrap_or_default()
}

fn ensure_threat_db_loaded<R>(f: impl FnOnce(&[[u8; 8]]) -> R) -> R {
    let cell = THREAT_DB.get_or_init(|| Mutex::new(None));
    let mut guard = match cell.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    if guard.is_none() {
        *guard = Some(load_threat_db_from_disk());
    }
    f(guard.as_deref().unwrap_or(&[]))
}

/// Reloads `%APPDATA%\lumen\threat_db.bin` from disk (zero network calls) and returns entry count.
#[allow(dead_code)]
pub fn reload_threat_db() -> usize {
    let fresh = load_threat_db_from_disk();
    let len = fresh.len();
    let cell = THREAT_DB.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = cell.lock() {
        *guard = Some(fresh);
    }
    len
}

pub fn threat_db_count() -> usize {
    ensure_threat_db_loaded(|entries| entries.len())
}

fn host_matches_threat_entries(entries: &[[u8; 8]], host: &str) -> bool {
    if entries.is_empty() {
        return false;
    }
    let norm = normalize_unicode_dots(host.trim());
    let mut bare = norm.trim_end_matches('.');
    if !bare.starts_with('[') {
        if let Some((h, p)) = bare.rsplit_once(':') {
            if p.bytes().all(|b| b.is_ascii_digit()) {
                bare = h;
            }
        }
    }
    let lower = bare.to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    let mut tail = lower.as_str();
    loop {
        let pref = sha256_host_prefix(tail);
        if entries.binary_search(&pref).is_ok() {
            return true;
        }
        let Some(dot) = tail.find('.') else {
            break;
        };
        let next = &tail[dot + 1..];
        if !next.contains('.') {
            break;
        }
        tail = next;
    }
    false
}

/// Checks `host` and its parent domains against the optional offline `threat_db.bin` (zero telemetry).
pub fn is_known_threat_host(host: &str) -> bool {
    ensure_threat_db_loaded(|entries| host_matches_threat_entries(entries, host))
}

/// Pure-Rust RFC 3492 Bootstring/Punycode decoder for `xn--` DNS labels.
fn decode_punycode(input: &str) -> Option<String> {
    const BASE: u32 = 36;
    const TMIN: u32 = 1;
    const TMAX: u32 = 26;
    const SKEW: u32 = 38;
    const DAMP: u32 = 700;
    const INITIAL_BIAS: u32 = 72;
    const INITIAL_N: u32 = 128;

    if input.is_empty() || input.len() > 253 {
        return None;
    }
    let bytes = input.as_bytes();
    let mut output: Vec<char> = Vec::new();
    let mut idx = 0usize;
    if let Some(delim) = bytes.iter().rposition(|&b| b == b'-') {
        for &b in &bytes[..delim] {
            if !b.is_ascii() {
                return None;
            }
            output.push(b as char);
        }
        idx = delim + 1;
    }

    let mut n = INITIAL_N;
    let mut i = 0u32;
    let mut bias = INITIAL_BIAS;
    let mut first = true;

    while idx < bytes.len() {
        let oldi = i;
        let mut w = 1u32;
        let mut k = BASE;
        loop {
            if idx >= bytes.len() {
                return None;
            }
            let b = bytes[idx].to_ascii_lowercase();
            idx += 1;
            let digit = match b {
                b'a'..=b'z' => (b - b'a') as u32,
                b'0'..=b'9' => (b - b'0' + 26) as u32,
                _ => return None,
            };
            let prod = digit.checked_mul(w)?;
            i = i.checked_add(prod)?;
            let t = if k <= bias {
                TMIN
            } else if k >= bias + TMAX {
                TMAX
            } else {
                k - bias
            };
            if digit < t {
                break;
            }
            let base_minus_t = BASE - t;
            w = w.checked_mul(base_minus_t)?;
            k = k.checked_add(BASE)?;
        }

        let out_len_plus1 = (output.len() as u32).checked_add(1)?;
        let mut delta = i - oldi;
        delta = if first { delta / DAMP } else { delta >> 1 };
        first = false;
        delta = delta.checked_add(delta / out_len_plus1)?;
        let mut k_adapt = 0u32;
        while delta > ((BASE - TMIN) * TMAX) / 2 {
            delta /= BASE - TMIN;
            k_adapt += BASE;
        }
        bias = k_adapt + (((BASE - TMIN + 1) * delta) / (delta + SKEW));

        n = n.checked_add(i / out_len_plus1)?;
        i %= out_len_plus1;
        let ch = char::from_u32(n)?;
        if output.len() >= 128 {
            return None;
        }
        output.insert(i as usize, ch);
        i += 1;
    }

    Some(output.into_iter().collect())
}

#[inline]
fn is_latin_script(c: char) -> bool {
    c.is_ascii_alphabetic() || matches!(c, '\u{00C0}'..='\u{024F}' | '\u{1E00}'..='\u{1EFF}')
}

#[inline]
fn is_cyrillic_script(c: char) -> bool {
    matches!(
        c,
        '\u{0400}'..='\u{052F}' | '\u{2DE0}'..='\u{2DFF}' | '\u{A640}'..='\u{A69F}'
    )
}

#[inline]
fn is_greek_script(c: char) -> bool {
    matches!(c, '\u{0370}'..='\u{03FF}' | '\u{1F00}'..='\u{1FFF}')
}

#[inline]
fn is_armenian_script(c: char) -> bool {
    matches!(c, '\u{0530}'..='\u{058F}')
}

#[inline]
fn is_combining_or_fullwidth_spoof(c: char) -> bool {
    matches!(
        c,
        '\u{0300}'..='\u{036F}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}'
            | '\u{FE20}'..='\u{FE2F}'
            | '\u{FF10}'..='\u{FF19}'
            | '\u{FF21}'..='\u{FF3A}'
            | '\u{FF41}'..='\u{FF5A}'
    )
}

#[inline]
fn is_latin_confusable_non_ascii(c: char) -> bool {
    matches!(
        c,
        '\u{0430}' | '\u{0410}' // а / А
        | '\u{0435}' | '\u{0415}' // е / Е
        | '\u{043E}' | '\u{041E}' // о / О
        | '\u{0440}' | '\u{0420}' // р / Р
        | '\u{0441}' | '\u{0421}' // с / С
        | '\u{0445}' | '\u{0425}' // х / Х
        | '\u{0443}' | '\u{0423}' // у / У
        | '\u{0456}' | '\u{0406}' // і / І
        | '\u{0457}' | '\u{0407}' // ї / Ї
        | '\u{0458}' | '\u{0408}' // ј / Ј
        | '\u{0455}' | '\u{0405}' // ѕ / Ѕ
        | '\u{04CF}' | '\u{04C0}' // ӏ / Ӏ
        | '\u{043A}' | '\u{041A}' // к / К
        | '\u{043C}' | '\u{041C}' // м / М
        | '\u{04BB}' | '\u{04BA}' // һ / Һ
        | '\u{0493}' | '\u{0492}' // ғ / Ғ
        | '\u{0501}' | '\u{0500}' // ԁ / Ԁ
        | '\u{051B}' | '\u{051D}' // ԛ / ԝ
        | '\u{0422}' | '\u{0412}' | '\u{041D}' // Т / В / Н
        | '\u{03B1}' | '\u{0391}' // α / Α
        | '\u{03B5}' | '\u{0395}' // ε / Ε
        | '\u{03BF}' | '\u{039F}' // ο / Ο
        | '\u{03C1}' | '\u{03A1}' // ρ / Ρ
        | '\u{03BD}' | '\u{039D}' // ν / Ν
        | '\u{03BA}' | '\u{039A}' // κ / Κ
        | '\u{03C4}' | '\u{03A4}' // τ / Τ
        | '\u{03C7}' | '\u{03A7}' // χ / Χ
        | '\u{03B9}' | '\u{0399}' // ι / Ι
        | '\u{03BC}' | '\u{039C}' // μ / Μ
        | '\u{03C5}' | '\u{03B7}' | '\u{03C9}' // υ / η / ω
    )
}

fn is_high_risk_tld(tld: &str) -> bool {
    matches!(
        tld,
        "com"
            | "net"
            | "org"
            | "io"
            | "app"
            | "co"
            | "dev"
            | "me"
            | "info"
            | "biz"
            | "ai"
            | "gg"
            | "bank"
            | "pay"
            | "login"
            | "shop"
            | "cloud"
            | "xyz"
            | "online"
            | "site"
            | "top"
            | "gov"
            | "edu"
            | "mil"
            | "uk"
            | "de"
            | "fr"
            | "eu"
            | "hu"
            | "us"
            | "ca"
            | "au"
            | "nl"
            | "es"
            | "it"
            | "jp"
            | "tv"
            | "live"
            | "store"
            | "tech"
            | "pro"
            | "vip"
            | "win"
            | "link"
            | "click"
            | "support"
            | "security"
            | "account"
            | "wallet"
            | "finance"
            | "club"
            | "fun"
            | "icu"
            | "buzz"
            | "cfd"
            | "sbs"
            | "zip"
            | "mov"
    )
}

/// Detects IDN / Unicode homograph phishing domains (mixed Latin/Cyrillic/Greek/Armenian scripts,
/// invalid `xn--` punycode, invisible/BiDi/combining/fullwidth spoofing chars, or whole-label
/// confusable spoofing under high-risk TLDs such as `xn--80ak6aa92e.com` -> `аррӏе.com`).
pub fn is_suspicious_homograph(host: &str) -> bool {
    let norm = normalize_unicode_dots(host.trim());
    let mut h = norm.trim_end_matches('.');
    if h.is_empty() {
        return false;
    }
    if has_spoof_chars(h) {
        return true;
    }
    if !h.starts_with('[') {
        if let Some((bare, port)) = h.rsplit_once(':') {
            if port.bytes().all(|b| b.is_ascii_digit()) {
                h = bare;
            }
        }
    }
    let lower_tld = h.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    let generic_tld = is_high_risk_tld(&lower_tld);

    for raw_label in h.split('.') {
        if raw_label.is_empty() {
            continue;
        }
        let is_puny = raw_label.len() > 4 && raw_label[..4].eq_ignore_ascii_case("xn--");
        let decoded_buf;
        let label = if is_puny {
            match decode_punycode(&raw_label[4..]) {
                Some(d) => {
                    decoded_buf = d;
                    decoded_buf.as_str()
                }
                None => return true,
            }
        } else {
            raw_label
        };

        let (mut latin, mut cyr, mut grk, mut arm) = (false, false, false, false);
        let mut alpha_non_ascii = 0usize;
        let mut confusable_non_ascii = 0usize;
        for c in label.chars() {
            if is_spoof_char(c) || is_combining_or_fullwidth_spoof(c) {
                return true;
            }
            if is_latin_script(c) {
                latin = true;
            } else if is_cyrillic_script(c) {
                cyr = true;
                alpha_non_ascii += 1;
                if is_latin_confusable_non_ascii(c) {
                    confusable_non_ascii += 1;
                }
            } else if is_greek_script(c) {
                grk = true;
                alpha_non_ascii += 1;
                if is_latin_confusable_non_ascii(c) {
                    confusable_non_ascii += 1;
                }
            } else if is_armenian_script(c) {
                arm = true;
            }
        }
        if (latin && (cyr || grk || arm)) || (cyr && grk) || (arm && (cyr || grk)) {
            return true;
        }
        if generic_tld
            && (cyr || grk)
            && !latin
            && alpha_non_ascii >= 3
            && confusable_non_ascii == alpha_non_ascii
        {
            return true;
        }
    }
    false
}

fn is_reserved_win_stem(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    matches!(
        stem.as_str(),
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

fn clean_ext_token(name: &str) -> &str {
    let trimmed = name.trim_end_matches(|c: char| c == '.' || c.is_whitespace() || is_spoof_char(c));
    match trimmed.rsplit_once('.') {
        Some((_, ext)) => ext,
        None => "",
    }
}

/// Returns `true` if the filename ends in a risky executable, script, shortcut, installer,
/// or disk-image extension that warrants blocking or explicit user confirmation.
pub fn is_dangerous_download_ext(filename_or_path: &str) -> bool {
    let base = filename_or_path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(filename_or_path);
    let base = base.split(':').next().unwrap_or(base);
    let ext = clean_ext_token(base).to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "exe"
            | "msi"
            | "msix"
            | "msixbundle"
            | "msp"
            | "mst"
            | "scr"
            | "pif"
            | "com"
            | "bat"
            | "cmd"
            | "ps1"
            | "psm1"
            | "psd1"
            | "ps1xml"
            | "hta"
            | "lnk"
            | "url"
            | "reg"
            | "vbs"
            | "vbe"
            | "js"
            | "jse"
            | "wsf"
            | "wsh"
            | "msc"
            | "cpl"
            | "jar"
            | "iso"
            | "img"
            | "vhd"
            | "vhdx"
            | "cab"
            | "chm"
            | "scf"
            | "settingcontent-ms"
            | "appinstaller"
            | "appx"
            | "appxbundle"
            | "inf"
            | "dll"
            | "sys"
            | "drv"
            | "ocx"
            | "gadget"
            | "diagcab"
    )
}

/// Detects deceptive double-extension downloads such as `invoice.pdf.exe` or `photo.jpg.scr`.
pub fn has_double_extension(filename: &str) -> bool {
    let base = filename.rsplit(['/', '\\']).next().unwrap_or(filename);
    let base = base.split(':').next().unwrap_or(base);
    if !is_dangerous_download_ext(base) {
        return false;
    }
    let trimmed = base.trim_end_matches(|c: char| c == '.' || c.is_whitespace() || is_spoof_char(c));
    let Some((stem, _last)) = trimmed.rsplit_once('.') else {
        return false;
    };
    let Some((_, inner)) = stem.rsplit_once('.') else {
        return false;
    };
    let inner_low = inner.to_ascii_lowercase();
    matches!(
        inner_low.as_str(),
        "pdf"
            | "doc"
            | "docx"
            | "xls"
            | "xlsx"
            | "ppt"
            | "pptx"
            | "txt"
            | "csv"
            | "rtf"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "mp3"
            | "mp4"
            | "wav"
            | "zip"
            | "rar"
            | "7z"
    )
}

/// Sanitizes a download filename: strips paths, BiDi/invisible spoofing chars, control chars,
/// NTFS ADS (`:stream`), trailing dots/spaces, and Windows reserved names (`COM0-9`/`LPT0-9`),
/// preserving the final extension(s) **before** truncating the stem to stay within 80 chars.
pub fn sanitize_download_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let no_ads = base.split(':').next().unwrap_or(base);
    let filtered: String = no_ads
        .chars()
        .filter(|&c| {
            !c.is_control()
                && !is_spoof_char(c)
                && !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
                && (c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' '))
        })
        .collect();
    let collapsed = filtered.trim().trim_end_matches(|c| c == '.' || c == ' ');
    let collapsed = collapsed.trim_start_matches(|c| c == '.' || c == ' ');
    if collapsed.is_empty() {
        return "download.bin".to_string();
    }

    // Separate up to two extensions (e.g. `.pdf.exe`) before truncating stem so `.exe` is never cut off.
    let (stem_raw, ext_suffix) = if let Some((left, ext1)) = collapsed.rsplit_once('.') {
        if !ext1.is_empty() && ext1.len() <= 16 {
            if let Some((stem2, ext2)) = left.rsplit_once('.') {
                if !ext2.is_empty() && ext2.len() <= 8 && is_dangerous_download_ext(collapsed) {
                    (stem2, format!(".{ext2}.{ext1}"))
                } else {
                    (left, format!(".{ext1}"))
                }
            } else {
                (left, format!(".{ext1}"))
            }
        } else {
            (collapsed, String::new())
        }
    } else {
        (collapsed, String::new())
    };

    let clean_stem = stem_raw.replace("..", "_");
    let max_stem = 80usize.saturating_sub(ext_suffix.len()).max(8);
    let mut trunc_stem: String = clean_stem.chars().take(max_stem).collect();
    trunc_stem = trunc_stem
        .trim_end_matches(|c| c == '.' || c == ' ')
        .to_string();
    let mut candidate = if trunc_stem.is_empty() {
        format!("download{}", if ext_suffix.is_empty() { ".bin" } else { &ext_suffix })
    } else {
        format!("{trunc_stem}{ext_suffix}")
    };
    while candidate.contains("..") {
        candidate = candidate.replace("..", "_");
    }
    if candidate.is_empty() || candidate.starts_with('.') || is_reserved_win_stem(&candidate) {
        return if ext_suffix.is_empty() {
            "download.bin".to_string()
        } else {
            format!("download{ext_suffix}")
        };
    }
    candidate
}

fn is_tracking_param(key: &str) -> bool {
    if key.len() >= 4 && key[..4].eq_ignore_ascii_case("utm_") {
        return true;
    }
    key.eq_ignore_ascii_case("fbclid")
        || key.eq_ignore_ascii_case("gclid")
        || key.eq_ignore_ascii_case("gclsrc")
        || key.eq_ignore_ascii_case("dclid")
        || key.eq_ignore_ascii_case("gbraid")
        || key.eq_ignore_ascii_case("wbraid")
        || key.eq_ignore_ascii_case("msclkid")
        || key.eq_ignore_ascii_case("yclid")
        || key.eq_ignore_ascii_case("ymclid")
        || key.eq_ignore_ascii_case("mc_cid")
        || key.eq_ignore_ascii_case("mc_eid")
        || key.eq_ignore_ascii_case("igshid")
        || key.eq_ignore_ascii_case("igsh")
        || key.eq_ignore_ascii_case("_ga")
        || key.eq_ignore_ascii_case("_gl")
        || key.eq_ignore_ascii_case("_hsenc")
        || key.eq_ignore_ascii_case("_hsmi")
        || key.eq_ignore_ascii_case("mkt_tok")
        || key.eq_ignore_ascii_case("vero_id")
        || key.eq_ignore_ascii_case("vero_conv")
        || key.eq_ignore_ascii_case("oly_anon_id")
        || key.eq_ignore_ascii_case("oly_enc_id")
        || key.eq_ignore_ascii_case("rb_clickid")
        || key.eq_ignore_ascii_case("s_kwcid")
        || key.eq_ignore_ascii_case("twclid")
        || key.eq_ignore_ascii_case("ttclid")
        || key.eq_ignore_ascii_case("li_fat_id")
        || key.eq_ignore_ascii_case("epik")
        || key.eq_ignore_ascii_case("wickedid")
        || key.eq_ignore_ascii_case("zanpid")
}

fn is_sensitive_param(key: &str) -> bool {
    key.eq_ignore_ascii_case("code")
        || key.eq_ignore_ascii_case("state")
        || key.eq_ignore_ascii_case("id_token")
        || key.eq_ignore_ascii_case("access_token")
        || key.eq_ignore_ascii_case("refresh_token")
        || key.eq_ignore_ascii_case("token")
        || key.eq_ignore_ascii_case("auth")
        || key.eq_ignore_ascii_case("session")
        || key.eq_ignore_ascii_case("sessionid")
        || key.eq_ignore_ascii_case("sid")
        || key.eq_ignore_ascii_case("apikey")
        || key.eq_ignore_ascii_case("api_key")
        || key.eq_ignore_ascii_case("key")
        || key.eq_ignore_ascii_case("secret")
        || key.eq_ignore_ascii_case("sig")
        || key.eq_ignore_ascii_case("signature")
        || key.eq_ignore_ascii_case("password")
        || key.eq_ignore_ascii_case("passwd")
        || key.eq_ignore_ascii_case("pwd")
        || key.eq_ignore_ascii_case("oauth_token")
        || key.eq_ignore_ascii_case("oauth_verifier")
        || key.eq_ignore_ascii_case("samlrequest")
        || key.eq_ignore_ascii_case("samlresponse")
        || key.eq_ignore_ascii_case("jwt")
        || key.eq_ignore_ascii_case("nonce")
        || key.eq_ignore_ascii_case("csrf")
        || key.eq_ignore_ascii_case("xsrf")
}

fn strip_query_params_by(url: &str, drop_fn: impl Fn(&str) -> bool) -> String {
    let (without_frag, frag) = match url.find('#') {
        Some(pos) => (&url[..pos], &url[pos..]),
        None => (url, ""),
    };
    let Some(qpos) = without_frag.find('?') else {
        return url.to_string();
    };
    let base = &without_frag[..qpos];
    let query = &without_frag[qpos + 1..];
    if query.is_empty() {
        return url.to_string();
    }

    let mut kept_any = false;
    let mut dropped_any = false;
    let mut out = String::with_capacity(url.len());
    out.push_str(base);
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let key = pair.split('=').next().unwrap_or("");
        if drop_fn(key) {
            dropped_any = true;
            continue;
        }
        out.push(if kept_any { '&' } else { '?' });
        out.push_str(pair);
        kept_any = true;
    }
    if !dropped_any {
        return url.to_string();
    }
    out.push_str(frag);
    out
}

fn is_auth_or_sensitive_url(before_query: &str, query: &str) -> bool {
    const PATH_SKIP: [&[u8]; 12] = [
        b"/oauth",
        b"/login",
        b"/signin",
        b"/sign-in",
        b"/sso",
        b"/callback",
        b"/authorize",
        b"/token",
        b"/logout",
        b"/checkout",
        b"/captcha",
        b"/cdn-cgi/",
    ];
    let pb = before_query.as_bytes();
    if PATH_SKIP.iter().any(|pat| find_bytes_ci(pb, pat).is_some()) {
        return true;
    }
    if let Some(pos) = find_bytes_ci(pb, b"/auth") {
        let after = pb.get(pos + 5).copied();
        if after.is_none() || after == Some(b'/') {
            return true;
        }
    }
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let key = pair.split('=').next().unwrap_or("");
        if is_sensitive_param(key)
            || key.eq_ignore_ascii_case("redirect_uri")
            || key.eq_ignore_ascii_case("challenge")
            || (key.len() >= 6 && key[..6].eq_ignore_ascii_case("oauth_"))
        {
            return true;
        }
    }
    false
}

/// Strips well-known ad/analytics tracking query parameters while leaving OAuth, login,
/// callback, captcha, and normal functional query parameters untouched.
pub fn strip_tracking_params(url: &str) -> String {
    let without_frag = match url.find('#') {
        Some(pos) => &url[..pos],
        None => url,
    };
    let Some(qpos) = without_frag.find('?') else {
        return url.to_string();
    };
    if is_auth_or_sensitive_url(&without_frag[..qpos], &without_frag[qpos + 1..]) {
        return url.to_string();
    }
    strip_query_params_by(url, is_tracking_param)
}

/// Strips OAuth codes, tokens, API keys, session IDs, and passwords before writing `history.txt`.
pub fn strip_sensitive_query_params(url: &str) -> String {
    strip_query_params_by(url, is_sensitive_param)
}

/// Validates and canonicalizes a user-supplied URL.
/// Rejects: `javascript:`, `data:`, `vbscript:`, `file:`, `chrome:`, `action:`, `about:`
/// (except `about:blank` / `about:newtab`), private/loopback IPs (SSRF),
/// embedded userinfo credentials, non-443/80 ports, CRLF, `..`, and backslashes.
pub fn classify(input: &str) -> Result<Target, String> {
    let s = input.trim();
    if s.is_empty()
        || s.eq_ignore_ascii_case("about:blank")
        || s.eq_ignore_ascii_case("about:newtab")
    {
        return Ok(Target::Blank);
    }

    if s.chars().any(|c| c.is_control() || c.is_whitespace()) || has_spoof_chars(s) {
        return Err("disallowed character in URL".into());
    }
    if find_ci(s, "..").is_some()
        || find_ci(s, "%2e%2e").is_some()
        || find_ci(s, "%2e.").is_some()
        || find_ci(s, ".%2e").is_some()
        || find_ci(s, "%252e").is_some()
        || find_ci(s, "%00").is_some()
        || find_ci(s, "%5c").is_some()
        || s.contains('\\')
    {
        return Err("disallowed path segment in URL".into());
    }

    if s.len() >= 8 && s[..8].eq_ignore_ascii_case("lumen://") {
        let page = s[8..].trim_matches('/').to_ascii_lowercase();
        if ALLOWED_INTERNAL.contains(&page.as_str()) {
            return Ok(Target::Internal(page));
        }
        return Err(format!("unknown internal page: lumen://{page}"));
    }

    if let Some(i) = s.find(':') {
        if i > 0 && s[..i].bytes().all(|b| b.is_ascii_alphabetic()) {
            let scheme = &s[..i];
            if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
                return Err(format!("disallowed scheme: {}", scheme.to_ascii_lowercase()));
            }
        }
    }

    let (secure, rest) = if s.len() >= 8 && s[..8].eq_ignore_ascii_case("https://") {
        (true, &s[8..])
    } else if s.len() >= 7 && s[..7].eq_ignore_ascii_case("http://") {
        (false, &s[7..])
    } else if !s.contains("://") && s.chars().next().is_some_and(|c| c.is_ascii_alphanumeric()) {
        (true, s)
    } else {
        return Err("only http/https URLs are allowed".into());
    };
    if rest.is_empty() {
        return Err("missing hostname".into());
    }

    let end = rest
        .find(|c| c == '/' || c == '?' || c == '#')
        .unwrap_or(rest.len());
    let authority = &rest[..end];
    let path = if end < rest.len() { &rest[end..] } else { "/" };

    if authority.contains('@') {
        return Err("embedded credentials are disallowed in URLs".into());
    }

    let (host, port) = if let Some((h, p)) = authority.rsplit_once(':') {
        let parsed = p.parse::<u16>().map_err(|_| "invalid port".to_string())?;
        (h, Some(parsed))
    } else {
        (authority, None)
    };
    let host_dot_norm = normalize_unicode_dots(host);
    let host_norm = host_dot_norm.trim_end_matches('.');
    if host_norm.is_empty() || host_norm.contains("..") {
        return Err("missing hostname".into());
    }
    if host_norm.starts_with('[')
        || host_norm.contains(']')
        || host_norm.parse::<IpAddr>().is_ok()
        || parse_obfuscated_ipv4(host_norm).is_some()
    {
        return Err("direct IP addresses are disallowed".into());
    }
    if !host_norm
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err("invalid hostname".into());
    }
    if is_private_host(host_norm) {
        return Err("private network addresses are blocked (SSRF)".into());
    }

    if let Some(p) = port {
        if p != if secure { 443 } else { 80 } {
            return Err("only standard ports 80/443 are allowed".into());
        }
    }
    let scheme = if secure { "https" } else { "http" };
    Ok(Target::Web(format!("{scheme}://{host_norm}{path}")))
}

fn is_safe_subframe_data_uri(u: &str) -> bool {
    let rest = &u[5..];
    let Some(comma) = rest.find(',') else {
        return false;
    };
    let meta = rest[..comma].trim();
    let media = meta
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if media.is_empty() || media == "text/plain" || media == "text/css" {
        return true;
    }
    if media.contains("html")
        || media.contains("xhtml")
        || media.contains("svg")
        || media.contains("javascript")
        || media.contains("ecmascript")
        || media.contains("xml")
    {
        return false;
    }
    matches!(
        media.as_str(),
        "image/png"
            | "image/jpeg"
            | "image/jpg"
            | "image/gif"
            | "image/webp"
            | "image/bmp"
            | "image/x-icon"
            | "image/vnd.microsoft.icon"
            | "application/font-woff"
            | "application/font-woff2"
            | "font/woff"
            | "font/woff2"
            | "font/ttf"
    )
}

/// Validates Pro WebView2 navigations & popup targets (blocks dangerous protocols, control/BiDi
/// characters, embedded credentials, backslash authority confusion, Unicode-dot SSRF, top-level
/// `data:` and `blob:`, while keeping auth/Turnstile `about:blank`, safe subframes, and extensions working).
pub fn is_safe_webview_nav(url: &str, is_top_level: bool) -> bool {
    let u = url.trim();
    if u.is_empty()
        || u.chars()
            .any(|c| c.is_control() || matches!(c, '\r' | '\n' | '\t'))
        || has_spoof_chars(u)
    {
        return false;
    }
    if u.eq_ignore_ascii_case("about:blank") || u.eq_ignore_ascii_case("about:srcdoc") {
        return true;
    }
    let ub = u.as_bytes();
    if (ub.len() >= 19 && ub[..19].eq_ignore_ascii_case(b"chrome-extension://"))
        || (ub.len() >= 12 && ub[..12].eq_ignore_ascii_case(b"extension://"))
    {
        return true;
    }
    if ub.len() >= 5 && ub[..5].eq_ignore_ascii_case(b"blob:") {
        return !is_top_level;
    }
    if ub.len() >= 5 && ub[..5].eq_ignore_ascii_case(b"data:") {
        return !is_top_level && is_safe_subframe_data_uri(u);
    }
    let rest = if ub.len() >= 8 && ub[..8].eq_ignore_ascii_case(b"https://") {
        &u[8..]
    } else if ub.len() >= 7 && ub[..7].eq_ignore_ascii_case(b"http://") {
        &u[7..]
    } else {
        return false;
    };
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    if auth.is_empty()
        || auth.contains('@')
        || auth.contains('\\')
        || auth.contains('%')
        || auth.chars().any(char::is_whitespace)
    {
        return false;
    }
    let host = if auth.starts_with('[') {
        let Some(end_br) = auth.find(']') else {
            return false;
        };
        let tail = &auth[end_br + 1..];
        if !tail.is_empty() {
            let Some(p) = tail.strip_prefix(':') else {
                return false;
            };
            if p.parse::<u16>().ok().filter(|&v| v > 0).is_none() {
                return false;
            }
        }
        &auth[1..end_br]
    } else if let Some((h, p)) = auth.rsplit_once(':') {
        if p.parse::<u16>().ok().filter(|&v| v > 0).is_none() {
            return false;
        }
        h
    } else {
        auth
    };
    !is_private_host(host)
}

/// Restricts automated `postMessage` extension installs strictly to official store origins.
pub fn is_trusted_extension_origin(url: &str) -> bool {
    let low = url.trim().to_ascii_lowercase();
    low.starts_with("https://chromewebstore.google.com/")
        || low.starts_with("https://chrome.google.com/webstore/")
        || low.starts_with("https://addons.mozilla.org/")
        || low.starts_with("https://microsoftedge.microsoft.com/")
}

/// Sanitizes href/src/action attributes in HTML so only valid HTTP/HTTPS URLs survive.
pub fn safe_href(href: &str, base: &str) -> Option<String> {
    let trimmed = href.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let resolved = crate::net::resolve(base, trimmed);
    match classify(&resolved) {
        Ok(Target::Web(u)) => Some(u),
        _ => None,
    }
}

fn starts_with_unsafe_uri(val: &str) -> bool {
    let mut norm = [0u8; 16];
    let mut len = 0usize;
    let unquoted = val.trim().trim_matches(|c| c == '"' || c == '\'');
    for &b in unquoted.as_bytes() {
        if b.is_ascii_control() || b.is_ascii_whitespace() {
            continue;
        }
        norm[len] = b.to_ascii_lowercase();
        len += 1;
        if len == norm.len() {
            break;
        }
    }
    let s = &norm[..len];
    s.starts_with(b"javascript:")
        || s.starts_with(b"vbscript:")
        || s.starts_with(b"data:")
        || s.starts_with(b"action:")
        || s.starts_with(b"lumen:")
}

/// Appends `tag_inner` to `out` with all `on*=` event handlers, `srcdoc`/`formaction`,
/// and unsafe attribute URIs (`javascript:`, `vbscript:`, `data:`, `action:`, `lumen:`) stripped.
fn strip_event_attrs_into(out: &mut String, tag_inner: &str) {
    let b = tag_inner.as_bytes();
    let mut i = 0;
    while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'/' {
        let ch = tag_inner[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    while i < b.len() {
        let sep_start = i;
        while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b'/') {
            i += 1;
        }
        if i >= b.len() {
            out.push_str(&tag_inner[sep_start..]);
            break;
        }
        let attr_start = i;
        while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'=' && b[i] != b'/' {
            i += 1;
        }
        let attr_name = &tag_inner[attr_start..i];
        let mut val_start = i;
        let mut val_end = i;
        let mut j = i;
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
        if j < b.len() && b[j] == b'=' {
            j += 1;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            val_start = j;
            if j < b.len() && (b[j] == b'"' || b[j] == b'\'') {
                let q = b[j];
                j += 1;
                while j < b.len() && b[j] != q {
                    j += 1;
                }
                if j < b.len() {
                    j += 1;
                }
                val_end = j;
            } else {
                while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'/' {
                    j += 1;
                }
                val_end = j;
            }
        }
        let ab = attr_name.as_bytes();
        let is_event = (ab.len() > 2
            && ab[0].eq_ignore_ascii_case(&b'o')
            && ab[1].eq_ignore_ascii_case(&b'n')
            && ab[2].is_ascii_alphabetic())
            || attr_name.eq_ignore_ascii_case("srcdoc")
            || attr_name.eq_ignore_ascii_case("formaction");
        let is_uri_attr = attr_name.eq_ignore_ascii_case("href")
            || attr_name.eq_ignore_ascii_case("src")
            || attr_name.eq_ignore_ascii_case("action")
            || attr_name.eq_ignore_ascii_case("poster")
            || attr_name.eq_ignore_ascii_case("xlink:href")
            || attr_name.eq_ignore_ascii_case("data");
        let is_bad_uri = is_uri_attr
            && val_end > val_start
            && starts_with_unsafe_uri(&tag_inner[val_start..val_end]);
        if !is_event && !is_bad_uri {
            out.push_str(&tag_inner[sep_start..val_end]);
        } else if tag_inner[sep_start..attr_start].contains('/') {
            out.push(' ');
        }
        i = val_end;
        if i == attr_start {
            let ch = tag_inner[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
}

#[inline]
fn has_dangerous_attr_hint(full: &str) -> bool {
    let b = full.as_bytes();
    if !b.contains(&b'=') {
        return false;
    }
    for i in 0..b.len().saturating_sub(3) {
        if (b[i].is_ascii_whitespace() || b[i] == b'/')
            && b[i + 1].eq_ignore_ascii_case(&b'o')
            && b[i + 2].eq_ignore_ascii_case(&b'n')
            && b[i + 3].is_ascii_alphabetic()
        {
            return true;
        }
    }
    if has_ascii_ci(full, b"srcdoc") || has_ascii_ci(full, b"formaction") {
        return true;
    }
    if b.contains(&b':') {
        return has_ascii_ci(full, b"java")
            || has_ascii_ci(full, b"vbscript")
            || has_ascii_ci(full, b"data")
            || has_ascii_ci(full, b"action")
            || has_ascii_ci(full, b"lumen");
    }
    false
}

#[inline]
pub fn has_script_hint(raw: &str) -> bool {
    has_ascii_ci(raw, b"<script")
}

#[inline]
fn has_ascii_ci(hay: &str, needle: &[u8]) -> bool {
    find_bytes_ci(hay.as_bytes(), needle).is_some()
}

/// Quote-aware search for closing `>` of an opening/closing tag starting at `bytes[0] == b'<'`.
/// Falls back to the first `>` seen if a quote is left unclosed so one stray quote cannot swallow EOF.
fn find_tag_end_quote_aware(bytes: &[u8]) -> Option<usize> {
    let mut quote = 0u8;
    let mut first_gt: Option<usize> = None;
    let mut i = 1usize;
    while i < bytes.len() {
        let c = bytes[i];
        if quote == 0 {
            if c == b'>' {
                return Some(i);
            }
            if c == b'"' || c == b'\'' {
                quote = c;
            }
        } else {
            if c == b'>' && first_gt.is_none() {
                first_gt = Some(i);
            }
            if c == quote {
                quote = 0;
            }
        }
        i += 1;
    }
    first_gt
}

/// Zero-alloc search for closing tag `</name>` (with optional whitespace and valid tag boundary).
fn find_close_tag_ci(hay: &[u8], name: &str) -> Option<(usize, usize)> {
    let nb = name.as_bytes();
    if nb.is_empty() {
        return None;
    }
    let mut i = 0usize;
    while i + 2 + nb.len() <= hay.len() {
        let Some(rel) = hay[i..].iter().position(|&b| b == b'<') else {
            return None;
        };
        let lt = i + rel;
        if lt + 1 >= hay.len() || hay[lt + 1] != b'/' {
            i = lt + 1;
            continue;
        }
        let mut p = lt + 2;
        while p < hay.len() && hay[p].is_ascii_whitespace() {
            p += 1;
        }
        if p + nb.len() <= hay.len()
            && hay[p..p + nb.len()]
                .iter()
                .zip(nb)
                .all(|(a, b)| a.to_ascii_lowercase() == b.to_ascii_lowercase())
        {
            let after = p + nb.len();
            if after >= hay.len()
                || hay[after] == b'>'
                || hay[after].is_ascii_whitespace()
                || hay[after] == b'/'
            {
                let mut end = after;
                while end < hay.len() && hay[end] != b'>' {
                    end += 1;
                }
                if end < hay.len() {
                    end += 1;
                }
                return Some((lt, end));
            }
        }
        i = lt + 2;
    }
    None
}

fn danger_tag_id(name: &str) -> Option<usize> {
    if name.eq_ignore_ascii_case("script") {
        Some(0)
    } else if name.eq_ignore_ascii_case("iframe") {
        Some(1)
    } else if name.eq_ignore_ascii_case("object") {
        Some(2)
    } else if name.eq_ignore_ascii_case("embed") {
        Some(3)
    } else if name.eq_ignore_ascii_case("svg") {
        Some(4)
    } else if name.eq_ignore_ascii_case("math") {
        Some(5)
    } else if name.eq_ignore_ascii_case("noscript") {
        Some(6)
    } else if name.eq_ignore_ascii_case("template") {
        Some(7)
    } else if name.eq_ignore_ascii_case("style") {
        Some(8)
    } else if name.eq_ignore_ascii_case("frame") {
        Some(9)
    } else if name.eq_ignore_ascii_case("frameset") {
        Some(10)
    } else if name.eq_ignore_ascii_case("applet") {
        Some(11)
    } else {
        None
    }
}

/// Strips unsafe HTML blocks prior to parsing so Lite mode renders clean content.
/// Strictly O(N): memoizes missing close tags and bails on missing `>` so malformed input cannot DoS CPU.
pub fn sanitize_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    let mut no_close_mask = 0u16;
    while i < bytes.len() {
        let Some(rel_lt) = bytes[i..].iter().position(|&b| b == b'<') else {
            out.push_str(&raw[i..]);
            break;
        };
        if rel_lt > 0 {
            out.push_str(&raw[i..i + rel_lt]);
            i += rel_lt;
        }
        if bytes[i..].starts_with(b"<!--") {
            if let Some(stop) = raw[i + 4..].find("-->") {
                i += 4 + stop + 3;
                continue;
            } else {
                break;
            }
        }
        let Some(end) = find_tag_end_quote_aware(&bytes[i..]) else {
            // No closing `>` anywhere ahead in the document: copy remainder in O(N) and finish.
            out.push_str(&raw[i..]);
            break;
        };
        let full = &raw[i + 1..i + end];
        let t = full.trim_start();
        let is_close = t.starts_with('/');
        let name_src = t.trim_start_matches('/');
        let name_end = name_src
            .bytes()
            .position(|b| b.is_ascii_whitespace() || b == b'/' || b == b'>')
            .unwrap_or(name_src.len());
        let name = &name_src[..name_end];

        if let Some(tid) = danger_tag_id(name) {
            if !is_close {
                let body_start = i + end + 1;
                if (no_close_mask & (1u16 << tid)) == 0 {
                    if let Some((_rel_s, rel_e)) = find_close_tag_ci(&bytes[body_start..], name) {
                        i = body_start + rel_e;
                        continue;
                    }
                    no_close_mask |= 1u16 << tid;
                }
                if tid == 0 || tid == 1 || tid == 8 {
                    break; // Unclosed script/style/iframe swallows remainder safely
                }
                i = body_start;
                continue;
            }
            i += end + 1;
            continue;
        }

        if name.eq_ignore_ascii_case("base")
            || (name.eq_ignore_ascii_case("meta") && has_ascii_ci(full, b"refresh"))
        {
            i += end + 1;
            continue;
        }

        if !is_close && has_dangerous_attr_hint(full) {
            out.push('<');
            strip_event_attrs_into(&mut out, full);
            out.push('>');
            i += end + 1;
            continue;
        }

        out.push('<');
        out.push_str(full);
        out.push('>');
        i += end + 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forbidden_schemes() {
        for u in [
            "javascript:alert(1)",
            "data:text/html,x",
            "vbscript:msgbox",
            "file:///C:/Windows/win.ini",
            "chrome://settings",
            "about:config",
            "action:clear_all_site_data",
            "lumen://evil",
        ] {
            assert!(classify(u).is_err(), "unexpectedly allowed: {u}");
        }
    }

    #[test]
    fn ssrf_blocking() {
        for u in [
            "http://127.0.0.1/admin",
            "http://127\u{3002}0\u{3002}0\u{3002}1/admin",
            "http://localhost/x",
            "http://localhost\u{FF0E}/x",
            "http://192.168.1.1/",
            "http://10.0.0.5/",
            "http://[::1]/",
        ] {
            assert!(classify(u).is_err(), "unexpectedly allowed: {u}");
        }
    }

    #[test]
    fn auth_and_crlf() {
        assert!(classify("http://user:pass@example.com/").is_err());
        assert!(classify("http://user@good.com@evil.com/").is_err());
        assert!(classify("http://example.com/%0d%0aX").is_ok());
        assert!(classify("http://example.com/\r\nX: y").is_err());
    }

    #[test]
    fn valid_targets() {
        assert_eq!(
            classify("example.com"),
            Ok(Target::Web("https://example.com/".into()))
        );
        assert_eq!(
            classify("HTTPS://example.com/a?b=1"),
            Ok(Target::Web("https://example.com/a?b=1".into()))
        );
        assert_eq!(classify("about:blank"), Ok(Target::Blank));
        assert_eq!(classify("lumen://security"), Ok(Target::Internal("security".into())));
        assert_eq!(classify("lumen://reading"), Ok(Target::Internal("reading".into())));
        assert_eq!(classify("lumen://warning"), Ok(Target::Internal("warning".into())));
    }

    #[test]
    fn html_sanitization_and_dos_bounds() {
        let h = "<base href=\"https://evil.test/\"><body onload=\"evil()\"><p>ok</p><style>body{display:none}</style><script>alert(1)</script><iframe srcdoc=\"<p>x</p>\"></iframe><a href=\"action:clear_all_site_data\">wipe</a><a href=\"lumen://settings\">cfg</a><a/onclick=evil() href=\"java\tscript:evil()\">click</a><a title=\"x > y\" onclick=\"boom()\" href=\"https://example.com\">good</a><!-- unclosed secret";
        let c = sanitize_html(h);
        assert!(!c.contains("script"));
        assert!(!c.contains("style"));
        assert!(!c.contains("<base"));
        assert!(!c.contains("action:"));
        assert!(!c.contains("lumen://settings"));
        assert!(!c.contains("javascript:"));
        assert!(!c.contains("java\tscript:"));
        assert!(!c.contains("onload"));
        assert!(!c.contains("onclick"));
        assert!(!c.contains("boom()"));
        assert!(!c.contains("unclosed secret"));
        assert!(c.contains("ok"));
        assert!(c.contains("https://example.com"));

        // O(N) safety checks against quadratic inputs
        let lt_flood = "<".repeat(100_000);
        let t0 = std::time::Instant::now();
        assert_eq!(sanitize_html(&lt_flood).len(), 100_000);
        assert!(t0.elapsed().as_millis() < 200);

        let svg_flood = "<svg>".repeat(20_000);
        let t1 = std::time::Instant::now();
        assert!(sanitize_html(&svg_flood).is_empty());
        assert!(t1.elapsed().as_millis() < 200);
    }

    #[test]
    fn advanced_ssrf_and_webview_nav_shield() {
        for bad in [
            "https://2130706433/",
            "http://0x7f000001/",
            "http://0177.0.0.1/",
            "http://127.1/",
            "https://localhost./admin",
            "http://metadata.google.internal/",
            "https://example.com/\u{202E}exe",
            "https://example.com/%252e%252e/etc/passwd",
        ] {
            assert!(classify(bad).is_err(), "SSRF vector unexpectedly allowed: {bad}");
        }

        assert!(is_safe_webview_nav("https://challenges.cloudflare.com/cdn-cgi/", false));
        assert!(is_safe_webview_nav("https://www.youtube.com/watch?v=1", true));
        assert!(is_safe_webview_nav("about:blank", true));
        assert!(is_safe_webview_nav("blob:https://example.com/123", false));
        assert!(is_safe_webview_nav("data:image/png;base64,AAAA", false));
        assert!(!is_safe_webview_nav("blob:https://example.com/123", true));
        assert!(!is_safe_webview_nav("data:text/plain,hello", true));
        assert!(!is_safe_webview_nav(&format!("data:{}text/html,x", " ".repeat(80)), false));
        assert!(!is_safe_webview_nav("http://127\u{3002}0\u{3002}0\u{3002}1/", true));
        assert!(!is_safe_webview_nav("http://user@good.com@evil.com/", true));
        assert!(!is_safe_webview_nav("file:///C:/Windows/win.ini", true));
        assert!(!is_safe_webview_nav("ms-msdt:/id", true));
        assert!(!is_safe_webview_nav("search-ms:query=pass", false));
        assert!(!is_safe_webview_nav("http://169.254.169.254/latest/meta-data/", false));
        assert!(!is_safe_webview_nav("http://[::127.0.0.1]/", true));
        assert!(!is_safe_webview_nav("http://[64:ff9b::127.0.0.1]/", true));
        assert!(!is_safe_webview_nav("https://evil.com\\@127.0.0.1/", true));
        assert!(!is_safe_webview_nav("https://example.com/\r\nInject: 1", true));
        assert!(!is_safe_webview_nav("data:image/svg+xml,<svg onload=1>", false));
    }

    #[test]
    fn homograph_and_download_and_sensitive_strip() {
        assert!(!is_suspicious_homograph("example.com"));
        assert!(is_suspicious_homograph("\u{0430}pple.com"));
        assert!(is_suspicious_homograph("p\u{03B1}ypal.com"));
        assert!(is_suspicious_homograph("xn--80ak6aa92e.com"));
        assert!(is_suspicious_homograph("g\u{FF4F}ogle.com")); // fullwidth 'ｏ'
        assert!(is_suspicious_homograph("a\u{0301}pple.com")); // combining mark
        assert!(is_suspicious_homograph("xn--!!!.com"));
        assert!(!is_suspicious_homograph("xn--e1afmkfd.ru"));

        assert!(is_dangerous_download_ext("setup.exe"));
        assert!(is_dangerous_download_ext("invoice.pdf.exe"));
        assert!(has_double_extension("invoice.pdf.exe"));
        assert!(!has_double_extension("setup.exe"));
        assert!(!is_dangerous_download_ext("report.pdf"));

        assert_eq!(sanitize_download_filename("CON.pdf"), "download.pdf");
        assert_eq!(sanitize_download_filename("LPT0.exe"), "download.exe");
        assert_eq!(sanitize_download_filename("evil.exe:stream"), "evil.exe");
        assert_eq!(sanitize_download_filename("a\u{202E}fdp.exe"), "afdp.exe");
        let long_name = format!("{}.pdf.exe", "a".repeat(120));
        let cleaned = sanitize_download_filename(&long_name);
        assert!(cleaned.len() <= 80);
        assert!(cleaned.ends_with(".pdf.exe"));

        assert_eq!(
            strip_tracking_params("https://blog.example.com/author/jane?utm_source=x&page=2"),
            "https://blog.example.com/author/jane?page=2"
        );
        assert_eq!(
            strip_sensitive_query_params(
                "https://app.example.com/cb?code=secret&state=123&view=ok&access_token=abc#done"
            ),
            "https://app.example.com/cb?view=ok#done"
        );
    }

    #[test]
    fn offline_threat_db_binary_format_and_lookup() {
        let mut h1 = sha256_host_prefix("evil-phish.example");
        let mut h2 = sha256_host_prefix("bad.org");
        if h2 < h1 {
            std::mem::swap(&mut h1, &mut h2);
        }
        let mut buf = Vec::new();
        buf.extend_from_slice(THREAT_DB_MAGIC);
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&2u32.to_le_bytes());
        buf.extend_from_slice(&h1);
        buf.extend_from_slice(&h2);
        let entries = parse_threat_db_bytes(&buf).unwrap();
        assert!(host_matches_threat_entries(&entries, "evil-phish.example"));
        assert!(host_matches_threat_entries(&entries, "login.evil-phish.example"));
        assert!(host_matches_threat_entries(&entries, "BAD.ORG."));
        assert!(!host_matches_threat_entries(&entries, "safe.example"));

        // Unsorted rejected
        let mut unsorted = Vec::new();
        unsorted.extend_from_slice(THREAT_DB_MAGIC);
        unsorted.extend_from_slice(&1u32.to_le_bytes());
        unsorted.extend_from_slice(&2u32.to_le_bytes());
        unsorted.extend_from_slice(&h2);
        unsorted.extend_from_slice(&h1);
        assert!(parse_threat_db_bytes(&unsorted).is_err());

        // Bad magic rejected
        buf[0] = b'X';
        assert!(parse_threat_db_bytes(&buf).is_err());
    }
}
