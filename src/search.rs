//! Structured search result extraction from DuckDuckGo Lite HTML.
//! Produces rich result cards (title, real URL, display domain, snippet) with strict
//! per-result slice bounds, DDG markup verification, and `security::classify` URL validation.

use std::borrow::Cow;

use crate::html;
use crate::security;

const MAX_HITS: usize = 20;
const MAX_CANDIDATES: usize = 200;
const MAX_URL_BYTES: usize = 2048;
const MAX_TITLE_BYTES: usize = 300;
const MAX_DISPLAY_BYTES: usize = 200;
const MAX_SNIPPET_BYTES: usize = 600;
const ANCHOR_LOOKBACK_BYTES: usize = 2048;

#[derive(Clone, Debug)]
pub struct Hit {
    pub title: String,
    pub url: String,
    pub display: String,
    pub snippet: String,
}

#[inline]
fn find_ci(hay: &str, needle: &str) -> Option<usize> {
    let h = hay.as_bytes();
    let n = needle.as_bytes();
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

/// Finds a quote-bounded `class='result-link'` or `class="result-link"` marker inside `hay`,
/// avoiding false positives from arbitrary articles or CSS substrings.
fn find_result_link_class(hay: &str) -> Option<usize> {
    let b = hay.as_bytes();
    let mut from = 0usize;
    while from < b.len() {
        let rel = find_ci(&hay[from..], "result-link")?;
        let pos = from + rel;
        let end = pos + 11;
        from = end;
        let before_ok = pos > 0 && matches!(b[pos - 1], b'\'' | b'"' | b' ' | b'\t');
        let after_ok = end < b.len() && matches!(b[end], b'\'' | b'"' | b' ' | b'\t');
        if !before_ok || !after_ok {
            continue;
        }
        // Verify this token sits inside a `class=` attribute on the enclosing tag.
        let win_start = pos.saturating_sub(256);
        let Some(lt_rel) = hay[win_start..pos].rfind('<') else {
            continue;
        };
        let tag_start = win_start + lt_rel;
        if let Some(gt_rel) = hay[tag_start..].find('>') {
            let tag_inner = &hay[tag_start + 1..tag_start + gt_rel];
            if let Some(cls) = html::attr_raw(tag_inner, "class") {
                if cls.split_whitespace().any(|t| t.eq_ignore_ascii_case("result-link")) {
                    return Some(pos);
                }
            }
        }
    }
    None
}

fn find_anchor_start(html_s: &str, abs: usize) -> Option<usize> {
    let min_pos = abs.saturating_sub(ANCHOR_LOOKBACK_BYTES);
    let bytes = html_s.as_bytes();
    let mut i = abs;
    while i > min_pos {
        i -= 1;
        if bytes[i] == b'<'
            && bytes.get(i + 1).is_some_and(|c| c.eq_ignore_ascii_case(&b'a'))
            && bytes.get(i + 2).is_some_and(|c| c.is_ascii_whitespace())
        {
            return Some(i);
        }
    }
    None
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

#[inline]
fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

fn has_hex_percent(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    while i + 2 < b.len() {
        if b[i] == b'%' && hex_val(b[i + 1]).is_some() && hex_val(b[i + 2]).is_some() {
            return true;
        }
        i += 1;
    }
    false
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    if !b.contains(&b'%') {
        return s.to_string();
    }
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(hi), Some(lo)) = (hex_val(b[i + 1]), hex_val(b[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn validate_hit_url(cand: &str) -> String {
    let trimmed = cand.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_URL_BYTES {
        return String::new();
    }
    if trimmed
        .bytes()
        .any(|b| b <= 0x20 || b == 0x7F || b == b'\\')
    {
        return String::new();
    }
    let b = trimmed.as_bytes();
    let is_http = b.len() >= 8
        && (b[..7].eq_ignore_ascii_case(b"http://")
            || b[..8].eq_ignore_ascii_case(b"https://"));
    if !is_http {
        return String::new();
    }
    // Reject embedded userinfo (`user@evil`) and non-public/SSRF hosts.
    let after_scheme = if b[4].eq_ignore_ascii_case(&b's') {
        &trimmed[8..]
    } else {
        &trimmed[7..]
    };
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return String::new();
    }
    match security::classify(trimmed) {
        Ok(security::Target::Web(_)) => trimmed.to_string(),
        _ => String::new(),
    }
}

/// Extracts and validates the real target URL from DuckDuckGo's redirect `uddg=` parameter.
fn real_url(href: &str) -> String {
    if let Some(i) = find_ci(href, "uddg=") {
        let rest = &href[i + 5..];
        let end = rest
            .find(|c: char| c == '&' || c == '#' || c.is_ascii_whitespace())
            .unwrap_or(rest.len());
        let decoded = percent_decode(&rest[..end]);
        let decoded2 = if has_hex_percent(&decoded) {
            percent_decode(&decoded)
        } else {
            decoded
        };
        return validate_hit_url(&decoded2);
    }
    let trimmed = href.trim();
    if let Some(rel) = trimmed.strip_prefix("//") {
        validate_hit_url(&format!("https://{rel}"))
    } else {
        validate_hit_url(trimmed)
    }
}

fn text_between(slice: &str, from: usize, close: &str) -> String {
    if from >= slice.len() {
        return String::new();
    }
    if let Some(stop) = find_ci(&slice[from..], close) {
        let raw = &slice[from..from + stop];
        let stripped = strip_tags(raw);
        html::decode_cow(&stripped).trim().to_string()
    } else {
        String::new()
    }
}

/// Extracts text up to the nearest closing tag (`<span>` on DDG, `<td>` elsewhere).
fn text_until_any(slice: &str, from: usize, closers: &[&str]) -> String {
    if from >= slice.len() {
        return String::new();
    }
    let mut end: Option<usize> = None;
    for c in closers {
        if let Some(p) = find_ci(&slice[from..], c) {
            let a = from + p;
            if end.is_none_or(|e| a < e) {
                end = Some(a);
            }
        }
    }
    match end {
        Some(e) => {
            let stripped = strip_tags(&slice[from..e]);
            html::decode_cow(&stripped).trim().to_string()
        }
        None => String::new(),
    }
}

fn strip_tags(s: &str) -> Cow<'_, str> {
    if !s.contains('<') {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let Some(rel_lt) = b[i..].iter().position(|&c| c == b'<') else {
            out.push_str(&s[i..]);
            break;
        };
        if rel_lt > 0 {
            out.push_str(&s[i..i + rel_lt]);
            i += rel_lt;
        }
        if let Some(end) = b[i..].iter().position(|&c| c == b'>') {
            i += end + 1;
        } else {
            break;
        }
    }
    Cow::Owned(out)
}

/// Returns structured hits if the HTML is a DDG Lite results page; otherwise `None`.
pub fn parse(html_s: &str) -> Option<Vec<Hit>> {
    let first = find_result_link_class(html_s)?;
    // Guard against random sites that happen to have a `.result-link` CSS class.
    let looks_ddg = find_ci(html_s, "result-snippet").is_some()
        || find_ci(html_s, "link-text").is_some()
        || find_ci(html_s, "duckduckgo.com").is_some()
        || find_ci(html_s, "uddg=").is_some();
    if !looks_ddg {
        return None;
    }

    let mut hits = Vec::new();
    let mut cur = Some(first);
    let mut seen = 0usize;
    while let Some(abs) = cur {
        if hits.len() >= MAX_HITS || seen >= MAX_CANDIDATES {
            break;
        }
        seen += 1;
        let next_start = abs + 11;
        let next_abs = if next_start < html_s.len() {
            find_result_link_class(&html_s[next_start..]).map(|r| next_start + r)
        } else {
            None
        };
        let chunk_end = next_abs.unwrap_or(html_s.len());
        let chunk = &html_s[abs..chunk_end];

        if let Some(tag_start) = find_anchor_start(html_s, abs) {
            if let Some(tag_end) = html_s[tag_start..chunk_end].find('>') {
                let tag_inner = &html_s[tag_start + 1..tag_start + tag_end];
                let content =
                    text_between(html_s, tag_start + tag_end + 1, "</a>");
                let href = html::attr_raw(tag_inner, "href")
                    .map(|raw| html::decode_cow(raw).into_owned())
                    .unwrap_or_default();

                let snippet = if let Some(si) = find_ci(chunk, "result-snippet") {
                    if let Some(gt) = chunk[si..].find('>') {
                        text_between(chunk, si + gt + 1, "</td>")
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                };

                let display = if let Some(di) = find_ci(chunk, "link-text") {
                    if let Some(gt) = chunk[di..].find('>') {
                        text_until_any(chunk, di + gt + 1, &["</span>", "</td>"])
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                };

                if !content.is_empty() {
                    let url = real_url(&href);
                    if !url.is_empty() {
                        hits.push(Hit {
                            title: cap_utf8(&content, MAX_TITLE_BYTES),
                            url,
                            display: cap_utf8(&display, MAX_DISPLAY_BYTES),
                            snippet: cap_utf8(&snippet, MAX_SNIPPET_BYTES),
                        });
                    }
                }
            }
        }
        cur = next_abs;
    }
    if hits.is_empty() { None } else { Some(hits) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structured_results() {
        let html_s = r#"
        <table>
          <tr><td>1.&nbsp;</td><td><a rel="nofollow" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fservo.org%2F&amp;rut=abc" class='result-link'>Servo aims to empower developers ...</a></td></tr>
          <tr><td>&nbsp;&nbsp;&nbsp;</td><td class='result-snippet'>Servo is a web <b>browser</b> rendering engine written in <b>Rust</b>.</td></tr>
          <tr><td><span class='link-text'>servo.org</span></td></tr>
          <tr><td>2.&nbsp;</td><td><a	href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2Fa%3Fb%3D1" class='result-link'>Second Result</a></td></tr>
          <tr><td>&nbsp;&nbsp;&nbsp;</td><td class='result-snippet'>Second summary snippet.</td></tr>
          <tr><td><span class='link-text'>example.com</span></td></tr>
        </table>"#;
        let hits = parse(html_s).expect("expected search results");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].title, "Servo aims to empower developers ...");
        assert_eq!(hits[0].url, "https://servo.org/");
        assert_eq!(
            hits[0].snippet,
            "Servo is a web browser rendering engine written in Rust."
        );
        assert_eq!(hits[0].display, "servo.org");
        assert_eq!(hits[1].url, "https://example.com/a?b=1");
        assert_eq!(hits[1].title, "Second Result");
    }

    #[test]
    fn no_cross_result_stealing_and_no_false_positive() {
        // Non-DDG page mentioning "result-link" in prose must NOT be wiped as search results.
        assert!(parse("<p>Parsing class='result-link' in docs</p>").is_none());
        assert!(parse("<a class=\"my-result-link\" href=\"https://example.com\">x</a>").is_none());

        // Hit 1 lacks snippet; it must NOT steal Hit 2's snippet/display.
        let html_s = r#"
        <table>
          <tr><td><a class='result-link' href="//duckduckgo.com/l/?uddg=https%3A%2F%2Ffirst.example%2F">First</a></td></tr>
          <tr><td><a class='result-link' href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fsecond.example%2F">Second</a></td></tr>
          <tr><td class='result-snippet'>Only second snippet</td></tr>
          <tr><td><span class='link-text'>second.example</span></td></tr>
        </table>"#;
        let hits = parse(html_s).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].snippet, "");
        assert_eq!(hits[0].display, "");
        assert_eq!(hits[1].snippet, "Only second snippet");
        assert_eq!(hits[1].display, "second.example");
    }

    #[test]
    fn non_search_page_and_malformed_or_hostile_urls() {
        assert!(parse("<html><body>hello</body></html>").is_none());
        assert_eq!(percent_decode("a%é1"), "a%é1");
        assert_eq!(real_url("javascript:alert(1)"), "");
        assert_eq!(
            real_url("//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%250d%250aX"),
            ""
        );
        assert_eq!(
            real_url("//duckduckgo.com/l/?uddg=http%3A%2F%2F127.0.0.1%2Fadmin"),
            ""
        );
        assert_eq!(
            real_url("//duckduckgo.com/l/?uddg=https%3A%2F%2Fuser%40good.com%40evil.com%2F"),
            ""
        );
        assert_eq!(
            html::attr_raw(r#"<a data-href="bad" href="https://ok.test">"#, "href"),
            Some("https://ok.test")
        );
    }
}
