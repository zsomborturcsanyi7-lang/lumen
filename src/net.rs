//! Networking via Windows WinHTTP:
//! - Shared persistent session (DNS/TLS/HTTP2 connection pooling)
//! - Pre-connect `getaddrinfo` DNS-rebinding SSRF validation (see TOCTOU note below)
//! - Automatic gzip/deflate decompression with pre-read `Content-Type` HTML size cap
//! - Windows-locale `Accept-Language`, strict CRLF header hygiene, GET + POST
//! - Hardened in-memory cookie jar (`Secure`, `__Host-`, `__Secure-`, `Path=`, `Max-Age`/`Expires`, LRU)
//! - Initial-hop & per-redirect SSRF / scheme / HTTPS-downgrade enforcement
//! - Charset decoding (UTF-8 + Windows-1250 / ISO-8859-2 fallback)
//! - Page cache + background hover prefetch + collision-safe downloads with fail-safe MotW

use std::collections::{HashMap, VecDeque};
use std::ffi::{CString, c_char, c_int, c_void};
use std::fs::OpenOptions;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE,
    WINHTTP_DECOMPRESSION_FLAG_DEFLATE, WINHTTP_DECOMPRESSION_FLAG_GZIP, WINHTTP_FLAG_SECURE,
    WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3,
    WINHTTP_OPTION_DECOMPRESSION, WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
    WINHTTP_OPTION_SECURE_PROTOCOLS, WINHTTP_OPTION_URL, WINHTTP_PROTOCOL_FLAG_HTTP2,
    WINHTTP_QUERY_CONTENT_DISPOSITION, WINHTTP_QUERY_CONTENT_TYPE, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_SET_COOKIE, WINHTTP_QUERY_STATUS_CODE,
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryHeaders, WinHttpQueryOption, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

pub const WM_APP_WAKE: u32 = 0x8001;
static UI_HWND: AtomicUsize = AtomicUsize::new(0);
static COOKIE_SEQ: AtomicU64 = AtomicU64::new(1);

const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";

pub fn set_ui_hwnd(hwnd: isize) {
    UI_HWND.store(hwnd as usize, Ordering::Release);
}

#[inline]
pub fn notify_ui() {
    let h = UI_HWND.load(Ordering::Acquire);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(h as *mut c_void, WM_APP_WAKE, 0, 0);
        }
    }
}

struct ConnHandle(*mut c_void);
unsafe impl Send for ConnHandle {}
unsafe impl Sync for ConnHandle {}
impl Drop for ConnHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

const MAX_POOLED_CONNS: usize = 16;
static CONN_POOL: OnceLock<Mutex<VecDeque<(String, u16, Arc<ConnHandle>)>>> = OnceLock::new();

fn conn_pool() -> &'static Mutex<VecDeque<(String, u16, Arc<ConnHandle>)>> {
    CONN_POOL.get_or_init(|| Mutex::new(VecDeque::with_capacity(MAX_POOLED_CONNS)))
}

fn pooled_connect(
    sess: *mut c_void,
    host: &str,
    port: u16,
) -> Result<(Arc<ConnHandle>, bool), String> {
    let key_host = host.to_ascii_lowercase();
    if let Ok(mut pool) = conn_pool().lock() {
        if let Some(pos) = pool
            .iter()
            .position(|(h, p, _)| *h == key_host && *p == port)
        {
            let item = pool.remove(pos).unwrap();
            let handle = item.2.clone();
            pool.push_back(item);
            return Ok((handle, true));
        }
    }
    let server = wide(host);
    let raw = unsafe { WinHttpConnect(sess, server.as_ptr(), port, 0) };
    if raw.is_null() {
        return Err("connection failed".into());
    }
    let handle = Arc::new(ConnHandle(raw));
    if let Ok(mut pool) = conn_pool().lock() {
        if pool.len() >= MAX_POOLED_CONNS {
            pool.pop_front();
        }
        pool.push_back((key_host, port, handle.clone()));
    }
    Ok((handle, false))
}

fn evict_connect(host: &str, port: u16) {
    let key_host = host.to_ascii_lowercase();
    if let Ok(mut pool) = conn_pool().lock() {
        pool.retain(|(h, p, _)| !(*h == key_host && *p == port));
    }
}

#[repr(C)]
struct AddrInfoA {
    ai_flags: c_int,
    ai_family: c_int,
    ai_socktype: c_int,
    ai_protocol: c_int,
    ai_addrlen: usize,
    ai_canonname: *mut c_char,
    ai_addr: *const u8,
    ai_next: *mut AddrInfoA,
}

type FnWSAStartup = unsafe extern "system" fn(u16, *mut u8) -> c_int;
type FnGetAddrInfo = unsafe extern "system" fn(
    *const c_char,
    *const c_char,
    *const AddrInfoA,
    *mut *mut AddrInfoA,
) -> c_int;
type FnFreeAddrInfo = unsafe extern "system" fn(*mut AddrInfoA);

struct Ws2Api {
    getaddrinfo: FnGetAddrInfo,
    freeaddrinfo: FnFreeAddrInfo,
}

fn ws2_api() -> Option<&'static Ws2Api> {
    static API: OnceLock<Option<Ws2Api>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let dll = wide("ws2_32.dll");
        let h = LoadLibraryW(dll.as_ptr());
        if h.is_null() {
            return None;
        }
        let startup_p = GetProcAddress(h, b"WSAStartup\0".as_ptr())?;
        let get_p = GetProcAddress(h, b"getaddrinfo\0".as_ptr())?;
        let free_p = GetProcAddress(h, b"freeaddrinfo\0".as_ptr())?;
        let startup: FnWSAStartup = std::mem::transmute(startup_p);
        let mut wsa_data = [0u8; 512];
        if startup(0x0202, wsa_data.as_mut_ptr()) != 0 {
            return None;
        }
        Some(Ws2Api {
            getaddrinfo: std::mem::transmute(get_p),
            freeaddrinfo: std::mem::transmute(free_p),
        })
    })
    .as_ref()
}

/// Pre-validates DNS resolution of `host` against private/loopback/link-local SSRF ranges.
/// Note: WinHTTP resolves DNS internally inside `WinHttpSendRequest`, so a residual TOCTOU
/// window remains if a hostile authoritative DNS server rotates TTL=0 answers between calls.
fn validate_dns_not_private(host: &str) -> Result<(), String> {
    let bare = host.trim().trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return if crate::security::is_private_ip(ip) {
            Err("BLOCKED: private/loopback IP rejected (SSRF guard)".into())
        } else {
            Ok(())
        };
    }
    let Some(api) = ws2_api() else {
        return Err("DNS validator unavailable".into());
    };
    let c_host = CString::new(bare).map_err(|_| "invalid hostname".to_string())?;
    let hints = AddrInfoA {
        ai_flags: 0,
        ai_family: 0,   // AF_UNSPEC
        ai_socktype: 1, // SOCK_STREAM
        ai_protocol: 0,
        ai_addrlen: 0,
        ai_canonname: std::ptr::null_mut(),
        ai_addr: std::ptr::null(),
        ai_next: std::ptr::null_mut(),
    };
    let mut res: *mut AddrInfoA = std::ptr::null_mut();
    let rc = unsafe { (api.getaddrinfo)(c_host.as_ptr(), std::ptr::null(), &hints, &mut res) };
    if rc != 0 || res.is_null() {
        return Err("DNS resolution failed".into());
    }
    let mut blocked = false;
    let mut cur = res;
    let mut seen = 0usize;
    unsafe {
        while !cur.is_null() && seen < 32 {
            seen += 1;
            let ai = &*cur;
            if !ai.ai_addr.is_null() {
                if ai.ai_family == 2 && ai.ai_addrlen >= 8 {
                    let b = std::slice::from_raw_parts(ai.ai_addr.add(4), 4);
                    let ip = IpAddr::V4(Ipv4Addr::new(b[0], b[1], b[2], b[3]));
                    if crate::security::is_private_ip(ip) {
                        blocked = true;
                        break;
                    }
                } else if ai.ai_family == 23 && ai.ai_addrlen >= 24 {
                    let b = std::slice::from_raw_parts(ai.ai_addr.add(8), 16);
                    let mut oct = [0u8; 16];
                    oct.copy_from_slice(b);
                    let ip = IpAddr::V6(Ipv6Addr::from(oct));
                    if crate::security::is_private_ip(ip) {
                        blocked = true;
                        break;
                    }
                }
            }
            cur = ai.ai_next;
        }
        (api.freeaddrinfo)(res);
    }
    if blocked {
        return Err("BLOCKED: hostname resolves to private/loopback network (DNS rebinding guard)".into());
    }
    Ok(())
}

const MAX_HTML_BYTES: usize = 2 * 1024 * 1024;
const MAX_IMG_BYTES: usize = 1536 * 1024;
const MAX_DOWNLOAD_BYTES: usize = 25 * 1024 * 1024;
const MAX_COOKIE_HEADER_BYTES: usize = 8192;
const MAX_COOKIE_SCOPES: usize = 128;
const MAX_COOKIES_PER_SCOPE: usize = 32;

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/135.0.0.0 Safari/537.36";

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[inline]
fn has_header_ctl(s: &str) -> bool {
    s.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
}

#[inline]
fn sanitize_header_line(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '\r' | '\n' | '\0'))
        .collect()
}

fn format_accept_language(raw_locale: &str) -> String {
    let clean: String = raw_locale
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(24)
        .collect();
    if clean.is_empty() || clean.eq_ignore_ascii_case("en-US") {
        return "en-US,en;q=0.9".to_string();
    }
    let short = clean.split('-').next().unwrap_or(&clean);
    if short.eq_ignore_ascii_case("en") {
        return format!("{clean},en;q=0.9");
    }
    if short.eq_ignore_ascii_case(&clean) {
        format!("{clean},en-US;q=0.8,en;q=0.7")
    } else {
        format!("{clean},{short};q=0.9,en-US;q=0.8,en;q=0.7")
    }
}

fn accept_language_header() -> &'static str {
    static LANG: OnceLock<String> = OnceLock::new();
    LANG.get_or_init(|| {
        type FnGetUserDefaultLocaleName = unsafe extern "system" fn(*mut u16, i32) -> i32;
        unsafe {
            let dll = wide("kernel32.dll");
            let h = GetModuleHandleW(dll.as_ptr());
            if !h.is_null() {
                if let Some(p) = GetProcAddress(h, b"GetUserDefaultLocaleName\0".as_ptr()) {
                    let f: FnGetUserDefaultLocaleName = std::mem::transmute(p);
                    let mut buf = [0u16; 85];
                    let n = f(buf.as_mut_ptr(), buf.len() as i32);
                    if n > 1 {
                        let raw = String::from_utf16_lossy(&buf[..(n as usize - 1)]);
                        return format_accept_language(&raw);
                    }
                }
            }
        }
        "en-US,en;q=0.9".to_string()
    })
    .as_str()
}

fn escape_html_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Parts {
    secure: bool,
    host: String,
    port: u16,
    path: String,
}

fn parse(url: &str) -> Option<Parts> {
    let (secure, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else if url.len() >= 8 && url.as_bytes()[..8].eq_ignore_ascii_case(b"https://") {
        (true, &url[8..])
    } else if url.len() >= 7 && url.as_bytes()[..7].eq_ignore_ascii_case(b"http://") {
        (false, &url[7..])
    } else {
        return None;
    };
    let end = rest
        .find(|c| c == '/' || c == '?' || c == '#')
        .unwrap_or(rest.len());
    let authority = &rest[..end];
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let raw_path = if end < rest.len() { &rest[end..] } else { "/" };
    let path = match raw_path.find('#') {
        Some(h) => {
            let p = &raw_path[..h];
            if p.is_empty() { "/" } else { p }
        }
        None => raw_path,
    }
    .to_string();

    let default_port = if secure { 443 } else { 80 };
    let (host, port) = if let Some(after_open) = authority.strip_prefix('[') {
        let close_idx = after_open.find(']')?;
        let ipv6 = &after_open[..close_idx];
        if ipv6.is_empty() {
            return None;
        }
        let tail = &after_open[close_idx + 1..];
        let port = if tail.is_empty() {
            default_port
        } else if let Some(p_str) = tail.strip_prefix(':') {
            p_str.parse::<u16>().ok()?
        } else {
            return None;
        };
        (format!("[{ipv6}]"), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        (h.to_string(), p.parse().ok()?)
    } else {
        (authority.to_string(), default_port)
    };
    if host.is_empty() {
        return None;
    }
    Some(Parts {
        secure,
        host,
        port,
        path,
    })
}

/// Resolves a relative link against a base URL.
pub fn resolve(base: &str, href: &str) -> String {
    let href = href.trim();
    if href.starts_with("http://") || href.starts_with("https://") {
        return href.to_string();
    }
    let Some(b) = parse(base) else {
        return href.to_string();
    };
    let scheme = if b.secure { "https" } else { "http" };
    let default_port = if b.secure { 443 } else { 80 };
    let host_port = if b.port == default_port {
        b.host.clone()
    } else {
        format!("{}:{}", b.host, b.port)
    };
    if let Some(rest) = href.strip_prefix("//") {
        return format!("{scheme}://{rest}");
    }
    if href.starts_with('/') {
        return format!("{scheme}://{host_port}{href}");
    }
    if href.starts_with('?') {
        let base_no_q = b.path.split('?').next().unwrap_or("/");
        return format!("{scheme}://{host_port}{base_no_q}{href}");
    }
    let base_no_q = b.path.split('?').next().unwrap_or("/");
    let dir = match base_no_q.rfind('/') {
        Some(i) => &base_no_q[..=i],
        None => "/",
    };
    format!("{scheme}://{host_port}{dir}{href}")
}

/// Percent-encodes form and query parameters without `format!` allocations.
pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => {
                out.push('%');
                out.push(HEX_UPPER[(b >> 4) as usize] as char);
                out.push(HEX_UPPER[(b & 0x0f) as usize] as char);
            }
        }
    }
    out
}

/// Shared process-lifetime WinHTTP session (DNS/TLS/keep-alive pool).
static SESSION: OnceLock<usize> = OnceLock::new();

fn session() -> Result<*mut c_void, String> {
    let raw = *SESSION.get_or_init(|| unsafe {
        let agent = wide(USER_AGENT);
        let h = WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        );
        if !h.is_null() {
            let decomp: u32 = WINHTTP_DECOMPRESSION_FLAG_GZIP | WINHTTP_DECOMPRESSION_FLAG_DEFLATE;
            let _ = WinHttpSetOption(
                h,
                WINHTTP_OPTION_DECOMPRESSION,
                &decomp as *const _ as *const c_void,
                4,
            );
            let proto: u32 = WINHTTP_PROTOCOL_FLAG_HTTP2;
            let _ = WinHttpSetOption(
                h,
                WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL,
                &proto as *const _ as *const c_void,
                4,
            );
            let tls: u32 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
            let _ = WinHttpSetOption(
                h,
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                &tls as *const _ as *const c_void,
                4,
            );
            let _ = WinHttpSetTimeouts(h, 5000, 8000, 10000, 15000);
        }
        h as usize
    });
    if raw == 0 {
        Err("WinHttpOpen failed".into())
    } else {
        Ok(raw as *mut c_void)
    }
}

#[derive(Clone, Debug)]
struct CookieEntry {
    name: String,
    value: String,
    path: String,
    secure: bool,
    domain_wide: bool,
    expires: Option<i64>,
    last_used: u64,
}

static COOKIES: OnceLock<Mutex<HashMap<String, Vec<CookieEntry>>>> = OnceLock::new();

fn cookie_jar() -> &'static Mutex<HashMap<String, Vec<CookieEntry>>> {
    COOKIES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn next_cookie_seq() -> u64 {
    COOKIE_SEQ.fetch_add(1, Ordering::Relaxed)
}

/// Howard Hinnant civil-to-days conversion for HTTP-date `Expires` parsing.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn month_num(m: &str) -> Option<i64> {
    if m.len() < 3 {
        return None;
    }
    let p = &m[..3];
    if p.eq_ignore_ascii_case("jan") {
        Some(1)
    } else if p.eq_ignore_ascii_case("feb") {
        Some(2)
    } else if p.eq_ignore_ascii_case("mar") {
        Some(3)
    } else if p.eq_ignore_ascii_case("apr") {
        Some(4)
    } else if p.eq_ignore_ascii_case("may") {
        Some(5)
    } else if p.eq_ignore_ascii_case("jun") {
        Some(6)
    } else if p.eq_ignore_ascii_case("jul") {
        Some(7)
    } else if p.eq_ignore_ascii_case("aug") {
        Some(8)
    } else if p.eq_ignore_ascii_case("sep") {
        Some(9)
    } else if p.eq_ignore_ascii_case("oct") {
        Some(10)
    } else if p.eq_ignore_ascii_case("nov") {
        Some(11)
    } else if p.eq_ignore_ascii_case("dec") {
        Some(12)
    } else {
        None
    }
}

/// Parses IMF-fixdate / RFC 850 cookies `Expires=` timestamps into Unix epoch seconds.
fn parse_http_date_epoch(val: &str) -> Option<i64> {
    let cleaned = val.trim();
    let rest = match cleaned.split_once(',') {
        Some((_, r)) => r.trim(),
        None => cleaned,
    };
    let tokens: Vec<&str> = rest
        .split(|c: char| c.is_ascii_whitespace() || c == '-')
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.len() < 4 {
        return None;
    }
    let day = tokens[0].parse::<i64>().ok()?;
    let mon = month_num(tokens[1])?;
    let mut year = tokens[2].parse::<i64>().ok()?;
    if year < 100 {
        year += if year >= 70 { 1900 } else { 2000 };
    }
    if !(1..=31).contains(&day) || !(1970..=9999).contains(&year) {
        return None;
    }
    let mut hms = tokens[3].split(':');
    let hh = hms.next()?.parse::<i64>().ok()?;
    let mm = hms.next()?.parse::<i64>().ok()?;
    let ss = hms.next()?.parse::<i64>().ok()?;
    if hh > 23 || mm > 59 || ss > 59 {
        return None;
    }
    let days = days_from_civil(year, mon, day);
    Some(days * 86_400 + hh * 3600 + mm * 60 + ss)
}

fn default_cookie_path(req_path: &str) -> String {
    let no_q = req_path.split(['?', '#']).next().unwrap_or("/");
    if !no_q.starts_with('/') {
        return "/".to_string();
    }
    match no_q.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(idx) => no_q[..idx].to_string(),
    }
}

fn path_matches(req_path: &str, cookie_path: &str) -> bool {
    let rp = req_path.split(['?', '#']).next().unwrap_or("/");
    if cookie_path.is_empty() || cookie_path == "/" {
        return true;
    }
    if rp == cookie_path {
        return true;
    }
    if let Some(tail) = rp.strip_prefix(cookie_path) {
        return cookie_path.ends_with('/') || tail.starts_with('/');
    }
    false
}

fn is_public_suffix(dom: &str) -> bool {
    let parts: Vec<&str> = dom.split('.').collect();
    if parts.len() <= 1 {
        return true;
    }
    if parts.len() == 2 {
        return matches!(
            dom,
            "co.uk"
                | "org.uk"
                | "ac.uk"
                | "gov.uk"
                | "com.au"
                | "net.au"
                | "org.au"
                | "co.nz"
                | "com.cn"
                | "co.kr"
                | "com.br"
                | "co.jp"
                | "ne.jp"
                | "or.jp"
                | "co.hu"
                | "github.io"
                | "vercel.app"
                | "netlify.app"
                | "pages.dev"
                | "herokuapp.com"
                | "appspot.com"
                | "onrender.com"
                | "workers.dev"
                | "blogspot.com"
                | "azurewebsites.net"
                | "cloudfront.net"
                | "firebaseapp.com"
                | "web.app"
                | "fly.dev"
                | "railway.app"
        );
    }
    if parts.len() == 3 && dom == "s3.amazonaws.com" {
        return true;
    }
    false
}

fn host_matches_domain(host: &str, domain: &str) -> bool {
    if host == domain {
        return true;
    }
    host.len() > domain.len()
        && host.as_bytes()[host.len() - domain.len() - 1] == b'.'
        && &host[host.len() - domain.len()..] == domain
}

fn is_valid_cookie_name(k: &str) -> bool {
    !k.is_empty()
        && k.len() <= 128
        && !k
            .bytes()
            .any(|b| b <= 0x20 || b >= 0x7f || matches!(b, b';' | b'=' | b','))
}

fn prune_expired_jar(jar: &mut HashMap<String, Vec<CookieEntry>>, now: i64) {
    jar.retain(|_, list| {
        list.retain(|e| e.expires.is_none_or(|exp| exp > now));
        !list.is_empty()
    });
}

fn store_set_cookie(host: &str, req_path: &str, header_val: &str, is_https: bool) {
    if has_header_ctl(header_val) {
        return;
    }
    let mut parts_iter = header_val.split(';');
    let first = parts_iter.next().unwrap_or("").trim();
    let Some((k, v)) = first.split_once('=') else {
        return;
    };
    let k = k.trim().to_string();
    let v = v.trim().to_string();
    if !is_valid_cookie_name(&k) || v.len() > 2048 || has_header_ctl(&v) || v.contains(';') {
        return;
    }
    let host_low = host.trim_end_matches('.').to_ascii_lowercase();
    if host_low.is_empty() {
        return;
    }

    let now = now_unix_secs();
    let mut attr_secure = false;
    let mut attr_domain: Option<String> = None;
    let mut attr_path = default_cookie_path(req_path);
    let mut attr_expires: Option<i64> = None;
    let mut has_max_age = false;
    let mut expired = false;
    for attr in parts_iter {
        let a = attr.trim();
        if a.eq_ignore_ascii_case("secure") {
            attr_secure = true;
        } else if let Some((ak, av)) = a.split_once('=') {
            let key = ak.trim();
            let val = av.trim();
            if key.eq_ignore_ascii_case("domain") {
                let d = val
                    .trim_start_matches('.')
                    .trim_end_matches('.')
                    .to_ascii_lowercase();
                if !d.is_empty() && !is_public_suffix(&d) && host_matches_domain(&host_low, &d) {
                    attr_domain = Some(d);
                }
            } else if key.eq_ignore_ascii_case("path") {
                if val.starts_with('/') && !val.contains(';') && val.len() <= 256 {
                    attr_path = val.to_string();
                }
            } else if key.eq_ignore_ascii_case("max-age") {
                if let Ok(secs) = val.parse::<i64>() {
                    has_max_age = true;
                    if secs <= 0 {
                        expired = true;
                    } else {
                        attr_expires = Some(now.saturating_add(secs));
                    }
                }
            } else if key.eq_ignore_ascii_case("expires") && !has_max_age {
                if let Some(ts) = parse_http_date_epoch(val) {
                    if ts <= now {
                        expired = true;
                    } else {
                        attr_expires = Some(ts);
                    }
                }
            }
        }
    }

    if k.starts_with("__Secure-") && !(is_https && attr_secure) {
        return;
    }
    if k.starts_with("__Host-")
        && !(is_https && attr_secure && attr_domain.is_none() && attr_path == "/")
    {
        return;
    }

    let domain_wide = attr_domain.is_some();
    let scope = attr_domain.unwrap_or(host_low);
    let seq = next_cookie_seq();
    if let Ok(mut jar) = cookie_jar().lock() {
        prune_expired_jar(&mut jar, now);
        if expired {
            if let Some(list) = jar.get_mut(&scope) {
                list.retain(|e| {
                    !(e.name == k && e.domain_wide == domain_wide && e.path == attr_path)
                });
                if list.is_empty() {
                    jar.remove(&scope);
                }
            }
            return;
        }
        if jar.len() >= MAX_COOKIE_SCOPES && !jar.contains_key(&scope) {
            if let Some(lru_key) = jar
                .iter()
                .min_by_key(|(_, list)| list.iter().map(|c| c.last_used).max().unwrap_or(0))
                .map(|(sk, _)| sk.clone())
            {
                jar.remove(&lru_key);
            }
        }
        let list = jar.entry(scope).or_default();
        if let Some(existing) = list
            .iter_mut()
            .find(|e| e.name == k && e.domain_wide == domain_wide && e.path == attr_path)
        {
            existing.value = v;
            existing.secure = attr_secure;
            existing.expires = attr_expires;
            existing.last_used = seq;
        } else {
            if list.len() >= MAX_COOKIES_PER_SCOPE {
                if let Some((lru_idx, _)) = list
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, c)| c.last_used)
                {
                    list.swap_remove(lru_idx);
                }
            }
            list.push(CookieEntry {
                name: k,
                value: v,
                path: attr_path,
                secure: attr_secure,
                domain_wide,
                expires: attr_expires,
                last_used: seq,
            });
        }
    }
}

fn cookie_header_for(host: &str, req_path: &str, is_https: bool) -> Option<String> {
    let host_low = host.trim_end_matches('.').to_ascii_lowercase();
    let now = now_unix_secs();
    let seq = next_cookie_seq();
    let mut jar = cookie_jar().lock().ok()?;
    let mut out = String::new();
    let mut seen_names: Vec<String> = Vec::new();
    let mut push_list = |list: &mut Vec<CookieEntry>, domain_only: bool| {
        list.retain(|c| c.expires.is_none_or(|exp| exp > now));
        for c in list.iter_mut() {
            if domain_only && !c.domain_wide {
                continue;
            }
            if (c.secure && !is_https)
                || !path_matches(req_path, &c.path)
                || has_header_ctl(&c.name)
                || has_header_ctl(&c.value)
            {
                continue;
            }
            if seen_names.iter().any(|n| n == &c.name) {
                continue;
            }
            let extra = c.name.len() + 1 + c.value.len() + if out.is_empty() { 0 } else { 2 };
            if out.len() + extra > MAX_COOKIE_HEADER_BYTES {
                continue;
            }
            if !out.is_empty() {
                out.push_str("; ");
            }
            out.push_str(&c.name);
            out.push('=');
            out.push_str(&c.value);
            c.last_used = seq;
            seen_names.push(c.name.clone());
        }
    };

    if let Some(list) = jar.get_mut(&host_low) {
        push_list(list, false);
        if list.is_empty() {
            jar.remove(&host_low);
        }
    }
    let mut tail: &str = &host_low;
    let mut parent_scopes = Vec::new();
    while let Some(dot) = tail.find('.') {
        tail = &tail[dot + 1..];
        if !tail.contains('.') {
            break;
        }
        parent_scopes.push(tail.to_string());
    }
    for scope in parent_scopes {
        if let Some(list) = jar.get_mut(&scope) {
            push_list(list, true);
            if list.is_empty() {
                jar.remove(&scope);
            }
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

pub fn clear_cookies() {
    if let Ok(mut jar) = cookie_jar().lock() {
        jar.clear();
        jar.shrink_to_fit();
    }
}

unsafe fn close(h: *mut c_void) {
    if !h.is_null() {
        unsafe { WinHttpCloseHandle(h) };
    }
}

unsafe fn query_header_string(req: *mut c_void, level: u32, index: &mut u32) -> Option<String> {
    let mut len: u32 = 0;
    unsafe {
        WinHttpQueryHeaders(
            req,
            level,
            std::ptr::null(),
            std::ptr::null_mut(),
            &mut len,
            index,
        );
    }
    if len == 0 || len > 16384 {
        return None;
    }
    let mut buf = vec![0u16; (len as usize / 2) + 2];
    let ok = unsafe {
        WinHttpQueryHeaders(
            req,
            level,
            std::ptr::null(),
            buf.as_mut_ptr() as *mut c_void,
            &mut len,
            index,
        )
    };
    if ok == 0 {
        return None;
    }
    let n = (len as usize / 2).min(buf.len());
    let s = String::from_utf16_lossy(&buf[..n]);
    Some(s.trim_end_matches('\0').to_string())
}

unsafe fn query_final_url(req: *mut c_void, fallback: &str) -> String {
    let mut len: u32 = 0;
    unsafe {
        WinHttpQueryOption(req, WINHTTP_OPTION_URL, std::ptr::null_mut(), &mut len);
    }
    if len == 0 || len > 8192 {
        return fallback.to_string();
    }
    let mut buf = vec![0u16; (len as usize / 2) + 2];
    let ok = unsafe {
        WinHttpQueryOption(
            req,
            WINHTTP_OPTION_URL,
            buf.as_mut_ptr() as *mut c_void,
            &mut len,
        )
    };
    if ok == 0 {
        return fallback.to_string();
    }
    let n = (len as usize / 2).min(buf.len());
    let s = String::from_utf16_lossy(&buf[..n])
        .trim_end_matches('\0')
        .to_string();
    if s.is_empty() {
        fallback.to_string()
    } else {
        s
    }
}

/// Decodes Windows-1250 / ISO-8859-2 bytes for legacy Central European pages when not valid UTF-8.
fn decode_body(raw: &[u8], content_type: &str) -> String {
    let ct_lower = content_type.to_ascii_lowercase();
    let wants_latin2 = ct_lower.contains("1250") || ct_lower.contains("8859-2");
    if !wants_latin2 {
        if let Ok(s) = std::str::from_utf8(raw) {
            return s.to_string();
        }
    }
    let mut out = String::with_capacity(raw.len());
    for &b in raw {
        if b < 0x80 {
            out.push(b as char);
        } else {
            let ch = match b {
                0x80 => '€',
                0x82 => '‚',
                0x84 => '„',
                0x85 => '…',
                0x8A => 'Š',
                0x8B => '‹',
                0x8C => 'Ś',
                0x8D => 'Ť',
                0x8E => 'Ž',
                0x8F => 'Ź',
                0x91 => '‘',
                0x92 => '’',
                0x93 => '“',
                0x94 => '”',
                0x95 => '•',
                0x96 => '–',
                0x97 => '—',
                0x9A => 'š',
                0x9B => '›',
                0x9C => 'ś',
                0x9D => 'ť',
                0x9E => 'ž',
                0x9F => 'ź',
                0xA0 => ' ',
                0xA3 => 'Ł',
                0xA5 => 'Ą',
                0xA9 => '©',
                0xAB => '«',
                0xAE => '®',
                0xAF => 'Ż',
                0xB0 => '°',
                0xB3 => 'ł',
                0xB9 => 'ą',
                0xBB => '»',
                0xBC => 'Ľ',
                0xBE => 'ľ',
                0xBF => 'ż',
                0xC1 => 'Á',
                0xC4 => 'Ä',
                0xC6 => 'Ć',
                0xC8 => 'Č',
                0xC9 => 'É',
                0xCA => 'Ę',
                0xCC => 'Ě',
                0xCD => 'Í',
                0xCF => 'Ď',
                0xD1 => 'Ń',
                0xD2 => 'Ň',
                0xD3 => 'Ó',
                0xD4 => 'Ô',
                0xD5 => 'Ő',
                0xD6 => 'Ö',
                0xD8 => 'Ř',
                0xD9 => 'Ů',
                0xDA => 'Ú',
                0xDB => 'Ű',
                0xDC => 'Ü',
                0xDD => 'Ý',
                0xDF => 'ß',
                0xE1 => 'á',
                0xE4 => 'ä',
                0xE6 => 'ć',
                0xE8 => 'č',
                0xE9 => 'é',
                0xEA => 'ę',
                0xEC => 'ě',
                0xED => 'í',
                0xEF => 'ď',
                0xF1 => 'ń',
                0xF2 => 'ň',
                0xF3 => 'ó',
                0xF4 => 'ô',
                0xF5 => 'ő',
                0xF6 => 'ö',
                0xF8 => 'ř',
                0xF9 => 'ů',
                0xFA => 'ú',
                0xFB => 'ű',
                0xFC => 'ü',
                0xFD => 'ý',
                other => other as char,
            };
            out.push(ch);
        }
    }
    out
}

#[derive(Clone, Debug)]
pub struct PageResponse {
    pub status: u32,
    pub final_url: String,
    pub body: String,
    pub raw_bytes: Vec<u8>,
    pub is_download: bool,
    pub elapsed_ms: u64,
    pub from_cache: bool,
}

fn is_download_content(content_type: &str, disposition: &str) -> bool {
    let disp = disposition.to_ascii_lowercase();
    if disp.contains("attachment") {
        return true;
    }
    let ct = content_type.to_ascii_lowercase();
    if ct.is_empty()
        || ct.contains("text/")
        || ct.contains("html")
        || ct.contains("xml")
        || ct.contains("json")
        || ct.contains("javascript")
    {
        return false;
    }
    if ct.starts_with("image/") {
        return false;
    }
    true
}

fn looks_like_raster_image(data: &[u8]) -> bool {
    if data.len() < 4 {
        return false;
    }
    data.starts_with(b"\x89PNG\r\n\x1a\n")
        || data.starts_with(b"\xFF\xD8\xFF")
        || data.starts_with(b"GIF87a")
        || data.starts_with(b"GIF89a")
        || data.starts_with(b"BM")
        || data.starts_with(b"\x00\x00\x01\x00")
        || (data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP")
}

struct RawAttempt {
    status: u32,
    final_url: String,
    location: Option<String>,
    content_type: String,
    disposition: String,
    data: Vec<u8>,
}

fn fetch_raw_once(
    parts: &Parts,
    url: &str,
    method: &str,
    post_body: Option<&str>,
    accept: &str,
    max_bytes: usize,
    cap_html_bytes: Option<usize>,
    allow_retry_flag: &mut bool,
) -> Result<RawAttempt, String> {
    if has_header_ctl(accept) || has_header_ctl(method) {
        return Err("BLOCKED: invalid control character in HTTP header".into());
    }
    let sess = session()?;
    let (conn, reused) = pooled_connect(sess, &parts.host, parts.port)?;
    *allow_retry_flag = reused;
    unsafe {
        let verb = wide(method);
        let obj = wide(&parts.path);
        let version = wide("HTTP/1.1");
        let flags = if parts.secure { WINHTTP_FLAG_SECURE } else { 0 };
        let request = WinHttpOpenRequest(
            conn.0,
            verb.as_ptr(),
            obj.as_ptr(),
            version.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            flags,
        );
        if request.is_null() {
            return Err("failed to create HTTP request".into());
        }

        let never: u32 = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
        let _ = WinHttpSetOption(
            request,
            WINHTTP_OPTION_REDIRECT_POLICY,
            &never as *const _ as *const c_void,
            4,
        );

        let mut hdrs = format!(
            "Accept: {accept}\r\nAccept-Language: {}\r\n",
            accept_language_header()
        );
        if post_body.is_some() {
            hdrs.push_str("Content-Type: application/x-www-form-urlencoded\r\n");
        }
        if let Some(ck) = cookie_header_for(&parts.host, &parts.path, parts.secure) {
            hdrs.push_str(&format!("Cookie: {ck}\r\n"));
        }
        let hdrs_w = wide(&hdrs);
        let _ = WinHttpAddRequestHeaders(
            request,
            hdrs_w.as_ptr(),
            (hdrs_w.len() - 1) as u32,
            WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
        );

        let (body_ptr, body_len) = match post_body {
            Some(b) => (b.as_ptr() as *mut c_void, b.len() as u32),
            None => (std::ptr::null_mut(), 0),
        };
        let ok = WinHttpSendRequest(
            request,
            std::ptr::null(),
            0,
            body_ptr,
            body_len,
            body_len,
            0,
        );
        if ok == 0 {
            close(request);
            return Err("send failed (network error)".into());
        }
        if WinHttpReceiveResponse(request, std::ptr::null_mut()) == 0 {
            close(request);
            return Err("no response from server".into());
        }

        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        let _ = WinHttpQueryHeaders(
            request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut status as *mut _ as *mut c_void,
            &mut status_len,
            std::ptr::null_mut(),
        );

        let mut idx0 = 0u32;
        let content_type =
            query_header_string(request, WINHTTP_QUERY_CONTENT_TYPE, &mut idx0).unwrap_or_default();
        let mut idx_cd = 0u32;
        let disposition =
            query_header_string(request, WINHTTP_QUERY_CONTENT_DISPOSITION, &mut idx_cd)
                .unwrap_or_default();
        let mut idx_loc = 0u32;
        let location = if matches!(status, 301 | 302 | 303 | 307 | 308) {
            query_header_string(request, WINHTTP_QUERY_LOCATION, &mut idx_loc)
        } else {
            None
        };

        let final_url = query_final_url(request, url);
        let cookie_parts = parse(&final_url);
        let cookie_host = cookie_parts
            .as_ref()
            .map(|p| p.host.clone())
            .unwrap_or_else(|| parts.host.clone());
        let cookie_path = cookie_parts
            .as_ref()
            .map(|p| p.path.clone())
            .unwrap_or_else(|| parts.path.clone());
        let cookie_https = cookie_parts
            .as_ref()
            .map(|p| p.secure)
            .unwrap_or(parts.secure);
        let mut ck_idx = 0u32;
        for _ in 0..16 {
            let prev = ck_idx;
            if let Some(c) = query_header_string(request, WINHTTP_QUERY_SET_COOKIE, &mut ck_idx) {
                store_set_cookie(&cookie_host, &cookie_path, &c, cookie_https);
                if ck_idx == prev {
                    break;
                }
            } else {
                break;
            }
        }

        // Apply the tighter HTML cap BEFORE reading response body so gzip bombs cannot spike to 25 MB.
        let effective_max = match cap_html_bytes {
            Some(html_cap) if !is_download_content(&content_type, &disposition) => {
                html_cap.min(max_bytes)
            }
            _ => max_bytes,
        };

        let mut data = Vec::with_capacity(if location.is_some() { 0 } else { 16384 });
        if location.is_none() && effective_max > 0 {
            let mut buf = [0u8; 32768];
            loop {
                let remaining = effective_max.saturating_sub(data.len());
                if remaining == 0 {
                    break;
                }
                let to_read = remaining.min(buf.len()) as u32;
                let mut read: u32 = 0;
                if WinHttpReadData(
                    request,
                    buf.as_mut_ptr() as *mut c_void,
                    to_read,
                    &mut read,
                ) == 0
                    || read == 0
                {
                    break;
                }
                let take = (read as usize).min(remaining);
                data.extend_from_slice(&buf[..take]);
            }
        }
        close(request);
        Ok(RawAttempt {
            status,
            final_url,
            location,
            content_type,
            disposition,
            data,
        })
    }
}

fn validate_web_url(raw: &str, err_msg: &str) -> Result<String, String> {
    match crate::security::classify(raw) {
        Ok(crate::security::Target::Web(u)) => Ok(u),
        _ => Err(err_msg.into()),
    }
}

fn fetch_raw(
    url: &str,
    method: &str,
    post_body: Option<&str>,
    accept: &str,
    max_bytes: usize,
    cap_html_bytes: Option<usize>,
) -> Result<(u32, String, String, String, Vec<u8>), String> {
    let mut cur_url =
        validate_web_url(url, "BLOCKED: unsafe request target (SSRF / scheme guard)")?;
    let mut cur_method = method.to_string();
    let mut cur_body = post_body.map(|s| s.to_string());

    for _hop in 0..=8 {
        let parts = parse(&cur_url).ok_or_else(|| "invalid URL".to_string())?;
        validate_dns_not_private(&parts.host)?;
        let mut reused = false;
        let attempt = match fetch_raw_once(
            &parts,
            &cur_url,
            &cur_method,
            cur_body.as_deref(),
            accept,
            max_bytes,
            cap_html_bytes,
            &mut reused,
        ) {
            Ok(res) => res,
            Err(_) if reused => {
                evict_connect(&parts.host, parts.port);
                validate_dns_not_private(&parts.host)?;
                let mut retry_flag = false;
                fetch_raw_once(
                    &parts,
                    &cur_url,
                    &cur_method,
                    cur_body.as_deref(),
                    accept,
                    max_bytes,
                    cap_html_bytes,
                    &mut retry_flag,
                )?
            }
            Err(err) => return Err(err),
        };

        if let Some(loc) = attempt.location {
            let next_raw = resolve(&cur_url, &loc);
            let next_url = validate_web_url(
                &next_raw,
                "BLOCKED: unsafe redirect target (SSRF / scheme guard)",
            )?;
            let next_parts = parse(&next_url).ok_or_else(|| "invalid redirect URL".to_string())?;
            if parts.secure && !next_parts.secure {
                return Err("BLOCKED: insecure HTTPS-to-HTTP redirect downgrade".into());
            }
            if matches!(attempt.status, 301 | 302 | 303) {
                cur_method = "GET".into();
                cur_body = None;
            }
            cur_url = next_url;
            continue;
        }
        return Ok((
            attempt.status,
            attempt.final_url,
            attempt.content_type,
            attempt.disposition,
            attempt.data,
        ));
    }
    Err("too many HTTP redirects (>8)".into())
}

/// Fetches a page with optional caching (GET) or fresh fetch (reload / POST).
pub fn fetch_page(
    url: &str,
    allow_cache: bool,
    post_body: Option<&str>,
) -> Result<PageResponse, String> {
    let t0 = Instant::now();
    if allow_cache && post_body.is_none() {
        if let Some(hit) = crate::cache::get_page(url) {
            return Ok(PageResponse {
                status: hit.status,
                final_url: hit.final_url,
                body: hit.body,
                raw_bytes: Vec::new(),
                is_download: false,
                elapsed_ms: t0.elapsed().as_millis() as u64,
                from_cache: true,
            });
        }
    }

    let method = if post_body.is_some() { "POST" } else { "GET" };
    let accept =
        "text/html,application/xhtml+xml,application/xml;q=0.9,image/png,image/jpeg,*/*;q=0.8";
    let (status, final_url, content_type, disposition, data) = fetch_raw(
        url,
        method,
        post_body,
        accept,
        MAX_DOWNLOAD_BYTES,
        Some(MAX_HTML_BYTES),
    )?;

    let is_dl = is_download_content(&content_type, &disposition);
    let elapsed_ms = t0.elapsed().as_millis() as u64;

    if is_dl {
        return Ok(PageResponse {
            status,
            final_url,
            body: String::new(),
            raw_bytes: data,
            is_download: true,
            elapsed_ms,
            from_cache: false,
        });
    }

    let slice = if data.len() > MAX_HTML_BYTES {
        &data[..MAX_HTML_BYTES]
    } else {
        &data[..]
    };
    let is_image = content_type.to_ascii_lowercase().starts_with("image/");
    let body = if is_image {
        format!(
            "<html><head><title>Image</title></head><body><img src=\"{}\" alt=\"Image\"></body></html>",
            escape_html_attr(&final_url)
        )
    } else {
        decode_body(slice, &content_type)
    };

    if post_body.is_none() && (200..400).contains(&status) {
        crate::cache::put_page(url.to_string(), final_url.clone(), status, body.clone());
        if final_url != url {
            crate::cache::put_page(final_url.clone(), final_url.clone(), status, body.clone());
        }
    }

    Ok(PageResponse {
        status,
        final_url,
        body,
        raw_bytes: if is_image { data } else { Vec::new() },
        is_download: false,
        elapsed_ms,
        from_cache: false,
    })
}

/// Downloads raw bytes via GET (used for CRX3, XPI, favicons, and binaries).
pub fn fetch_binary(url: &str, max_bytes: usize) -> Result<(u32, String, Vec<u8>), String> {
    let (status, final_url, _ct, _disp, data) =
        fetch_raw(url, "GET", None, "*/*", max_bytes, None)?;
    Ok((status, final_url, data))
}

/// Fetches text/JSON via GET (e.g. Firefox Add-ons API search).
pub fn fetch_text(url: &str, max_bytes: usize) -> Result<(u32, String), String> {
    let (status, _final_url, ct, _disp, data) = fetch_raw(
        url,
        "GET",
        None,
        "application/json,text/plain,*/*;q=0.8",
        max_bytes,
        None,
    )?;
    Ok((status, decode_body(&data, &ct)))
}

/// Downloads image bytes (checking cache, SSRF, MIME, and raster magic bytes prior to GDI+).
pub fn fetch_image_bytes(url: &str) -> Result<Vec<u8>, String> {
    let safe_url = validate_web_url(url, "BLOCKED: unsafe image target (SSRF / scheme guard)")?;
    if let Some(bytes) = crate::cache::get_image(&safe_url) {
        return Ok(bytes);
    }
    let (status, _final, ct, _disp, data) = fetch_raw(
        &safe_url,
        "GET",
        None,
        "image/png,image/jpeg,image/gif,image/bmp,image/webp,*/*;q=0.5",
        MAX_IMG_BYTES,
        None,
    )?;
    if status >= 400 || data.is_empty() {
        return Err(format!("image status {status}"));
    }
    let ct_low = ct.to_ascii_lowercase();
    if ct_low.contains("text/html") || ct_low.contains("javascript") || ct_low.contains("svg") {
        return Err("not a supported raster image".into());
    }
    if !looks_like_raster_image(&data) {
        return Err("image payload failed magic-byte check".into());
    }
    crate::cache::put_image(safe_url, data.clone());
    Ok(data)
}

static PREFETCH_INFLIGHT: AtomicUsize = AtomicUsize::new(0);
static PRECONNECT_SEEN: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();

pub fn prefetch(url: String) {
    let Ok(safe_url) = validate_web_url(&url, "blocked") else {
        return;
    };
    if crate::cache::has_page(&safe_url) {
        return;
    }
    let cur = PREFETCH_INFLIGHT.load(Ordering::Acquire);
    if cur >= 2 {
        return;
    }
    if PREFETCH_INFLIGHT
        .compare_exchange(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    std::thread::spawn(move || {
        let _ = fetch_page(&safe_url, true, None);
        PREFETCH_INFLIGHT.fetch_sub(1, Ordering::Release);
    });
}

/// Pre-warms WinHTTP DNS, TCP, and TLS/HTTP2 sockets for a validated target host.
pub fn preconnect(url: &str) {
    let Ok(safe_url) = validate_web_url(url, "blocked") else {
        return;
    };
    let Some(parts) = parse(&safe_url) else {
        return;
    };
    let key = format!("{}:{}", parts.host.to_ascii_lowercase(), parts.port);
    let seen = PRECONNECT_SEEN.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(mut map) = seen.lock() {
        if let Some(prev) = map.get(&key) {
            if prev.elapsed().as_secs() < 60 {
                return;
            }
        }
        if map.len() > 32 {
            map.clear();
        }
        map.insert(key, Instant::now());
    }
    std::thread::spawn(move || {
        if validate_dns_not_private(&parts.host).is_err() {
            return;
        }
        if let Ok(sess) = session() {
            if let Ok((conn, reused)) = pooled_connect(sess, &parts.host, parts.port) {
                if !reused {
                    unsafe {
                        let verb = wide("HEAD");
                        let root = wide("/");
                        let ver = wide("HTTP/1.1");
                        let flags = if parts.secure { WINHTTP_FLAG_SECURE } else { 0 };
                        let req = WinHttpOpenRequest(
                            conn.0,
                            verb.as_ptr(),
                            root.as_ptr(),
                            ver.as_ptr(),
                            std::ptr::null(),
                            std::ptr::null(),
                            flags,
                        );
                        if !req.is_null() {
                            let never: u32 = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
                            let _ = WinHttpSetOption(
                                req,
                                WINHTTP_OPTION_REDIRECT_POLICY,
                                &never as *const _ as *const c_void,
                                4,
                            );
                            let _ = WinHttpSendRequest(
                                req,
                                std::ptr::null(),
                                0,
                                std::ptr::null_mut(),
                                0,
                                0,
                                0,
                            );
                            let _ = WinHttpReceiveResponse(req, std::ptr::null_mut());
                            close(req);
                        }
                    }
                }
            }
        }
    });
}

fn build_motw_payload(url: &str) -> String {
    let safe_url = sanitize_header_line(url);
    format!("[ZoneTransfer]\r\nZoneId=3\r\nHostUrl={safe_url}\r\n")
}

/// Safely saves a downloaded file into `Downloads` using `security::sanitize_download_filename`,
/// collision-safe `create_new`, and fail-safe Windows Mark-of-the-Web (`:Zone.Identifier` ZoneId=3).
/// If tagging MotW fails, the untagged file is removed immediately and an `Err` is returned.
pub fn save_download_named(
    url: &str,
    suggested_name: Option<&str>,
    bytes: &[u8],
) -> Result<(String, PathBuf), String> {
    let dir = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::json::app_dir())
        .join("Downloads");
    let _ = std::fs::create_dir_all(&dir);
    let raw_name = suggested_name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            url.split(['?', '#'])
                .next()
                .unwrap_or(url)
                .rsplit('/')
                .next()
                .unwrap_or("download.bin")
        });
    let filename = crate::security::sanitize_download_filename(raw_name);

    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut chosen_path = dir.join(&filename);
    let mut file = None;
    for attempt in 0..32u32 {
        let candidate = if attempt == 0 {
            dir.join(&filename)
        } else if attempt == 1 {
            dir.join(format!("{ts}_{filename}"))
        } else {
            dir.join(format!("{ts}_{attempt}_{filename}"))
        };
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => {
                chosen_path = candidate;
                file = Some(f);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("save error: {e}")),
        }
    }
    let mut file =
        file.ok_or_else(|| "save error: could not allocate unique filename".to_string())?;
    if let Err(e) = file.write_all(bytes) {
        drop(file);
        let _ = std::fs::remove_file(&chosen_path);
        return Err(format!("save error: {e}"));
    }
    drop(file);

    let motw_path = format!("{}:Zone.Identifier", chosen_path.to_string_lossy());
    if let Err(e) = std::fs::write(&motw_path, build_motw_payload(url)) {
        let _ = std::fs::remove_file(&chosen_path);
        return Err(format!(
            "Mark-of-the-Web security tag failed ({e}); download removed for safety"
        ));
    }
    let shown = chosen_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or(filename);
    Ok((shown, chosen_path))
}

/// Safely saves a downloaded file using its URL basename and attaches Mark-of-the-Web (`ZoneId=3`).
pub fn save_download(url: &str, bytes: &[u8]) -> Result<(String, PathBuf), String> {
    save_download_named(url, None, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_resolve_encode_and_ipv6_parse() {
        assert_eq!(
            resolve("https://example.com/a/b", "/c"),
            "https://example.com/c"
        );
        assert_eq!(
            resolve("https://example.com/a/b", "d.html"),
            "https://example.com/a/d.html"
        );
        assert_eq!(
            resolve("https://example.com/a/b", "//cdn.example.org/x.png"),
            "https://cdn.example.org/x.png"
        );
        assert_eq!(url_encode("rust browser!"), "rust+browser%21");

        let v6 = parse("https://[::1]:8443/path#frag").unwrap();
        assert!(v6.secure);
        assert_eq!(v6.host, "[::1]");
        assert_eq!(v6.port, 8443);
        assert_eq!(v6.path, "/path");
        assert!(parse("https://user:pass@example.com/").is_none());
    }

    #[test]
    fn windows1250_decoding() {
        let bytes = [0xE1, b'r', b'v', 0xED, b'z', b't', 0xFB, b'r', 0xF5];
        assert_eq!(
            decode_body(&bytes, "text/html; charset=windows-1250"),
            "árvíztűrő"
        );
    }

    #[test]
    fn cookie_jar_path_expires_and_security() {
        clear_cookies();
        store_set_cookie("www.example.com", "/app/page", "sid=abc123; Path=/app; HttpOnly", true);
        store_set_cookie("example.com", "/", "lang=en; Domain=example.com; Path=/", true);
        store_set_cookie("www.example.com", "/", "lang=hu; Path=/", true);
        store_set_cookie("www.example.com", "/", "sec=tok; Secure; Path=/", true);
        store_set_cookie("www.example.com", "/", "old=1; Expires=Thu, 01 Jan 1970 00:00:00 GMT", true);
        store_set_cookie("a.co.uk", "/", "leak=bad; Domain=co.uk", true);
        store_set_cookie("plainhttp.invalid", "/", "__Host-p=1; Secure; Path=/", false);
        store_set_cookie("www.example.com", "/", "bad=1\nX-Evil: yes", true);

        let hdr_app = cookie_header_for("www.example.com", "/app/sub", true).unwrap();
        assert!(hdr_app.contains("sid=abc123"));
        assert!(hdr_app.contains("lang=hu"));
        assert!(!hdr_app.contains("lang=en"));
        assert!(!hdr_app.contains("old=1"));
        assert!(hdr_app.contains("sec=tok"));
        assert!(!hdr_app.contains("X-Evil"));

        // Path scoping: `/other` must not receive `Path=/app` cookie
        let hdr_other = cookie_header_for("www.example.com", "/other", true).unwrap();
        assert!(!hdr_other.contains("sid=abc123"));
        assert!(hdr_other.contains("lang=hu"));

        let hdr_http = cookie_header_for("www.example.com", "/app", false).unwrap();
        assert!(!hdr_http.contains("sec=tok"));

        store_set_cookie("www.example.com", "/app", "sid=; Path=/app; Max-Age=0", true);
        assert!(
            !cookie_header_for("www.example.com", "/app/sub", true)
                .unwrap()
                .contains("sid=")
        );
        assert!(cookie_header_for("b.co.uk", "/", true).is_none());
        assert!(cookie_header_for("plainhttp.invalid", "/", true).is_none());
        assert_eq!(parse_http_date_epoch("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
    }

    #[test]
    fn initial_hop_ssrf_dns_guard_and_image_magic() {
        assert!(fetch_image_bytes("http://127.0.0.1/a.png").is_err());
        assert!(fetch_binary("http://169.254.169.254/latest/meta-data/", 1024).is_err());
        assert!(fetch_text("http://0x7f000001/", 1024).is_err());
        assert!(fetch_raw("file:///C:/Windows/win.ini", "GET", None, "*/*", 1024, None).is_err());
        assert!(validate_dns_not_private("127.0.0.1").is_err());
        assert!(validate_dns_not_private("localhost").is_err());
        assert!(looks_like_raster_image(b"\x89PNG\r\n\x1a\n0000"));
        assert!(!looks_like_raster_image(b"<html>not an image</html>"));

        let motw = build_motw_payload("https://example.com/a\r\nZoneId=0");
        assert_eq!(
            motw,
            "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://example.com/aZoneId=0\r\n"
        );
    }
}
