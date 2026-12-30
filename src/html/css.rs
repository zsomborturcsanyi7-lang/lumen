//! HTML entity decoder, quote-aware attribute scanner, CSS color/style parser,
//! srcset selector, contrast helper, and JSON-LD extractor.

use std::borrow::Cow;
use std::collections::HashMap;

use crate::json::{Json, parse_json};
use crate::theme::rgb;

const MAX_STYLESHEET_BYTES: usize = 64 * 1024;
const MAX_CLASS_RULES: usize = 256;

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

#[inline]
fn starts_with_ci(s: &str, prefix: &[u8]) -> bool {
    let b = s.as_bytes();
    b.len() >= prefix.len()
        && b[..prefix.len()]
            .iter()
            .zip(prefix)
            .all(|(a, p)| a.to_ascii_lowercase() == p.to_ascii_lowercase())
}

#[inline]
fn ends_with_ci_bytes(b: &[u8], suffix: &[u8]) -> bool {
    b.len() >= suffix.len()
        && b[b.len() - suffix.len()..]
            .iter()
            .zip(suffix)
            .all(|(a, s)| a.to_ascii_lowercase() == s.to_ascii_lowercase())
}

/// Decodes HTML named, decimal, and hexadecimal entities (borrowing directly when no `&`).
/// Strips invisible bidi/soft-hyphen spoofing controls and maps Windows-1252 `0x80..=0x9F`.
pub(crate) fn decode_cow(s: &str) -> Cow<'_, str> {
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
                match decode_entity(ent) {
                    Entity::Char(ch) => {
                        out.push(ch);
                        rest = &tail[semi + 1..];
                        continue;
                    }
                    Entity::Skip => {
                        rest = &tail[semi + 1..];
                        continue;
                    }
                    Entity::Unknown => {}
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

enum Entity {
    Char(char),
    Skip,
    Unknown,
}

fn win1252(n: u32) -> char {
    match n {
        0x80 => '€',
        0x82 => '‚',
        0x83 => 'ƒ',
        0x84 => '„',
        0x85 => '…',
        0x86 => '†',
        0x87 => '‡',
        0x88 => 'ˆ',
        0x89 => '‰',
        0x8A => 'Š',
        0x8B => '‹',
        0x8C => 'Œ',
        0x8E => 'Ž',
        0x91 => '‘',
        0x92 => '’',
        0x93 => '“',
        0x94 => '”',
        0x95 => '•',
        0x96 => '–',
        0x97 => '—',
        0x98 => '˜',
        0x99 => '™',
        0x9A => 'š',
        0x9B => '›',
        0x9C => 'œ',
        0x9E => 'ž',
        0x9F => 'Ÿ',
        _ => '\u{FFFD}',
    }
}

#[inline]
fn is_stripped_control(ch: char) -> bool {
    matches!(
        ch,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
    )
}

fn decode_entity(ent: &str) -> Entity {
    if let Some(hash) = ent.strip_prefix('#') {
        let n = if let Some(hex) = hash.strip_prefix('x').or_else(|| hash.strip_prefix('X')) {
            match u32::from_str_radix(hex, 16) {
                Ok(v) => v,
                Err(_) => return Entity::Unknown,
            }
        } else {
            match hash.parse::<u32>() {
                Ok(v) => v,
                Err(_) => return Entity::Unknown,
            }
        };
        if n == 0 || (0xD800..=0xDFFF).contains(&n) || n > 0x10_FFFF {
            return Entity::Char('\u{FFFD}');
        }
        if (0x80..=0x9F).contains(&n) {
            return Entity::Char(win1252(n));
        }
        let Some(ch) = char::from_u32(n) else {
            return Entity::Char('\u{FFFD}');
        };
        if is_stripped_control(ch) {
            return Entity::Skip;
        }
        if (ch as u32) < 0x20 && !matches!(ch, '\t' | '\n' | '\r') {
            return Entity::Skip;
        }
        return Entity::Char(ch);
    }
    match ent {
        "amp" | "AMP" => Entity::Char('&'),
        "lt" | "LT" => Entity::Char('<'),
        "gt" | "GT" => Entity::Char('>'),
        "quot" | "QUOT" => Entity::Char('"'),
        "apos" => Entity::Char('\''),
        "nbsp" | "ensp" | "emsp" | "thinsp" => Entity::Char(' '),
        "shy" | "lrm" | "rlm" | "zwnj" | "zwj" => Entity::Skip,
        "ndash" => Entity::Char('–'),
        "mdash" => Entity::Char('—'),
        "minus" => Entity::Char('−'),
        "hellip" => Entity::Char('…'),
        "bull" => Entity::Char('•'),
        "middot" => Entity::Char('·'),
        "laquo" => Entity::Char('«'),
        "raquo" => Entity::Char('»'),
        "lsquo" => Entity::Char('‘'),
        "rsquo" => Entity::Char('’'),
        "ldquo" => Entity::Char('“'),
        "rdquo" => Entity::Char('”'),
        "bdquo" => Entity::Char('„'),
        "prime" => Entity::Char('′'),
        "Prime" => Entity::Char('″'),
        "copy" => Entity::Char('©'),
        "reg" => Entity::Char('®'),
        "trade" => Entity::Char('™'),
        "euro" => Entity::Char('€'),
        "pound" => Entity::Char('£'),
        "yen" => Entity::Char('¥'),
        "cent" => Entity::Char('¢'),
        "curren" => Entity::Char('¤'),
        "deg" => Entity::Char('°'),
        "plusmn" => Entity::Char('±'),
        "times" => Entity::Char('×'),
        "divide" => Entity::Char('÷'),
        "micro" => Entity::Char('µ'),
        "frac14" => Entity::Char('¼'),
        "frac12" => Entity::Char('½'),
        "frac34" => Entity::Char('¾'),
        "le" => Entity::Char('≤'),
        "ge" => Entity::Char('≥'),
        "ne" => Entity::Char('≠'),
        "asymp" => Entity::Char('≈'),
        "infin" => Entity::Char('∞'),
        "permil" => Entity::Char('‰'),
        "iexcl" => Entity::Char('¡'),
        "iquest" => Entity::Char('¿'),
        "larr" => Entity::Char('←'),
        "rarr" => Entity::Char('→'),
        "uarr" => Entity::Char('↑'),
        "darr" => Entity::Char('↓'),
        "harr" => Entity::Char('↔'),
        "check" => Entity::Char('✓'),
        "sect" => Entity::Char('§'),
        "para" => Entity::Char('¶'),
        "aacute" => Entity::Char('á'),
        "Aacute" => Entity::Char('Á'),
        "agrave" => Entity::Char('à'),
        "Agrave" => Entity::Char('À'),
        "acirc" => Entity::Char('â'),
        "auml" => Entity::Char('ä'),
        "Auml" => Entity::Char('Ä'),
        "aring" => Entity::Char('å'),
        "Aring" => Entity::Char('Å'),
        "aelig" => Entity::Char('æ'),
        "AElig" => Entity::Char('Æ'),
        "eacute" => Entity::Char('é'),
        "Eacute" => Entity::Char('É'),
        "egrave" => Entity::Char('è'),
        "Egrave" => Entity::Char('È'),
        "ecirc" => Entity::Char('ê'),
        "euml" => Entity::Char('ë'),
        "Euml" => Entity::Char('Ë'),
        "iacute" => Entity::Char('í'),
        "Iacute" => Entity::Char('Í'),
        "icirc" => Entity::Char('î'),
        "iuml" => Entity::Char('ï'),
        "Iuml" => Entity::Char('Ï'),
        "oacute" => Entity::Char('ó'),
        "Oacute" => Entity::Char('Ó'),
        "ocirc" => Entity::Char('ô'),
        "ouml" => Entity::Char('ö'),
        "Ouml" => Entity::Char('Ö'),
        "odblac" => Entity::Char('ő'),
        "Odblac" => Entity::Char('Ő'),
        "oslash" => Entity::Char('ø'),
        "Oslash" => Entity::Char('Ø'),
        "uacute" => Entity::Char('ú'),
        "Uacute" => Entity::Char('Ú'),
        "ucirc" => Entity::Char('û'),
        "uuml" => Entity::Char('ü'),
        "Uuml" => Entity::Char('Ü'),
        "udblac" => Entity::Char('ű'),
        "Udblac" => Entity::Char('Ű'),
        "szlig" => Entity::Char('ß'),
        "ccedil" => Entity::Char('ç'),
        "Ccedil" => Entity::Char('Ç'),
        "ntilde" => Entity::Char('ñ'),
        "Ntilde" => Entity::Char('Ñ'),
        "scaron" => Entity::Char('š'),
        "Scaron" => Entity::Char('Š'),
        "ccaron" => Entity::Char('č'),
        "Ccaron" => Entity::Char('Č'),
        "zcaron" => Entity::Char('ž'),
        "Zcaron" => Entity::Char('Ž'),
        _ => Entity::Unknown,
    }
}

/// Single-pass quote-aware HTML attribute scanner over `tag` (the inner text of `<...>`).
/// Yields `(attr_name, Some(raw_value))` for valued attrs and `(attr_name, None)` for boolean attrs.
fn scan_attrs<'a, F>(tag: &'a str, mut f: F)
where
    F: FnMut(&'a str, Option<&'a str>) -> bool,
{
    let bytes = tag.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    // Skip tag name (and optional leading `/`).
    if i < bytes.len() && bytes[i] == b'/' {
        i += 1;
    }
    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'/' && bytes[i] != b'>'
    {
        i += 1;
    }
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'>' {
            break;
        }
        let n_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
            && bytes[i] != b'>'
        {
            i += 1;
        }
        if i == n_start {
            i += 1;
            continue;
        }
        let aname = &tag[n_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let val = if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                Some("")
            } else if bytes[i] == b'"' || bytes[i] == b'\'' {
                let q = bytes[i];
                i += 1;
                let v_start = i;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                let v = &tag[v_start..i];
                if i < bytes.len() {
                    i += 1;
                }
                Some(v)
            } else {
                let v_start = i;
                while i < bytes.len()
                    && !bytes[i].is_ascii_whitespace()
                    && bytes[i] != b'>'
                    && bytes[i] != b'/'
                {
                    i += 1;
                }
                Some(&tag[v_start..i])
            }
        } else {
            None
        };
        if !f(aname, val) {
            break;
        }
    }
}

/// Zero-copy, quote-aware raw attribute slice lookup (never matches inside another attribute's value).
pub(crate) fn attr_raw<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    if !tag.as_bytes().contains(&b'=') || name.is_empty() || tag.len() <= name.len() {
        return None;
    }
    let mut found: Option<&'a str> = None;
    scan_attrs(tag, |aname, val| {
        if aname.eq_ignore_ascii_case(name) {
            if let Some(v) = val {
                found = Some(v);
                return false;
            }
        }
        true
    });
    found
}

/// Extracts and entity-decodes an attribute value from an opening tag.
pub(super) fn attr(tag: &str, name: &str) -> Option<String> {
    attr_raw(tag, name).map(|raw| decode_cow(raw).into_owned())
}

/// Quote-aware boolean attribute check (never false-matches words inside quoted attribute values).
pub(super) fn has_bool_attr(tag: &str, name: &str) -> bool {
    if tag.len() <= name.len() || name.is_empty() {
        return false;
    }
    let mut found = false;
    scan_attrs(tag, |aname, _val| {
        if aname.eq_ignore_ascii_case(name) {
            found = true;
            return false;
        }
        true
    });
    found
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

fn parse_hsl(inner: &str) -> Option<u32> {
    let mut parts = inner.split(',');
    let h_raw = parts.next()?.trim();
    let s_raw = parts.next()?.trim().strip_suffix('%')?.trim();
    let l_raw = parts.next()?.trim().strip_suffix('%')?.trim();
    let h = h_raw
        .trim_end_matches("deg")
        .trim()
        .parse::<f32>()
        .ok()?
        .rem_euclid(360.0);
    let s = (s_raw.parse::<f32>().ok()? / 100.0).clamp(0.0, 1.0);
    let l = (l_raw.parse::<f32>().ok()? / 100.0).clamp(0.0, 1.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = l - c / 2.0;
    let (r1, g1, b1) = match h as u32 {
        0..=59 => (c, x, 0.0),
        60..=119 => (x, c, 0.0),
        120..=179 => (0.0, c, x),
        180..=239 => (0.0, x, c),
        240..=299 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let to_u8 = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    Some(rgb(to_u8(r1), to_u8(g1), to_u8(b1)))
}

/// Parses a CSS color (`#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb()`, `rgba()`, `hsl()`, named colors)
/// into Win32 BGR COLORREF. Byte-slice checked so multibyte UTF-8 never panics.
pub(super) fn parse_css_color(val: &str) -> Option<u32> {
    let mut v = val.trim();
    if ends_with_ci_bytes(v.as_bytes(), b"!important") {
        v = v[..v.len() - 10].trim();
    }
    if let Some(hex) = v.strip_prefix('#') {
        let hb = hex.as_bytes();
        if hb.len() == 6 || hb.len() == 8 {
            if hb.len() == 8 {
                let a = (hex_nibble(hb[6])? << 4) | hex_nibble(hb[7])?;
                if a <= 12 {
                    return None;
                }
            }
            let r = (hex_nibble(hb[0])? << 4) | hex_nibble(hb[1])?;
            let g = (hex_nibble(hb[2])? << 4) | hex_nibble(hb[3])?;
            let b = (hex_nibble(hb[4])? << 4) | hex_nibble(hb[5])?;
            return Some(rgb(r, g, b));
        }
        if hb.len() == 3 || hb.len() == 4 {
            if hb.len() == 4 && hex_nibble(hb[3])? == 0 {
                return None;
            }
            let r = hex_nibble(hb[0])? * 17;
            let g = hex_nibble(hb[1])? * 17;
            let b = hex_nibble(hb[2])? * 17;
            return Some(rgb(r, g, b));
        }
        return None;
    }
    let vb = v.as_bytes();
    if vb.len() >= 5 && starts_with_ci(v, b"rgb(") && vb.last() == Some(&b')') {
        let inner = &v[4..v.len() - 1];
        let mut it = inner.split(',').filter_map(|p| p.trim().parse::<u8>().ok());
        if let (Some(r), Some(g), Some(b)) = (it.next(), it.next(), it.next()) {
            return Some(rgb(r, g, b));
        }
        return None;
    }
    if vb.len() >= 6 && starts_with_ci(v, b"rgba(") && vb.last() == Some(&b')') {
        let inner = &v[5..v.len() - 1];
        let mut it = inner.split(',');
        let r = it.next()?.trim().parse::<u8>().ok()?;
        let g = it.next()?.trim().parse::<u8>().ok()?;
        let b = it.next()?.trim().parse::<u8>().ok()?;
        let a = it.next()?.trim().parse::<f32>().ok()?;
        return if a.is_finite() && a > 0.05 {
            Some(rgb(r, g, b))
        } else {
            None
        };
    }
    if vb.len() >= 6 && starts_with_ci(v, b"hsl(") && vb.last() == Some(&b')') {
        return parse_hsl(&v[4..v.len() - 1]);
    }
    match v.to_ascii_lowercase().as_str() {
        "black" => Some(rgb(18, 20, 24)),
        "white" => Some(rgb(250, 250, 252)),
        "silver" => Some(rgb(192, 196, 204)),
        "gray" | "grey" => Some(rgb(150, 155, 162)),
        "darkgray" | "darkgrey" => Some(rgb(105, 110, 118)),
        "lightgray" | "lightgrey" => Some(rgb(211, 214, 220)),
        "red" => Some(rgb(230, 80, 80)),
        "darkred" | "maroon" => Some(rgb(165, 50, 50)),
        "crimson" => Some(rgb(220, 50, 75)),
        "coral" => Some(rgb(245, 127, 92)),
        "salmon" => Some(rgb(245, 130, 115)),
        "tomato" => Some(rgb(245, 100, 75)),
        "orange" => Some(rgb(245, 165, 70)),
        "yellow" | "gold" => Some(rgb(245, 200, 90)),
        "olive" => Some(rgb(145, 145, 55)),
        "green" | "darkgreen" => Some(rgb(90, 190, 110)),
        "lime" => Some(rgb(100, 220, 95)),
        "cyan" | "aqua" | "teal" => Some(rgb(90, 205, 215)),
        "blue" | "steelblue" => Some(rgb(110, 170, 245)),
        "darkblue" | "navy" => Some(rgb(45, 75, 155)),
        "purple" | "violet" | "indigo" => Some(rgb(185, 130, 240)),
        "fuchsia" => Some(rgb(225, 95, 215)),
        "pink" => Some(rgb(240, 155, 185)),
        "brown" => Some(rgb(165, 105, 70)),
        "slategray" | "slategrey" => Some(rgb(120, 132, 148)),
        _ => None,
    }
}

/// Ensures `fg` (Win32 BGR COLORREF) stays readable against `bg` by flipping/adjusting
/// luminance when contrast is too low (useful for dark-mode safety on inline styles).
pub fn ensure_contrast(fg: u32, bg: u32) -> u32 {
    let lum = |c: u32| -> f32 {
        let r = (c & 0xFF) as f32 / 255.0;
        let g = ((c >> 8) & 0xFF) as f32 / 255.0;
        let b = ((c >> 16) & 0xFF) as f32 / 255.0;
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let lf = lum(fg);
    let lb = lum(bg);
    let hi = lf.max(lb);
    let lo = lf.min(lb);
    if (hi + 0.05) / (lo + 0.05) >= 3.0 {
        return fg;
    }
    if lb < 0.45 {
        // Lighten toward crisp off-white while keeping hue tint.
        let ch = |sh: u32| {
            let v = ((fg >> sh) & 0xFF) as f32;
            (v + (238.0 - v) * 0.72).round().clamp(0.0, 255.0) as u8
        };
        rgb(ch(0), ch(8), ch(16))
    } else {
        // Darken toward ink while keeping hue tint.
        let ch = |sh: u32| {
            let v = ((fg >> sh) & 0xFF) as f32;
            (v * 0.28 + 20.0).round().clamp(0.0, 255.0) as u8
        };
        rgb(ch(0), ch(8), ch(16))
    }
}

#[derive(Clone, Default)]
pub(super) struct CssProps {
    pub hidden: bool,
    pub color: Option<u32>,
    pub bg: Option<u32>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub centered: bool,
}

impl CssProps {
    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        !self.hidden
            && self.color.is_none()
            && self.bg.is_none()
            && !self.bold
            && !self.italic
            && !self.underline
            && !self.centered
    }

    pub(super) fn merge_fallback(&mut self, rule: &CssProps) {
        if rule.hidden {
            self.hidden = true;
        }
        if self.color.is_none() {
            self.color = rule.color;
        }
        if self.bg.is_none() {
            self.bg = rule.bg;
        }
        if rule.bold {
            self.bold = true;
        }
        if rule.italic {
            self.italic = true;
        }
        if rule.underline {
            self.underline = true;
        }
        if rule.centered {
            self.centered = true;
        }
    }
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
        } else if k.eq_ignore_ascii_case("background-color") {
            if let Some(c) = parse_css_color(v) {
                p.bg = Some(c);
            }
        } else if k.eq_ignore_ascii_case("background") {
            if let Some(c) = parse_css_color(v).or_else(|| {
                v.split_whitespace().find_map(parse_css_color)
            }) {
                p.bg = Some(c);
            }
        } else if k.eq_ignore_ascii_case("font-weight")
            && (find_bytes_ci(v.as_bytes(), b"bold").is_some()
                || v.starts_with('6')
                || v.starts_with('7')
                || v.starts_with('8')
                || v.starts_with('9'))
        {
            p.bold = true;
        } else if k.eq_ignore_ascii_case("font-style")
            && (find_bytes_ci(v.as_bytes(), b"italic").is_some()
                || find_bytes_ci(v.as_bytes(), b"oblique").is_some())
        {
            p.italic = true;
        } else if k.eq_ignore_ascii_case("text-decoration")
            && find_bytes_ci(v.as_bytes(), b"underline").is_some()
        {
            p.underline = true;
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
    if class_rules.len() >= MAX_CLASS_RULES {
        return;
    }
    let mut end_cap = css.len().min(MAX_STYLESHEET_BYTES);
    while end_cap > 0 && !css.is_char_boundary(end_cap) {
        end_cap -= 1;
    }
    let clean = strip_css_comments(&css[..end_cap]);
    let b = clean.as_bytes();
    let mut pos = 0usize;
    while pos < b.len() && class_rules.len() < MAX_CLASS_RULES {
        let Some(rel_open) = clean[pos..].find('{') else {
            break;
        };
        let open = pos + rel_open;
        let sel = clean[pos..open].trim();
        let mut depth = 1usize;
        let mut j = open + 1;
        let mut quote: u8 = 0;
        while j < b.len() && depth > 0 {
            let ch = b[j];
            if quote != 0 {
                if ch == b'\\' && j + 1 < b.len() {
                    j += 2;
                    continue;
                }
                if ch == quote {
                    quote = 0;
                }
            } else if ch == b'"' || ch == b'\'' {
                quote = ch;
            } else if ch == b'{' {
                depth += 1;
            } else if ch == b'}' {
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
        if props.is_empty() {
            continue;
        }
        for part in sel.split(',') {
            let p = part.trim();
            if let Some(cls) = p.strip_prefix('.') {
                if !cls.is_empty()
                    && cls
                        .bytes()
                        .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-' || ch == b'_')
                    && class_rules.len() < MAX_CLASS_RULES
                {
                    class_rules.insert(cls.to_ascii_lowercase(), props.clone());
                }
            }
        }
    }
}

/// Rejects unsafe, undecodable (SVG/AVIF/WebP under GDI+), or control-byte image URLs.
pub(super) fn is_usable_img_url(u: &str) -> bool {
    let t = u.trim();
    if t.is_empty() || t.len() > 2048 {
        return false;
    }
    if t.bytes().any(|b| b < 0x20 || b == 0x7F || b == b'\\') {
        return false;
    }
    if starts_with_ci(t, b"data:")
        || starts_with_ci(t, b"javascript:")
        || starts_with_ci(t, b"vbscript:")
        || starts_with_ci(t, b"action:")
        || starts_with_ci(t, b"lumen:")
        || starts_with_ci(t, b"file:")
    {
        return false;
    }
    let no_q = t.split(['?', '#']).next().unwrap_or(t);
    let nb = no_q.as_bytes();
    !(ends_with_ci_bytes(nb, b".svg")
        || ends_with_ci_bytes(nb, b".avif")
        || ends_with_ci_bytes(nb, b".webp"))
}

/// Selects the best usable candidate from a `srcset` attribute, preferring widths near 660..=920px
/// (falling back to the smallest >= 320w, `1x`, or first usable URL).
pub(super) fn best_srcset_url(srcset: &str) -> Option<String> {
    let mut best: Option<(&str, i32)> = None;
    for entry in srcset.split(',') {
        let mut parts = entry.trim().split_whitespace();
        let Some(url) = parts.next() else {
            continue;
        };
        if !is_usable_img_url(url) {
            continue;
        }
        let desc = parts.next().unwrap_or("1x");
        let score = if let Some(w_str) = desc.strip_suffix('w').or_else(|| desc.strip_suffix('W')) {
            if let Ok(w) = w_str.parse::<i32>() {
                if (660..=920).contains(&w) {
                    1000 - (w - 720).abs()
                } else if w >= 320 && w < 660 {
                    600 - (660 - w)
                } else if w > 920 && w <= 1600 {
                    500 - (w - 920) / 4
                } else {
                    100
                }
            } else {
                200
            }
        } else if desc.eq_ignore_ascii_case("1x") {
            700
        } else if desc.eq_ignore_ascii_case("1.5x") {
            650
        } else if desc.eq_ignore_ascii_case("2x") {
            550
        } else {
            250
        };
        if best.is_none_or(|(_, s)| score > s) {
            best = Some((url, score));
        }
    }
    best.map(|(u, _)| u.to_string())
}

/// Short-circuiting image URL picker: inspects raw attributes first and allocates/decodes only the winner.
pub(super) fn pick_img_src(tag_raw: &str, picture_src: Option<&str>) -> String {
    for name in ["data-src", "data-lazy-src", "data-original", "data-url"] {
        if let Some(raw) = attr_raw(tag_raw, name) {
            let dec = decode_cow(raw);
            let t = dec.trim();
            if is_usable_img_url(t) {
                return t.to_string();
            }
        }
    }
    for name in ["data-srcset", "srcset"] {
        if let Some(raw) = attr_raw(tag_raw, name) {
            let dec = decode_cow(raw);
            if let Some(u) = best_srcset_url(&dec) {
                return u;
            }
        }
    }
    if let Some(raw) = attr_raw(tag_raw, "src") {
        let dec = decode_cow(raw);
        let t = dec.trim();
        if is_usable_img_url(t) {
            return t.to_string();
        }
    }
    if let Some(ps) = picture_src {
        let t = ps.trim();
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
