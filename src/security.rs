//! Security boundary — core principle: **deny by default**.
//! Zero external crates, no regex: every check uses explicit Rust std validation.
//! Opens only user-requested HTTP/HTTPS targets or allowlisted `lumen://` pages,
//! rejecting unsafe schemes, homograph phishing domains, and private/loopback SSRF addresses.

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Blank,
    Internal(String),
    Web(String),
}

const ALLOWED_INTERNAL: [&str; 10] = [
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
                let oct = v6.octets();
                let ipv4_compat = seg[0..6] == [0; 6]
                    && is_private_ipv4_u32(u32::from_be_bytes([oct[12], oct[13], oct[14], oct[15]]));
                let nat64_private = seg[0] == 0x0064
                    && seg[1] == 0xff9b
                    && is_private_ipv4_u32(u32::from_be_bytes([oct[12], oct[13], oct[14], oct[15]]));
                v6.is_loopback()
                    || v6.is_unspecified()
                    || (seg[0] & 0xfe00) == 0xfc00
                    || (seg[0] & 0xffc0) == 0xfe80
                    || v6.to_ipv4_mapped().is_some_and(|m| is_private_ipv4_u32(u32::from(m)))
                    || ipv4_compat
                    || nat64_private
            }
        };
    }
    false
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
    c.is_ascii_alphabetic()
        || matches!(c, '\u{00C0}'..='\u{024F}' | '\u{1E00}'..='\u{1EFF}')
}

#[inline]
fn is_cyrillic_script(c: char) -> bool {
    matches!(c, '\u{0400}'..='\u{052F}' | '\u{2DE0}'..='\u{2DFF}' | '\u{A640}'..='\u{A69F}')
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
fn is_latin_confusable_non_ascii(c: char) -> bool {
    matches!(
        c,
        // Cyrillic lowercase/uppercase lookalikes
        '\u{0430}' | '\u{0410}' // а / А
        | '\u{0435}' | '\u{0415}' // е / Е
        | '\u{043E}' | '\u{041E}' // о / О
        | '\u{0440}' | '\u{0420}' // р / Р
        | '\u{0441}' | '\u{0421}' // с / С
        | '\u{0445}' | '\u{0425}' // х / Х
        | '\u{0443}' | '\u{0423}' // у / У
        | '\u{0456}' | '\u{0406}' // і / І
        | '\u{0458}' | '\u{0408}' // ј / Ј
        | '\u{0455}' | '\u{0405}' // ѕ / Ѕ
        | '\u{04CF}' | '\u{04C0}' // ӏ / Ӏ
        | '\u{043A}' | '\u{041A}' // к / К
        | '\u{043C}' | '\u{041C}' // м / М
        | '\u{0422}' | '\u{0412}' | '\u{041D}' // Т / В / Н
        // Greek lookalikes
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
    )
}

fn is_high_risk_tld(tld: &str) -> bool {
    matches!(
        tld,
        "com" | "net" | "org" | "io" | "app" | "co" | "dev" | "me" | "info" | "biz" | "ai" | "gg"
            | "bank" | "pay" | "login" | "shop" | "cloud" | "xyz" | "online" | "site" | "top"
    )
}

/// Detects IDN / Unicode homograph phishing domains (mixed Latin/Cyrillic/Greek/Armenian scripts,
/// invalid `xn--` punycode, invisible/BiDi spoofing chars, or whole-label confusable spoofing under
/// common generic TLDs such as `xn--80ak6aa92e.com` -> `аррӏе.com`).
pub fn is_suspicious_homograph(host: &str) -> bool {
    let mut h = host.trim().trim_end_matches('.');
    if h.is_empty() {
        return false;
    }
    if has_spoof_chars(h) {
        return true;
    }
    // Strip brackets/port if caller passed authority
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
                None => return true, // malformed punycode label
            }
        } else {
            raw_label
        };

        let (mut latin, mut cyr, mut grk, mut arm) = (false, false, false, false);
        let mut alpha_non_ascii = 0usize;
        let mut confusable_non_ascii = 0usize;
        for c in label.chars() {
            if has_spoof_chars(c.encode_utf8(&mut [0u8; 4])) {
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
        // Mixed confusable scripts within a single DNS label
        if (latin && (cyr || grk || arm)) || (cyr && grk) || (arm && (cyr || grk)) {
            return true;
        }
        // Whole-label Cyrillic/Greek made 100% of Latin lookalikes on a high-risk TLD (e.g. аррӏе.com)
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
    // Match `/auth` only as a full segment so `/author/...` still strips trackers.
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
        if key.eq_ignore_ascii_case("code")
            || key.eq_ignore_ascii_case("state")
            || key.eq_ignore_ascii_case("id_token")
            || key.eq_ignore_ascii_case("access_token")
            || key.eq_ignore_ascii_case("redirect_uri")
            || key.eq_ignore_ascii_case("nonce")
            || key.eq_ignore_ascii_case("challenge")
            || key.eq_ignore_ascii_case("samlrequest")
            || key.eq_ignore_ascii_case("samlresponse")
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
    let (without_frag, frag) = match url.find('#') {
        Some(pos) => (&url[..pos], &url[pos..]),
        None => (url, ""),
    };
    let Some(qpos) = without_frag.find('?') else {
        return url.to_string();
    };
    let base = &without_frag[..qpos];
    let query = &without_frag[qpos + 1..];
    if query.is_empty() || is_auth_or_sensitive_url(base, query) {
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
        if is_tracking_param(key) {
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
    Ok(Target::Web(format!("{scheme}://{host_norm}{path}")))
}

/// Validates Pro WebView2 navigations & popup targets (blocks dangerous protocols, control/BiDi
/// characters, embedded credentials, backslash authority confusion, & SSRF while keeping
/// auth/Turnstile `about:blank`, `blob:`, safe `data:` subframes, and extensions working).
pub fn is_safe_webview_nav(url: &str, is_top_level: bool) -> bool {
    let u = url.trim();
    if u.is_empty()
        || u.chars().any(|c| c.is_control() || matches!(c, '\r' | '\n' | '\t'))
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
        || (ub.len() >= 5 && ub[..5].eq_ignore_ascii_case(b"blob:"))
    {
        return true;
    }
    if ub.len() >= 5 && ub[..5].eq_ignore_ascii_case(b"data:") {
        if !is_top_level {
            return true;
        }
        let low_head = &ub[..ub.len().min(64)];
        return find_bytes_ci(low_head, b"text/html").is_none()
            && find_bytes_ci(low_head, b"xhtml").is_none()
            && find_bytes_ci(low_head, b"svg").is_none();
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
    s.starts_with(b"javascript:") || s.starts_with(b"vbscript:") || s.starts_with(b"data:")
}

/// Appends `tag_inner` to `out` with all `on*=` event handlers, `srcdoc`/`formaction`,
/// and unsafe attribute URIs stripped in place (zero intermediate `String` allocation).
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
            || attr_name.eq_ignore_ascii_case("xlink:href");
        let is_bad_uri =
            is_uri_attr && val_end > val_start && starts_with_unsafe_uri(&tag_inner[val_start..val_end]);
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
    // Check `<tag/onclick=...>` as well as whitespace-separated `on*=` attributes.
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
            || has_ascii_ci(full, b"data");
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
        // Skip HTML comments <!-- ... --> (unclosed comments consume to EOF)
        if bytes[i..].starts_with(b"<!--") {
            if let Some(stop) = raw[i + 4..].find("-->") {
                i += 4 + stop + 3;
                continue;
            } else {
                break;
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
                let body_start = i + end + 1;
                if let Some((_rel_s, rel_e)) = find_close_tag_ci(&bytes[body_start..], name) {
                    i = body_start + rel_e;
                    continue;
                }
                if name.eq_ignore_ascii_case("script")
                    || name.eq_ignore_ascii_case("style")
                    || name.eq_ignore_ascii_case("iframe")
                {
                    break; // Unclosed dangerous block swallows remainder safely
                }
                i = body_start;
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
        assert_eq!(classify("lumen://history"), Ok(Target::Internal("history".into())));
        assert_eq!(classify("lumen://settings"), Ok(Target::Internal("settings".into())));
        assert_eq!(classify("lumen://security"), Ok(Target::Internal("security".into())));
        assert_eq!(classify("lumen://reading"), Ok(Target::Internal("reading".into())));
        assert_eq!(classify("lumen://import"), Ok(Target::Internal("import".into())));
    }

    #[test]
    fn html_sanitization() {
        let h = "<base href=\"https://evil.test/\"><body onload=\"evil()\" onpointerover=\"evil()\"><p>ok</p><style>body{display:none}</style><script>alert(1)</script><iframe srcdoc=\"<p>x</p>\"></iframe><a/onclick=evil() href=\"java\tscript:evil()\">click</a><a href=\"https://example.com\" onclick=\"x()\" formaction=\"http://evil.com\">good</a><!-- unclosed secret";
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
        assert!(!c.contains("unclosed secret"));
        assert!(c.contains("ok"));
        assert!(c.contains("https://example.com"));
        // Slash-separated event handler without whitespace
        let s2 = sanitize_html("<img/onerror=alert(1) src=\"https://example.com/a.png\">");
        assert!(!s2.contains("onerror"));
        assert!(s2.contains("https://example.com/a.png"));
        // Unclosed script swallows remainder
        assert_eq!(sanitize_html("<p>safe</p><script>steal()"), "<p>safe</p>");
        // Closer prefix `</scripture>` must not terminate `<script>` early
        let s3 = sanitize_html("<script>var x='</scripture>';evil()</script><p>after</p>");
        assert!(!s3.contains("evil()"));
        assert!(s3.contains("after"));
    }

    #[test]
    fn advanced_ssrf_and_webview_nav_shield() {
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

        assert!(is_safe_webview_nav("https://challenges.cloudflare.com/cdn-cgi/", false));
        assert!(is_safe_webview_nav("https://www.youtube.com/watch?v=1", true));
        assert!(is_safe_webview_nav("about:blank", true));
        assert!(is_safe_webview_nav("chrome-extension://abcdef/popup.html", true));
        assert!(!is_safe_webview_nav("file:///C:/Windows/win.ini", true));
        assert!(!is_safe_webview_nav("ms-msdt:/id", true));
        assert!(!is_safe_webview_nav("search-ms:query=pass", false));
        assert!(!is_safe_webview_nav("http://169.254.169.254/latest/meta-data/", false));
        assert!(!is_safe_webview_nav("http://0x7f000001/", true));
        assert!(!is_safe_webview_nav("http://[::127.0.0.1]/", true));
        assert!(!is_safe_webview_nav("http://[64:ff9b::127.0.0.1]/", true));
        assert!(!is_safe_webview_nav("https://evil.com\\@127.0.0.1/", true));
        assert!(!is_safe_webview_nav("https://example.com/\r\nInject: 1", true));
        assert!(!is_safe_webview_nav("https://example.com/\tfoo", true));
        assert!(!is_safe_webview_nav("data:text/html,<script>alert(1)</script>", true));
        assert!(!is_safe_webview_nav("data:image/svg+xml,<svg onload=1>", true));

        assert!(is_trusted_extension_origin(
            "https://chromewebstore.google.com/detail/foo/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        ));
        assert!(!is_trusted_extension_origin("https://evil.example/store"));
    }

    #[test]
    fn homograph_detection() {
        assert!(!is_suspicious_homograph("example.com"));
        assert!(!is_suspicious_homograph("en.wikipedia.org"));
        assert!(!is_suspicious_homograph("my--site.com"));
        // Mixed Latin + Cyrillic (e.g. Cyrillic 'а' inside "apple")
        assert!(is_suspicious_homograph("\u{0430}pple.com"));
        // Mixed Latin + Greek
        assert!(is_suspicious_homograph("p\u{03B1}ypal.com"));
        // Famous punycode homograph: xn--80ak6aa92e.com == аррӏе.com (all Cyrillic confusables on .com)
        assert!(is_suspicious_homograph("xn--80ak6aa92e.com"));
        // Invalid punycode label
        assert!(is_suspicious_homograph("xn--!!!.com"));
        // BiDi override char
        assert!(is_suspicious_homograph("bank\u{202E}moc.evil"));
        // Legitimate non-confusable IDN word on country TLD passes (пример.ru)
        assert!(!is_suspicious_homograph("xn--e1afmkfd.ru"));
    }

    #[test]
    fn tracking_param_stripper() {
        assert_eq!(
            strip_tracking_params(
                "https://example.com/article?utm_source=x&utm_medium=social&id=42&fbclid=abc#sec"
            ),
            "https://example.com/article?id=42#sec"
        );
        assert_eq!(
            strip_tracking_params("https://example.com/?gclid=123&msclkid=456&_ga=789"),
            "https://example.com/"
        );
        assert_eq!(
            strip_tracking_params("https://example.com/page?q=rust&page=2"),
            "https://example.com/page?q=rust&page=2"
        );
        // OAuth / login / callback URLs must be preserved verbatim
        let oauth = "https://accounts.example.com/oauth/authorize?code=xyz&state=abc&utm_source=test";
        assert_eq!(strip_tracking_params(oauth), oauth);
        let cb = "https://app.example.com/callback?id_token=tok&fbclid=123";
        assert_eq!(strip_tracking_params(cb), cb);
    }
}
