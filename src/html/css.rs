//! HTML entity decoder, zero-copy attribute reader, CSS color/style parser, and JSON-LD extractor.

use std::borrow::Cow;
use std::collections::HashMap;

use crate::json::{Json, parse_json};
use crate::theme::rgb;

const MAX_STYLESHEET_BYTES: usize = 64 * 1024;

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

/// Decodes HTML named, decimal, and hexadecimal entities (borrowing directly when no `&`).
pub(super) fn decode_cow(s: &str) -> Cow<'_, str> {
    if !s.as_bytes().contains(&b'&') {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while !rest.is_empty() {
        if let Some(amp) = rest.find('&') {
            if amp > 0 {
                out.push_str(&rest[..amp]);
                rest = &rest[amp..];
            }
            let tail = &rest[1..];
            if let Some(semi) = tail.find(';').filter(|&p| p > 0 && p <= 12) {
                let ent = &tail[..semi];
                if let Some(ch) = decode_entity(ent) {
                    out.push(ch);
                    rest = &tail[semi + 1..];
                    continue;
                }
            }
            out.push('&');
            rest = tail;
        } else {
            out.push_str(rest);
            break;
        }
    }
    Cow::Owned(out)
}

/// Decodes HTML named, decimal, and hexadecimal entities.
pub(crate) fn decode(s: &str) -> String {
    decode_cow(s).into_owned()
}

fn decode_entity(ent: &str) -> Option<char> {
    if let Some(hash) = ent.strip_prefix('#') {
        let n = if let Some(hex) = hash.strip_prefix('x').or_else(|| hash.strip_prefix('X')) {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            hash.parse::<u32>().ok()?
        };
        return char::from_u32(n);
    }
    match ent {
        "amp" | "AMP" => Some('&'),
        "lt" | "LT" => Some('<'),
        "gt" | "GT" => Some('>'),
        "quot" | "QUOT" => Some('"'),
        "apos" => Some('\''),
        "nbsp" | "ensp" | "emsp" | "thinsp" => Some(' '),
        "ndash" => Some('–'),
        "mdash" => Some('—'),
        "hellip" => Some('…'),
        "bull" => Some('•'),
        "middot" => Some('·'),
        "laquo" => Some('«'),
        "raquo" => Some('»'),
        "lsquo" => Some('‘'),
        "rsquo" => Some('’'),
        "ldquo" => Some('“'),
        "rdquo" => Some('”'),
        "bdquo" => Some('„'),
        "copy" => Some('©'),
        "reg" => Some('®'),
        "trade" => Some('™'),
        "euro" => Some('€'),
        "pound" => Some('£'),
        "yen" => Some('¥'),
        "deg" => Some('°'),
        "plusmn" => Some('±'),
        "times" => Some('×'),
        "divide" => Some('÷'),
        "larr" => Some('←'),
        "rarr" => Some('→'),
        "uarr" => Some('↑'),
        "darr" => Some('↓'),
        "harr" => Some('↔'),
        "check" => Some('✓'),
        "sect" => Some('§'),
        "para" => Some('¶'),
        "aacute" => Some('á'),
        "Aacute" => Some('Á'),
        "eacute" => Some('é'),
        "Eacute" => Some('É'),
        "iacute" => Some('í'),
        "Iacute" => Some('Í'),
        "oacute" => Some('ó'),
        "Oacute" => Some('Ó'),
        "ouml" => Some('ö'),
        "Ouml" => Some('Ö'),
        "odblac" => Some('ő'),
        "Odblac" => Some('Ő'),
        "uacute" => Some('ú'),
        "Uacute" => Some('Ú'),
        "uuml" => Some('ü'),
        "Uuml" => Some('Ü'),
        "udblac" => Some('ű'),
        "Udblac" => Some('Ű'),
        "szlig" => Some('ß'),
        "agrave" => Some('à'),
        "egrave" => Some('è'),
        "ccedil" => Some('ç'),
        "ntilde" => Some('ñ'),
        _ => None,
    }
}

/// Zero-copy raw attribute slice lookup (no `to_ascii_lowercase()` heap allocation per attribute).
pub(super) fn attr_raw<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let bytes = tag.as_bytes();
    let nbytes = name.as_bytes();
    if !bytes.contains(&b'=') || nbytes.is_empty() || bytes.len() <= nbytes.len() {
        return None;
    }
    let mut search_from = 0usize;
    while search_from + nbytes.len() <= bytes.len() {
        let rel = find_bytes_ci(&bytes[search_from..], nbytes)?;
        let pos = search_from + rel;
        search_from = pos + 1;
        if pos > 0 && !bytes[pos - 1].is_ascii_whitespace() {
            continue;
        }
        let mut i = pos + nbytes.len();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        let quote = bytes[i];
        if quote == b'"' || quote == b'\'' {
            i += 1;
            let start = i;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            return Some(&tag[start..i]);
        } else {
            let start = i;
            while i < bytes.len()
                && !bytes[i].is_ascii_whitespace()
                && bytes[i] != b'>'
                && bytes[i] != b'/'
            {
                i += 1;
            }
            return Some(&tag[start..i]);
        }
    }
    None
}

/// Extracts and entity-decodes an attribute value from an opening tag.
pub(super) fn attr(tag: &str, name: &str) -> Option<String> {
    attr_raw(tag, name).map(|raw| decode_cow(raw).into_owned())
}

pub(super) fn has_bool_attr(tag: &str, name: &str) -> bool {
    if tag.len() <= name.len() {
        return false;
    }
    tag.split(|c: char| c.is_ascii_whitespace() || c == '=' || c == '/')
        .skip(1)
        .any(|tok| tok.eq_ignore_ascii_case(name))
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

/// Parses a CSS color (`#rrggbb`, `#rgb`, `rgb(r,g,b)`, or named colors) into Win32 BGR COLORREF.
pub(super) fn parse_css_color(val: &str) -> Option<u32> {
    let mut v = val.trim();
    if v.len() >= 10 && v[v.len() - 10..].eq_ignore_ascii_case("!important") {
        v = v[..v.len() - 10].trim();
    }
    if let Some(hex) = v.strip_prefix('#') {
        let hb = hex.as_bytes();
        if hb.len() == 6 {
            let r = (hex_nibble(hb[0])? << 4) | hex_nibble(hb[1])?;
            let g = (hex_nibble(hb[2])? << 4) | hex_nibble(hb[3])?;
            let b = (hex_nibble(hb[4])? << 4) | hex_nibble(hb[5])?;
            return Some(rgb(r, g, b));
        }
        if hb.len() == 3 {
            let r = hex_nibble(hb[0])? * 17;
            let g = hex_nibble(hb[1])? * 17;
            let b = hex_nibble(hb[2])? * 17;
            return Some(rgb(r, g, b));
        }
    }
    if v.len() >= 5 && v[..4].eq_ignore_ascii_case("rgb(") && v.ends_with(')') {
        let inner = &v[4..v.len() - 1];
        let mut it = inner
            .split(',')
            .filter_map(|p| p.trim().parse::<u8>().ok());
        if let (Some(r), Some(g), Some(b)) = (it.next(), it.next(), it.next()) {
            return Some(rgb(r, g, b));
        }
    }
    if v.eq_ignore_ascii_case("red") {
        Some(rgb(230, 80, 80))
    } else if v.eq_ignore_ascii_case("green") {
        Some(rgb(90, 190, 110))
    } else if v.eq_ignore_ascii_case("blue") {
        Some(rgb(110, 170, 245))
    } else if v.eq_ignore_ascii_case("orange") {
        Some(rgb(245, 165, 70))
    } else if v.eq_ignore_ascii_case("yellow") || v.eq_ignore_ascii_case("gold") {
        Some(rgb(245, 200, 90))
    } else if v.eq_ignore_ascii_case("purple") || v.eq_ignore_ascii_case("violet") {
        Some(rgb(185, 130, 240))
    } else if v.eq_ignore_ascii_case("cyan") || v.eq_ignore_ascii_case("teal") {
        Some(rgb(90, 205, 215))
    } else if v.eq_ignore_ascii_case("gray") || v.eq_ignore_ascii_case("grey") {
        Some(rgb(150, 155, 162))
    } else {
        None
    }
}

#[derive(Clone, Default)]
pub(super) struct CssProps {
    pub hidden: bool,
    pub color: Option<u32>,
    pub bg: Option<u32>,
    pub bold: bool,
    pub centered: bool,
}

#[inline]
fn starts_with_ci(s: &str, prefix: &[u8]) -> bool {
    let b = s.as_bytes();
    b.len() >= prefix.len()
        && b[..prefix.len()]
            .iter()
            .zip(prefix)
            .all(|(a, p)| a.to_ascii_lowercase() == *p)
}

pub(super) fn parse_inline_style(style: &str) -> CssProps {
    let mut p = CssProps::default();
    for decl in style.split(';') {
        let Some((k, v)) = decl.split_once(':') else {
            continue;
        };
        let k = k.trim();
        let v = v.trim();
        if k.eq_ignore_ascii_case("display") && starts_with_ci(v, b"none") {
            p.hidden = true;
        } else if k.eq_ignore_ascii_case("visibility") && starts_with_ci(v, b"hidden") {
            p.hidden = true;
        } else if k.eq_ignore_ascii_case("color") {
            p.color = parse_css_color(v);
        } else if k.eq_ignore_ascii_case("background-color")
            || k.eq_ignore_ascii_case("background")
        {
            if let Some(c) = parse_css_color(v) {
                p.bg = Some(c);
            }
        } else if k.eq_ignore_ascii_case("font-weight")
            && (find_bytes_ci(v.as_bytes(), b"bold").is_some()
                || v.starts_with('6')
                || v.starts_with('7')
                || v.starts_with('8'))
        {
            p.bold = true;
        } else if k.eq_ignore_ascii_case("text-align")
            && find_bytes_ci(v.as_bytes(), b"center").is_some()
        {
            p.centered = true;
        }
    }
    p
}

fn strip_css_comments(css: &str) -> Cow<'_, str> {
    if !css.contains("/*") {
        return Cow::Borrowed(css);
    }
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(pos) = rest.find("/*") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 2..];
        if let Some(end) = after.find("*/") {
            rest = &after[end + 2..];
        } else {
            return Cow::Owned(out);
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

pub(super) fn parse_stylesheet(css: &str, class_rules: &mut HashMap<String, CssProps>) {
    let mut end_cap = css.len().min(MAX_STYLESHEET_BYTES);
    while end_cap > 0 && !css.is_char_boundary(end_cap) {
        end_cap -= 1;
    }
    let clean = strip_css_comments(&css[..end_cap]);
    let b = clean.as_bytes();
    let mut pos = 0usize;
    while pos < b.len() && class_rules.len() < 256 {
        let Some(rel_open) = clean[pos..].find('{') else {
            break;
        };
        let open = pos + rel_open;
        let sel = clean[pos..open].trim();
        let mut depth = 1usize;
        let mut j = open + 1;
        while j < b.len() && depth > 0 {
            if b[j] == b'{' {
                depth += 1;
            } else if b[j] == b'}' {
                depth -= 1;
            }
            j += 1;
        }
        if depth != 0 {
            break;
        }
        let body = &clean[open + 1..j - 1];
        pos = j;

        if sel.is_empty() || sel.starts_with('@') || sel.len() > 160 {
            continue;
        }
        let props = parse_inline_style(body);
        if !props.hidden && props.color.is_none() && !props.bold {
            continue;
        }
        for part in sel.split(',') {
            let p = part.trim();
            if let Some(cls) = p.strip_prefix('.') {
                if !cls.is_empty()
                    && cls
                        .bytes()
                        .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-' || ch == b'_')
                    && class_rules.len() < 256
                {
                    class_rules.insert(cls.to_ascii_lowercase(), props.clone());
                }
            }
        }
    }
}

pub(super) fn first_srcset_url(srcset: &str) -> Option<String> {
    let first = srcset.split(',').next()?.trim();
    let url = first.split_whitespace().next()?.trim();
    if url.is_empty() {
        None
    } else {
        Some(url.to_string())
    }
}

pub(super) fn is_usable_img_url(u: &str) -> bool {
    if u.is_empty() || starts_with_ci(u, b"data:") {
        return false;
    }
    let no_q = u.split('?').next().unwrap_or(u);
    !(no_q.len() >= 4 && no_q[no_q.len() - 4..].eq_ignore_ascii_case(".svg"))
}

pub(super) fn pick_img_src(tag_raw: &str, picture_src: Option<&str>) -> String {
    let direct = [
        attr(tag_raw, "data-src"),
        attr(tag_raw, "data-lazy-src"),
        attr(tag_raw, "data-original"),
        attr(tag_raw, "data-url"),
        attr(tag_raw, "data-srcset").and_then(|s| first_srcset_url(&s)),
        attr(tag_raw, "srcset").and_then(|s| first_srcset_url(&s)),
        attr(tag_raw, "src"),
        picture_src.map(|s| s.to_string()),
    ];
    for cand in direct.into_iter().flatten() {
        let t = cand.trim();
        if is_usable_img_url(t) {
            return t.to_string();
        }
    }
    String::new()
}

fn collect_ld_texts(val: &Json, out: &mut Vec<String>) {
    if out.len() >= 8 {
        return;
    }
    match val {
        Json::Obj(_) => {
            for key in ["headline", "description", "articleBody"] {
                if let Some(s) = val.get(key).and_then(Json::as_str) {
                    let dec = decode_cow(s);
                    let clean = collapse_ws_cow(&dec, false);
                    let t = clean.trim();
                    if t.chars().count() >= 12 && !out.iter().any(|x| x == t) {
                        out.push(t.chars().take(1200).collect());
                    }
                }
            }
            if let Some(g) = val.get("@graph") {
                collect_ld_texts(g, out);
            }
        }
        Json::Arr(items) => {
            for item in items.iter().take(6) {
                collect_ld_texts(item, out);
            }
        }
        _ => {}
    }
}

pub(super) fn extract_ld_json_texts(bufs: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for raw in bufs {
        if let Ok(j) = parse_json(raw) {
            collect_ld_texts(&j, &mut out);
        }
    }
    out
}

pub(super) fn collapse_ws_cow(s: &str, preserve_pre: bool) -> Cow<'_, str> {
    if preserve_pre {
        if !s.as_bytes().contains(&b'\r') {
            return Cow::Borrowed(s);
        }
        return Cow::Owned(s.replace('\r', ""));
    }
    let mut needs_alloc = false;
    let mut prev_sp = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if ch != ' ' || prev_sp {
                needs_alloc = true;
                break;
            }
            prev_sp = true;
        } else {
            prev_sp = false;
        }
    }
    if !needs_alloc {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut last_ws = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !last_ws {
                out.push(' ');
                last_ws = true;
            }
        } else {
            out.push(ch);
            last_ws = false;
        }
    }
    Cow::Owned(out)
}
