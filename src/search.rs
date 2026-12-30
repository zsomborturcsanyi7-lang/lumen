//! Structured search result extraction from DuckDuckGo Lite HTML.
//! Produces rich result cards (title, real URL, display domain, snippet).

use std::borrow::Cow;

use crate::html;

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

/// Reads an attribute value from a tag (quoted or unquoted) with word-boundary matching and zero tag alloc.
fn attr(tag: &str, name: &str) -> Option<String> {
    let b = tag.as_bytes();
    let nb = name.as_bytes();
    let mut from = 0usize;
    while from + nb.len() <= b.len() {
        let rel = find_ci(&tag[from..], name)?;
        let pos = from + rel;
        from = pos + 1;
        if pos > 0 && !b[pos - 1].is_ascii_whitespace() {
            continue;
        }
        let mut i = pos + nb.len();
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= b.len() || b[i] != b'=' {
            continue;
        }
        i += 1;
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= b.len() {
            return None;
        }
        let q = b[i];
        if q == b'"' || q == b'\'' {
            i += 1;
            let start = i;
            while i < b.len() && b[i] != q {
                i += 1;
            }
            return Some(html::decode(&tag[start..i]));
        } else {
            let start = i;
            while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'>' && b[i] != b'/' {
                i += 1;
            }
            return Some(html::decode(&tag[start..i]));
        }
    }
    None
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

/// Extracts the real target URL from DuckDuckGo's redirect `uddg=` parameter.
/// Rejects unsafe non-HTTP(S) schemes.
fn real_url(href: &str) -> String {
    if let Some(i) = find_ci(href, "uddg=") {
        let rest = &href[i + 5..];
        let end = rest.find('&').unwrap_or(rest.len());
        let decoded = percent_decode(&rest[..end]);
        // Inner URL may also be percent-encoded (e.g. %3A -> :, %2F -> /).
        let decoded2 = if decoded.contains('%') {
            percent_decode(&decoded)
        } else {
            decoded
        };
        if decoded2.starts_with("http://") || decoded2.starts_with("https://") {
            return decoded2;
        }
        return String::new();
    }
    let trimmed = href.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else if let Some(rel) = trimmed.strip_prefix("//") {
        format!("https://{rel}")
    } else {
        String::new()
    }
}

fn text_between(html_s: &str, from: usize, close: &str) -> String {
    if let Some(stop) = find_ci(&html_s[from..], close) {
        let raw = &html_s[from..from + stop];
        let stripped = strip_tags(raw);
        html::decode(&stripped).trim().to_string()
    } else {
        String::new()
    }
}

/// Extracts text up to the nearest closing tag (`<span>` on DDG, `<td>` elsewhere).
fn text_until_any(html_s: &str, from: usize, closers: &[&str]) -> String {
    let mut end: Option<usize> = None;
    for c in closers {
        if let Some(p) = find_ci(&html_s[from..], c) {
            let a = from + p;
            if end.map_or(true, |e| a < e) {
                end = Some(a);
            }
        }
    }
    match end {
        Some(e) => {
            let stripped = strip_tags(&html_s[from..e]);
            html::decode(&stripped).trim().to_string()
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
    find_ci(html_s, "result-link")?;
    let mut hits = Vec::new();
    let mut pos = 0;
    while hits.len() < 20 {
        let Some(rel) = find_ci(&html_s[pos..], "result-link") else {
            break;
        };
        let abs = pos + rel;
        let tag_start = html_s[..abs].rfind("<a ").unwrap_or(abs);
        let Some(tag_end) = html_s[tag_start..].find('>') else {
            break;
        };
        let tag = &html_s[tag_start..tag_start + tag_end + 1];
        let content = text_between(html_s, tag_start + tag_end + 1, "</a>");
        let href = attr(tag, "href").unwrap_or_default();

        let snippet = if let Some(si) = find_ci(&html_s[abs..], "result-snippet") {
            let sabs = abs + si;
            if let Some(gt) = html_s[sabs..].find('>') {
                text_between(html_s, sabs + gt + 1, "</td>")
            } else {
                String::new()
            }
        } else {
            String::new()
        };

        let display = if let Some(di) = find_ci(&html_s[abs..], "link-text") {
            let dabs = abs + di;
            if let Some(gt) = html_s[dabs..].find('>') {
                text_until_any(html_s, dabs + gt + 1, &["</span>", "</td>"])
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
                    title: content,
                    url,
                    display,
                    snippet,
                });
            }
        }
        pos = abs + 11;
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
          <tr><td>2.&nbsp;</td><td><a href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2Fa%3Fb%3D1" class='result-link'>Second Result</a></td></tr>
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
    fn non_search_page_and_malformed_percent() {
        assert!(parse("<html><body>hello</body></html>").is_none());
        // Malformed UTF-8 percent escape must not panic
        assert_eq!(percent_decode("a%é1"), "a%é1");
        assert_eq!(real_url("javascript:alert(1)"), "");
        assert_eq!(
            attr(r#"<a data-href="bad" href="https://ok.test">"#, "href").as_deref(),
            Some("https://ok.test")
        );
    }
}
