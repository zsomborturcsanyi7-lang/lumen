//! Security boundary — core principle: **deny by default**.
//! Zero external crates, no regex: every check uses explicit Rust std validation.
//! Opens only user-requested HTTP/HTTPS targets or allowlisted `lumen://` pages,
//! rejecting unsafe schemes and private/loopback SSRF addresses.

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Blank,
    Internal(String),
    Web(String),
}

const ALLOWED_INTERNAL: [&str; 8] = [
    "history",
    "bookmarks",
    "downloads",
    "settings",
    "extensions",
    "import",
    "welcome",
    "ticket",
];

fn find_ci(hay: &str, needle: &str) -> Option<usize> {
    let h = hay.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || n.len() > h.len() {
        return None;
    }
    (0..=h.len() - n.len()).find(|&i| {
        h[i..i + n.len()]
            .iter()
            .zip(n)
            .all(|(a, b)| a.to_ascii_lowercase() == *b)
    })
}

fn has_spoof_chars(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'
        )
    })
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
    let h = host.trim().trim_end_matches('.');
    if h.is_empty() {
        return None;
    }
    let parts: Vec<&str> = h.split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut vals = [0u32; 4];
    for (idx, p) in parts.iter().enumerate() {
        vals[idx] = parse_ip_part(p)?;
    }
    match parts.len() {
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

fn is_private_host(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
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
    if let Ok(ip) = clean_v6.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => is_private_ipv4_u32(u32::from(v4)),
            std::net::IpAddr::V6(v6) => {
                let seg = v6.segments();
                v6.is_loopback()
                    || v6.is_unspecified()
                    || (seg[0] & 0xfe00) == 0xfc00
                    || (seg[0] & 0xffc0) == 0xfe80
                    || v6.to_ipv4_mapped().is_some_and(|m| is_private_ipv4_u32(u32::from(m)))
            }
        };
    }
    false
}

/// Validates and canonicalizes a user-supplied URL.
/// Rejects: `javascript:`, `data:`, `vbscript:`, `file:`, `chrome:`, `about:`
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

    // Reject control characters, whitespace, and invisible/BiDi spoofing characters.
    if s.chars().any(|c| c.is_control() || c.is_whitespace()) || has_spoof_chars(s) {
        return Err("disallowed character in URL".into());
    }
    // Reject path traversal (`..` / encoded `%2e%2e` / `%252e`), NUL bytes, and backslashes.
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

    // Internal pages: strictly allowlisted `lumen://` views.
    if let Some(rest) = s
        .strip_prefix("lumen://")
        .or_else(|| s.strip_prefix("LUMEN://"))
    {
        let page = rest.trim_matches('/').to_ascii_lowercase();
        if ALLOWED_INTERNAL.contains(&page.as_str()) {
            return Ok(Target::Internal(page));
        }
        return Err(format!("unknown internal page: lumen://{page}"));
    }

    // Explicit `scheme:` prefix — only http/https are permitted (`about:blank` and
    // `lumen://` returned above). All others are rejected with a clear reason.
    if let Some(i) = s.find(':') {
        if i > 0 && s[..i].bytes().all(|b| b.is_ascii_alphabetic()) {
            let scheme = s[..i].to_ascii_lowercase();
            if scheme != "http" && scheme != "https" {
                return Err(format!("disallowed scheme: {scheme}"));
            }
        }
    }

    let (secure, rest) = if let Some(r) = s.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = s.strip_prefix("http://") {
        (false, r)
    } else if !s.contains("://") && s.chars().next().is_some_and(|c| c.is_ascii_alphanumeric()) {
        // Bare domain (e.g. "example.com"): default to HTTPS.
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

    // Embedded credentials in URLs are blocked.
    if authority.contains('@') {
        return Err("embedded credentials are disallowed in URLs".into());
    }

    let (host, port) = if let Some((h, p)) = authority.rsplit_once(':') {
        if p.parse::<u16>().is_err() {
            return Err("invalid port".into());
        }
        (h, Some(p.parse::<u16>().unwrap()))
    } else {
        (authority, None)
    };
    let host_norm = host.trim_end_matches('.');
    if host_norm.is_empty() || host_norm.contains("..") {
        return Err("missing hostname".into());
    }
    if host_norm.starts_with('[')
        || host_norm.contains(']')
        || host_norm.parse::<std::net::IpAddr>().is_ok()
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
    let canonical = format!("{scheme}://{host_norm}{path}");
    Ok(Target::Web(canonical))
}

/// Validates Pro WebView2 navigations & popup targets (blocks dangerous protocols & SSRF
/// while keeping auth/Turnstile `about:blank`, `blob:`, `data:` subframes, and extensions working).
pub fn is_safe_webview_nav(url: &str, is_top_level: bool) -> bool {
    let u = url.trim();
    if u.is_empty() || has_spoof_chars(u) {
        return false;
    }
    let low = u.to_ascii_lowercase();
    if low == "about:blank" || low == "about:srcdoc" {
        return true;
    }
    if low.starts_with("chrome-extension://") || low.starts_with("extension://") || low.starts_with("blob:") {
        return true;
    }
    if low.starts_with("data:") {
        return !is_top_level || !low.contains("text/html");
    }
    if !(low.starts_with("https://") || low.starts_with("http://")) {
        return false;
    }
    let rest = if let Some(r) = low.strip_prefix("https://") {
        r
    } else {
        low.strip_prefix("http://").unwrap_or("")
    };
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    if auth.is_empty() || auth.contains('@') {
        return false;
    }
    let host = if auth.starts_with('[') {
        auth.split(']').next().unwrap_or("").trim_start_matches('[')
    } else {
        auth.rsplit_once(':').map(|(h, _)| h).unwrap_or(auth)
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
    let unquoted = val
        .trim()
        .trim_matches(|c| c == '"' || c == '\'');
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
    s.starts_with(b"javascript:") || s.starts_with(b"vbscript:") || s.starts_with(b"data:")
}

/// Strips all `on*=` event handlers, `srcdoc`/`formaction`, and unsafe attribute URIs.
fn strip_event_attrs(tag_inner: &str) -> String {
    let mut out = String::with_capacity(tag_inner.len());
    let b = tag_inner.as_bytes();
    let mut i = 0;
    while i < b.len() && !b[i].is_ascii_whitespace() {
        let ch = tag_inner[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    while i < b.len() {
        let ws_start = i;
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= b.len() {
            out.push_str(&tag_inner[ws_start..]);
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
                while j < b.len() && !b[j].is_ascii_whitespace() {
                    j += 1;
                }
                val_end = j;
            }
        }
        let lower_attr = attr_name.to_ascii_lowercase();
        let is_event = (lower_attr.starts_with("on")
            && lower_attr.len() > 2
            && lower_attr.as_bytes()[2].is_ascii_alphabetic())
            || lower_attr == "srcdoc"
            || lower_attr == "formaction";
        let is_bad_uri = matches!(
            lower_attr.as_str(),
            "href" | "src" | "action" | "poster" | "xlink:href"
        ) && val_end > val_start
            && starts_with_unsafe_uri(&tag_inner[val_start..val_end]);
        if !is_event && !is_bad_uri {
            out.push_str(&tag_inner[ws_start..val_end]);
        }
        i = val_end;
        if i == attr_start {
            let ch = tag_inner[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

#[inline]
fn has_dangerous_attr_hint(full: &str) -> bool {
    let b = full.as_bytes();
    if b.contains(&b':') {
        return true;
    }
    if !b.contains(&b'=') {
        return false;
    }
    if has_ascii_ci(full, b"srcdoc") || has_ascii_ci(full, b"formaction") {
        return true;
    }
    for i in 0..b.len().saturating_sub(3) {
        if b[i].is_ascii_whitespace()
            && b[i + 1].to_ascii_lowercase() == b'o'
            && b[i + 2].to_ascii_lowercase() == b'n'
            && b[i + 3].is_ascii_alphabetic()
        {
            return true;
        }
    }
    false
}

#[inline]
pub fn has_script_hint(raw: &str) -> bool {
    has_ascii_ci(raw, b"<script")
}

#[inline]
fn has_ascii_ci(hay: &str, needle: &[u8]) -> bool {
    let h = hay.as_bytes();
    if needle.is_empty() || needle.len() > h.len() {
        return false;
    }
    let first = needle[0];
    let mut i = 0;
    let limit = h.len() - needle.len();
    while i <= limit {
        if h[i].to_ascii_lowercase() == first
            && h[i + 1..i + needle.len()]
                .iter()
                .zip(&needle[1..])
                .all(|(a, b)| a.to_ascii_lowercase() == *b)
        {
            return true;
        }
        i += 1;
    }
    false
}

/// Strips unsafe HTML blocks prior to parsing so Lite mode renders clean content.
/// Uses bulk byte-slice copies between `<` tags (`memcpy` speed) with zero per-tag allocations.
pub fn sanitize_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let Some(rel_lt) = bytes[i..].iter().position(|&b| b == b'<') else {
            out.push_str(&raw[i..]);
            break;
        };
        if rel_lt > 0 {
            out.push_str(&raw[i..i + rel_lt]);
            i += rel_lt;
        }
        // Skip HTML comments <!-- ... -->
        if bytes[i..].starts_with(b"<!--") {
            if let Some(stop) = raw[i + 4..].find("-->") {
                i += 4 + stop + 3;
                continue;
            }
        }
        if let Some(end) = bytes[i..].iter().position(|&b| b == b'>') {
            let full = &raw[i + 1..i + end];
            let t = full.trim_start();
            let is_close = t.starts_with('/');
            let name_src = t.trim_start_matches('/');
            let name_end = name_src
                .bytes()
                .position(|b| b.is_ascii_whitespace() || b == b'/' || b == b'>')
                .unwrap_or(name_src.len());
            let name = &name_src[..name_end];

            // Dangerous blocks: skip full inner content up to the closing tag.
            let is_danger = name.eq_ignore_ascii_case("script")
                || name.eq_ignore_ascii_case("iframe")
                || name.eq_ignore_ascii_case("object")
                || name.eq_ignore_ascii_case("embed")
                || name.eq_ignore_ascii_case("svg")
                || name.eq_ignore_ascii_case("math")
                || name.eq_ignore_ascii_case("noscript")
                || name.eq_ignore_ascii_case("template")
                || name.eq_ignore_ascii_case("style")
                || name.eq_ignore_ascii_case("frame")
                || name.eq_ignore_ascii_case("frameset")
                || name.eq_ignore_ascii_case("applet");
            if is_danger && !is_close {
                let close = format!("</{}", name.to_ascii_lowercase());
                if let Some(stop) = find_ci(&raw[i + end + 1..], &close) {
                    i += end + 1 + stop + close.len();
                    while i < bytes.len() && bytes[i] != b'>' {
                        i += 1;
                    }
                    if i < bytes.len() {
                        i += 1;
                    }
                    continue;
                }
                i += end + 1;
                continue;
            }
            if is_danger && is_close {
                i += end + 1;
                continue;
            }

            if name.eq_ignore_ascii_case("base")
                || (name.eq_ignore_ascii_case("meta") && has_ascii_ci(full, b"refresh"))
            {
                i += end + 1;
                continue;
            }

            // Strip any `on*` events, `srcdoc`, `formaction`, and unsafe `javascript:`/`vbscript:`/`data:` URIs.
            if !is_close && has_dangerous_attr_hint(full) {
                out.push('<');
                out.push_str(&strip_event_attrs(full));
                out.push('>');
                i += end + 1;
                continue;
            }

            out.push('<');
            out.push_str(full);
            out.push('>');
            i += end + 1;
        } else {
            out.push('<');
            i += 1;
        }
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
            "lumen://evil",
        ] {
            assert!(classify(u).is_err(), "unexpectedly allowed: {u}");
        }
    }

    #[test]
    fn ssrf_blocking() {
        for u in [
            "http://127.0.0.1/admin",
            "http://localhost/x",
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
        assert!(classify("http://example.com/%0d%0aX").is_ok()); // percent-encoded, not raw CRLF
        assert!(classify("http://example.com/\r\nX: y").is_err());
    }

    #[test]
    fn valid_targets() {
        assert_eq!(
            classify("example.com"),
            Ok(Target::Web("https://example.com/".into()))
        );
        assert_eq!(
            classify("https://example.com/a?b=1"),
            Ok(Target::Web("https://example.com/a?b=1".into()))
        );
        assert_eq!(classify("about:blank"), Ok(Target::Blank));
        assert_eq!(
            classify("lumen://history"),
            Ok(Target::Internal("history".into()))
        );
        assert_eq!(
            classify("lumen://settings"),
            Ok(Target::Internal("settings".into()))
        );
        assert_eq!(
            classify("lumen://import"),
            Ok(Target::Internal("import".into()))
        );
    }

    #[test]
    fn html_sanitization() {
        let h = "<base href=\"https://evil.test/\"><body onload=\"evil()\" onpointerover=\"evil()\"><p>ok</p><style>body{display:none}</style><script>alert(1)</script><iframe srcdoc=\"<p>x</p>\"></iframe><a href=\"java\tscript:evil()\">click</a><a href=\"https://example.com\" onclick=\"x()\" formaction=\"http://evil.com\">good</a></body>";
        let c = sanitize_html(h);
        assert!(!c.contains("script"));
        assert!(!c.contains("style"));
        assert!(!c.contains("<base"));
        assert!(!c.contains("javascript:"));
        assert!(!c.contains("java\tscript:"));
        assert!(!c.contains("onload"));
        assert!(!c.contains("onpointerover"));
        assert!(!c.contains("onclick"));
        assert!(!c.contains("formaction"));
        assert!(c.contains("ok"));
        assert!(c.contains("https://example.com"));
    }

    #[test]
    fn advanced_ssrf_and_webview_nav_shield() {
        // Obfuscated & trailing-dot SSRF vectors rejected
        for bad in [
            "https://2130706433/",
            "http://0x7f000001/",
            "http://0177.0.0.1/",
            "http://127.1/",
            "https://localhost./admin",
            "https://app.localhost/",
            "http://0.0.0.0/",
            "http://100.64.0.1/",
            "http://metadata.google.internal/",
            "https://example.com/\u{202E}exe",
            "https://example.com/%252e%252e/etc/passwd",
        ] {
            assert!(classify(bad).is_err(), "SSRF vector unexpectedly allowed: {bad}");
        }

        // Pro WebView2 navigation guard
        assert!(is_safe_webview_nav("https://challenges.cloudflare.com/cdn-cgi/", false));
        assert!(is_safe_webview_nav("https://www.youtube.com/watch?v=1", true));
        assert!(is_safe_webview_nav("about:blank", true));
        assert!(is_safe_webview_nav("chrome-extension://abcdef/popup.html", true));
        assert!(!is_safe_webview_nav("file:///C:/Windows/win.ini", true));
        assert!(!is_safe_webview_nav("ms-msdt:/id", true));
        assert!(!is_safe_webview_nav("search-ms:query=pass", false));
        assert!(!is_safe_webview_nav("http://169.254.169.254/latest/meta-data/", false));
        assert!(!is_safe_webview_nav("http://0x7f000001/", true));
        assert!(!is_safe_webview_nav("data:text/html,<script>alert(1)</script>", true));

        assert!(is_trusted_extension_origin(
            "https://chromewebstore.google.com/detail/foo/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        ));
        assert!(!is_trusted_extension_origin("https://evil.example/store"));
    }
}
