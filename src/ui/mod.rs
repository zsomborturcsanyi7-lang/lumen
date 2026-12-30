//! Lumen GDI/Win32 user interface modules:
//! - `icons.rs`: vector GDI icon library and animated spinner (zero emoji)
//! - `hit.rs`: hit testing, context menu, and omnibox data structures
//! - `chrome.rs`: top tab strip, address bar, bookmarks bar, and custom window controls
//! - `popups.rs`: floating panels (menu, profile, extensions, bookmark overflow, etc.)
//! - `page.rs`: Lite document layout, New Tab page, search results, and scrollbar

pub mod anim;
pub mod chrome;
pub mod gfx;
pub mod hit;
pub mod icons;
pub mod page;
pub mod popups;
pub mod wizard;

use std::ffi::c_void;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{HWND, RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, FillRect, GetDC, GetDeviceCaps,
    GetTextExtentPoint32W, HGDIOBJ, LineTo, MoveToEx, ReleaseDC, RoundRect, SelectObject,
    SetBkMode, SetBrushOrgEx, SetStretchBltMode, SetTextColor, StretchBlt, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, DT_CALCRECT, DT_CENTER, DT_END_ELLIPSIS, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, HALFTONE, HBITMAP, HDC, HFONT, PS_SOLID, SRCCOPY,
    TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, GetClientRect, HICON, ICONINFO};

use crate::app::state::State;
use crate::html::ControlKind;
use crate::image::DecodedImage;
use crate::theme::{Theme, rgb};

pub const CLASS: &[u16] = &[
    'L' as u16, 'u' as u16, 'm' as u16, 'e' as u16, 'n' as u16, 'B' as u16, 'r' as u16,
    'o' as u16, 'w' as u16, 's' as u16, 'e' as u16, 'r' as u16, 0,
];
pub const TITLE: &[u16] = &['L' as u16, 'u' as u16, 'm' as u16, 'e' as u16, 'n' as u16, 0];

pub const PAD: i32 = 8;
pub const TAB_W_DEFAULT: i32 = 186;
pub const MAX_TABS: usize = 12;
pub const LINE_H: i32 = 21;
pub const SCROLLBAR_W: i32 = 10;
pub const DOC_TOP_PAD: i32 = 22;
pub const PAGE_TOP_PAD: i32 = DOC_TOP_PAD;
pub const TIMER_ID: usize = 1;

pub const VERTICALS: [&str; 6] = ["All", "Images", "Videos", "News", "Maps", "More"];

pub const SPEED_DIAL: [(&str, &str, &str, bool); 8] = [
    ("YouTube", "Video · 4K", "https://www.youtube.com/", true),
    ("Spotify", "Music · DRM", "https://open.spotify.com/", true),
    ("Twitch", "Live Streams", "https://www.twitch.tv/", true),
    ("Google", "Search · Account", "https://www.google.com/", true),
    ("GitHub", "Developers", "https://github.com/", true),
    ("DuckDuckGo", "Lite Search", "https://lite.duckduckgo.com/lite/", false),
    ("Wikipedia", "Encyclopedia", "https://en.wikipedia.org/wiki/Main_Page", false),
    ("Import", "Chrome / Edge", "lumen://import", false),
];

pub fn sc(v: i32, dpi: i32) -> i32 {
    (v * dpi + 48) / 96
}

/// Golden ratio (`phi = 1.618034`) scaling so icons harmonize cleanly inside containers.
pub fn golden(container_px: i32) -> i32 {
    ((container_px as f32) / 1.618_034).round().max(8.0) as i32
}

pub fn tab_h_for(dpi: i32, compact: bool) -> i32 {
    sc(if compact { 30 } else { 36 }, dpi)
}
pub fn tab_h(dpi: i32) -> i32 {
    tab_h_for(dpi, false)
}
pub fn bar_h(dpi: i32) -> i32 {
    sc(44, dpi)
}
pub fn book_h(dpi: i32) -> i32 {
    sc(28, dpi)
}
pub fn top_h_for(dpi: i32, compact: bool) -> i32 {
    tab_h_for(dpi, compact) + bar_h(dpi) + book_h(dpi)
}
pub fn top_h(dpi: i32) -> i32 {
    tab_h(dpi) + bar_h(dpi) + book_h(dpi)
}

/// Persistent offscreen 32-bpp DIB framebuffer reused across frames (`0` per-frame allocs).
pub struct Backbuffer {
    pub hdc: HDC,
    pub hbmp: HBITMAP,
    pub old_bmp: HGDIOBJ,
    pub bits: *mut u32,
    pub w: i32,
    pub h: i32,
}

impl Backbuffer {
    pub unsafe fn new(screen_dc: HDC, w: i32, h: i32) -> Option<Self> {
        if w <= 0 || h <= 0 {
            return None;
        }
        let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..unsafe { std::mem::zeroed() }
        };
        let mut raw_bits: *mut c_void = std::ptr::null_mut();
        unsafe {
            let mem_dc = CreateCompatibleDC(screen_dc);
            if mem_dc.is_null() {
                return None;
            }
            let hbmp = CreateDIBSection(
                screen_dc,
                &bmi,
                DIB_RGB_COLORS,
                &mut raw_bits,
                std::ptr::null_mut(),
                0,
            );
            if hbmp.is_null() || raw_bits.is_null() {
                DeleteDC(mem_dc);
                if !hbmp.is_null() {
                    DeleteObject(hbmp as *mut c_void);
                }
                return None;
            }
            let old_bmp = SelectObject(mem_dc, hbmp as *mut c_void);
            Some(Self {
                hdc: mem_dc,
                hbmp,
                old_bmp,
                bits: raw_bits as *mut u32,
                w,
                h,
            })
        }
    }

    /// Shrinks the persistent DIB if the viewport is significantly smaller than the allocated buffer.
    pub fn shrink_if_idle(&mut self, w: i32, h: i32) -> bool {
        if w < 1 || h < 1 {
            return false;
        }
        let cur_px = (self.w as i64) * (self.h as i64);
        let new_px = (w as i64) * (h as i64);
        let shrunk_much = cur_px > new_px.saturating_mul(3) / 2
            || self.w - w > 256
            || self.h - h > 256;
        if !shrunk_much {
            return false;
        }
        unsafe {
            let dc = GetDC(std::ptr::null_mut());
            if dc.is_null() {
                return false;
            }
            let next = Self::new(dc, w, h);
            ReleaseDC(std::ptr::null_mut(), dc);
            if let Some(nb) = next {
                *self = nb;
                return true;
            }
        }
        false
    }
}

impl Drop for Backbuffer {
    fn drop(&mut self) {
        unsafe {
            if !self.hdc.is_null() {
                if !self.old_bmp.is_null() {
                    SelectObject(self.hdc, self.old_bmp);
                }
                DeleteDC(self.hdc);
            }
            if !self.hbmp.is_null() {
                DeleteObject(self.hbmp as *mut c_void);
            }
        }
    }
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Converts UTF-8 `&str` to null-terminated UTF-16 on the stack when <= 255 units (`0` heap allocs).
pub unsafe fn with_wide<R>(s: &str, f: impl FnOnce(&[u16]) -> R) -> R {
    if s.len() <= 255 {
        let mut buf = [0u16; 256];
        let mut n = 0usize;
        for u in s.encode_utf16() {
            if n >= 255 {
                let v = wide(s);
                return f(&v);
            }
            buf[n] = u;
            n += 1;
        }
        buf[n] = 0;
        return f(&buf[..=n]);
    }
    let v = wide(s);
    f(&v)
}

type FnSetCtx = unsafe extern "system" fn(*const c_void) -> i32;
type FnSetAware = unsafe extern "system" fn() -> i32;
type FnGetDpiForWindow = unsafe extern "system" fn(HWND) -> u32;
type FnDwmSetWindowAttribute = unsafe extern "system" fn(HWND, u32, *const c_void, u32) -> i32;
type FnDwmExtendFrame = unsafe extern "system" fn(HWND, *const DwmMargins) -> i32;

struct User32DpiApi {
    set_ctx: Option<FnSetCtx>,
    set_aware: Option<FnSetAware>,
    get_dpi: Option<FnGetDpiForWindow>,
}

struct DwmApi {
    set_attr: Option<FnDwmSetWindowAttribute>,
    extend: Option<FnDwmExtendFrame>,
}

static USER32_DPI: OnceLock<User32DpiApi> = OnceLock::new();
static DWM_API: OnceLock<DwmApi> = OnceLock::new();

fn user32_dpi_api() -> &'static User32DpiApi {
    USER32_DPI.get_or_init(|| unsafe {
        let u32_name = wide("user32.dll");
        let h = LoadLibraryW(u32_name.as_ptr());
        if h.is_null() {
            return User32DpiApi { set_ctx: None, set_aware: None, get_dpi: None };
        }
        let set_ctx = GetProcAddress(h, b"SetProcessDpiAwarenessContext\0".as_ptr())
            .map(|p| std::mem::transmute::<_, FnSetCtx>(p));
        let set_aware = GetProcAddress(h, b"SetProcessDPIAware\0".as_ptr())
            .map(|p| std::mem::transmute::<_, FnSetAware>(p));
        let get_dpi = GetProcAddress(h, b"GetDpiForWindow\0".as_ptr())
            .map(|p| std::mem::transmute::<_, FnGetDpiForWindow>(p));
        User32DpiApi { set_ctx, set_aware, get_dpi }
    })
}

fn dwm_api() -> &'static DwmApi {
    DWM_API.get_or_init(|| unsafe {
        let dll = wide("dwmapi.dll");
        let h = LoadLibraryW(dll.as_ptr());
        if h.is_null() {
            return DwmApi { set_attr: None, extend: None };
        }
        let set_attr = GetProcAddress(h, b"DwmSetWindowAttribute\0".as_ptr())
            .map(|p| std::mem::transmute::<_, FnDwmSetWindowAttribute>(p));
        let extend = GetProcAddress(h, b"DwmExtendFrameIntoClientArea\0".as_ptr())
            .map(|p| std::mem::transmute::<_, FnDwmExtendFrame>(p));
        DwmApi { set_attr, extend }
    })
}

pub fn enable_dpi_awareness() -> bool {
    let api = user32_dpi_api();
    unsafe {
        if let Some(f) = api.set_ctx {
            if f((-4isize) as *const c_void) != 0 {
                return true;
            }
        }
        if let Some(f) = api.set_aware {
            return f() != 0;
        }
    }
    false
}

pub fn system_dpi() -> i32 {
    unsafe {
        let dc = GetDC(std::ptr::null_mut());
        if dc.is_null() {
            return 96;
        }
        let d = GetDeviceCaps(dc, 88);
        ReleaseDC(std::ptr::null_mut(), dc);
        d.clamp(96, 384)
    }
}

pub fn window_dpi(hwnd: HWND) -> i32 {
    if let Some(f) = user32_dpi_api().get_dpi {
        let d = unsafe { f(hwnd) } as i32;
        if (72..=384).contains(&d) {
            return d;
        }
    }
    system_dpi()
}

#[repr(C)]
struct DwmMargins {
    cx_left: i32,
    cx_right: i32,
    cy_top: i32,
    cy_bottom: i32,
}

pub unsafe fn apply_dwm_theme(hwnd: HWND, th: &Theme) {
    let api = dwm_api();
    unsafe {
        if let Some(set_attr) = api.set_attr {
            let dark: i32 = if th.dark { 1 } else { 0 };
            let _ = set_attr(hwnd, 20, &dark as *const _ as *const c_void, 4);
            let corner: i32 = 2;
            let _ = set_attr(hwnd, 33, &corner as *const _ as *const c_void, 4);
            let cap = th.tabs_bg;
            let _ = set_attr(hwnd, 35, &cap as *const _ as *const c_void, 4);
            let brd = th.border;
            let _ = set_attr(hwnd, 34, &brd as *const _ as *const c_void, 4);
        }
        if let Some(extend) = api.extend {
            let m = DwmMargins {
                cx_left: 0,
                cx_right: 0,
                cy_top: 1,
                cy_bottom: 0,
            };
            let _ = extend(hwnd, &m);
        }
    }
}

pub unsafe fn create_app_icon(size: i32) -> HICON {
    let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: size,
        biHeight: -size,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..unsafe { std::mem::zeroed() }
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    unsafe {
        let dc = GetDC(std::ptr::null_mut());
        let color_bmp =
            CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        ReleaseDC(std::ptr::null_mut(), dc);
        if color_bmp.is_null() || bits.is_null() {
            return std::ptr::null_mut();
        }
        let px = std::slice::from_raw_parts_mut(bits as *mut u32, (size * size) as usize);
        let c = size as f32 * 0.5;
        let r = size as f32 * 0.45;
        for y in 0..size {
            for x in 0..size {
                let dx = x as f32 + 0.5 - c;
                let dy = y as f32 + 0.5 - c;
                let dist = (dx * dx + dy * dy).sqrt();
                let mut val: u32 = 0;
                if dist <= r {
                    let nx = dx / r;
                    let ny = dy / r;
                    let red = (18.0 + (1.0 - ny) * 26.0).clamp(0.0, 255.0) as u32;
                    let green =
                        (95.0 + (1.0 - ny) * 75.0 + nx * 16.0).clamp(0.0, 255.0) as u32;
                    let blue = (210.0 + (1.0 - ny) * 35.0).clamp(0.0, 255.0) as u32;
                    let in_stem = (-0.42..=0.42).contains(&ny) && (-0.30..=-0.06).contains(&nx);
                    let in_base = (0.20..=0.42).contains(&ny) && (-0.30..=0.34).contains(&nx);
                    let in_ring = (dist / r - 0.88).abs() <= 0.09;
                    val = if in_stem || in_base {
                        0xFF_FF_FF_FF
                    } else if in_ring {
                        (0xFF << 24) | (130 << 16) | (215 << 8) | 255
                    } else {
                        (0xFF << 24) | (red << 16) | (green << 8) | blue
                    };
                }
                px[(y * size + x) as usize] = val;
            }
        }
        let mask_dc = CreateCompatibleDC(std::ptr::null_mut());
        let mask_bmp = CreateCompatibleBitmap(mask_dc, size, size);
        let ii = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let icon = CreateIconIndirect(&ii);
        DeleteObject(mask_bmp as *mut c_void);
        DeleteDC(mask_dc);
        DeleteObject(color_bmp as *mut c_void);
        icon
    }
}

pub fn line_height(zoom: i32, dpi: i32) -> i32 {
    sc((LINE_H * zoom / 100).max(13), dpi)
}

pub fn search_left_x(win_w: i32, dpi: i32) -> i32 {
    let sw = sc(1000, dpi);
    if win_w >= sw {
        sc(152, dpi)
    } else if win_w >= sc(760, dpi) {
        sc(80, dpi)
    } else {
        PAD * 2
    }
}

pub fn vertical_w(label: &str) -> i32 {
    label.chars().count() as i32 * 8 + 20
}

pub fn source_name(display: &str) -> String {
    let d = display
        .strip_prefix("https://")
        .or_else(|| display.strip_prefix("http://"))
        .unwrap_or(display);
    let host = d
        .split(|c| c == '/' || c == '›' || c == ' ')
        .next()
        .unwrap_or(d);
    let host = host.trim_start_matches("www.").trim();
    let label = host.split('.').next().unwrap_or(host);
    let mut chars = label.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => "Web".to_string(),
    }
}

pub fn favicon_color(host: &str) -> u32 {
    match host.to_ascii_lowercase().as_str() {
        s if s.contains("youtube") => rgb(235, 50, 45),
        s if s.contains("spotify") => rgb(30, 215, 96),
        s if s.contains("twitch") => rgb(145, 70, 255),
        s if s.contains("google") => rgb(66, 133, 244),
        s if s.contains("github") => rgb(110, 120, 135),
        s if s.contains("import") => rgb(52, 168, 83),
        _ => {
            let mut h: u32 = 2166136261;
            for b in host.bytes() {
                h = (h ^ b as u32).wrapping_mul(16777619);
            }
            rgb(
                90 + ((h >> 16) & 0x7f) as u8,
                90 + ((h >> 8) & 0x7f) as u8,
                90 + (h & 0x7f) as u8,
            )
        }
    }
}

/// Zero-alloc host slice extractor (`https://example.com/path` -> `example.com`).
pub fn host_slice(url: &str) -> &str {
    let u = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    u.split('/').next().unwrap_or(u)
}

pub fn host_of(url: &str) -> String {
    host_slice(url).to_string()
}

/// Zero-alloc ASCII case-insensitive substring check.
#[inline]
pub fn contains_ascii_ci(hay: &str, needle_lower: &str) -> bool {
    let n = needle_lower.as_bytes();
    if n.is_empty() {
        return true;
    }
    let h = hay.as_bytes();
    if n.len() > h.len() {
        return false;
    }
    for i in 0..=(h.len() - n.len()) {
        if h[i..i + n.len()]
            .iter()
            .zip(n)
            .all(|(a, b)| a.to_ascii_lowercase() == *b)
        {
            return true;
        }
    }
    false
}

/// Stack formatter helpers to eliminate per-frame heap allocations in chrome/popups.
pub fn fmt_u64<'a>(buf: &'a mut [u8; 24], mut n: u64) -> &'a str {
    if n == 0 {
        buf[0] = b'0';
        return unsafe { std::str::from_utf8_unchecked(&buf[..1]) };
    }
    let mut i = buf.len();
    while n > 0 && i > 0 {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    unsafe { std::str::from_utf8_unchecked(&buf[i..]) }
}

pub fn fmt_suffix_u64<'a>(buf: &'a mut [u8; 32], mut n: u64, suffix: &[u8]) -> &'a str {
    let slen = suffix.len().min(12);
    let mut i = buf.len() - slen;
    buf[i..i + slen].copy_from_slice(&suffix[..slen]);
    if n == 0 {
        i -= 1;
        buf[i] = b'0';
    } else {
        while n > 0 && i > 0 {
            i -= 1;
            buf[i] = b'0' + (n % 10) as u8;
            n /= 10;
        }
    }
    unsafe { std::str::from_utf8_unchecked(&buf[i..]) }
}

pub fn fmt_prefix_suffix_u64<'a>(
    buf: &'a mut [u8; 40],
    prefix: &[u8],
    n: u64,
    suffix: &[u8],
) -> &'a str {
    let mut num = [0u8; 24];
    let ns = fmt_u64(&mut num, n).as_bytes();
    let plen = prefix.len().min(buf.len());
    let nlen = ns.len().min(buf.len().saturating_sub(plen));
    let slen = suffix.len().min(buf.len().saturating_sub(plen + nlen));
    buf[..plen].copy_from_slice(&prefix[..plen]);
    buf[plen..plen + nlen].copy_from_slice(&ns[..nlen]);
    buf[plen + nlen..plen + nlen + slen].copy_from_slice(&suffix[..slen]);
    unsafe { std::str::from_utf8_unchecked(&buf[..plen + nlen + slen]) }
}

pub fn fmt_pair_u64<'a>(buf: &'a mut [u8; 32], a: u64, sep: u8, b: u64) -> &'a str {
    let mut na = [0u8; 24];
    let mut nb = [0u8; 24];
    let sa = fmt_u64(&mut na, a).as_bytes();
    let sb = fmt_u64(&mut nb, b).as_bytes();
    let al = sa.len().min(buf.len().saturating_sub(2));
    buf[..al].copy_from_slice(&sa[..al]);
    buf[al] = sep;
    let bl = sb.len().min(buf.len().saturating_sub(al + 1));
    buf[al + 1..al + 1 + bl].copy_from_slice(&sb[..bl]);
    unsafe { std::str::from_utf8_unchecked(&buf[..al + 1 + bl]) }
}

// ---------------------------------------------------------------------------
// Layout primitives and GDI font set
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineMode {
    Lite,
    Pro,
}

#[derive(Clone)]
pub struct TextRun {
    pub x: i32,
    pub w: i32,
    pub text: String,
    pub link: Option<String>,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub underline: bool,
    pub color: Option<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LineStyle {
    Normal,
    Heading(u8),
    Blockquote,
    Code,
    Nav,
}

#[derive(Clone)]
pub struct RenderedLine {
    pub runs: Vec<TextRun>,
    pub plain: String,
    pub y: i32,
    pub h: i32,
    pub style: LineStyle,
    pub bg: Option<u32>,
    pub box_x: i32,
    pub box_w: i32,
}

#[derive(Clone)]
pub struct ImageBox {
    pub src: String,
    pub alt: String,
    pub link: Option<String>,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Clone)]
pub struct TableRowBox {
    pub cells: Vec<(i32, i32, String, Option<String>, bool)>,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub is_header: bool,
}

#[derive(Clone)]
pub struct FormBox {
    pub block_idx: usize,
    pub form_id: usize,
    pub kind: ControlKind,
    pub placeholder: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Clone)]
pub struct HrBox {
    pub x: i32,
    pub y: i32,
    pub w: i32,
}

pub struct Fonts {
    pub normal: HFONT,
    pub bold: HFONT,
    pub italic: HFONT,
    pub underline: HFONT,
    pub code: HFONT,
    pub h1: HFONT,
    pub h2: HFONT,
    pub h3: HFONT,
    pub ui: HFONT,
    pub ui_bold: HFONT,
    pub ui_small: HFONT,
}

impl Fonts {
    pub unsafe fn new(zoom: i32, dpi: i32) -> Self {
        let segoe = wide("Segoe UI");
        let mono = wide("Consolas");
        let sz = |px: i32| -sc((px * zoom / 100).max(8), dpi);
        let ui_sz = |px: i32| -sc(px, dpi);
        unsafe {
            Self {
                normal: CreateFontW(sz(15), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, segoe.as_ptr()),
                bold: CreateFontW(sz(15), 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, segoe.as_ptr()),
                italic: CreateFontW(sz(15), 0, 0, 0, 400, 1, 0, 0, 1, 0, 0, 5, 0, segoe.as_ptr()),
                underline: CreateFontW(sz(15), 0, 0, 0, 400, 0, 1, 0, 1, 0, 0, 5, 0, segoe.as_ptr()),
                code: CreateFontW(sz(14), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, mono.as_ptr()),
                h1: CreateFontW(sz(26), 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 5, 0, segoe.as_ptr()),
                h2: CreateFontW(sz(21), 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, segoe.as_ptr()),
                h3: CreateFontW(sz(17), 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, segoe.as_ptr()),
                ui: CreateFontW(ui_sz(13), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, segoe.as_ptr()),
                ui_bold: CreateFontW(ui_sz(13), 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, segoe.as_ptr()),
                ui_small: CreateFontW(ui_sz(11), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, segoe.as_ptr()),
            }
        }
    }

    pub fn for_run(&self, style: LineStyle, run: &TextRun, hovered: bool) -> HFONT {
        match style {
            LineStyle::Heading(1) => self.h1,
            LineStyle::Heading(2) => self.h2,
            LineStyle::Heading(_) => self.h3,
            LineStyle::Code => self.code,
            _ if run.code => self.code,
            _ if hovered && run.link.is_some() => self.underline,
            _ if run.underline => self.underline,
            _ if run.bold => self.bold,
            _ if run.italic => self.italic,
            _ => self.normal,
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            for f in [
                self.normal,
                self.bold,
                self.italic,
                self.underline,
                self.code,
                self.h1,
                self.h2,
                self.h3,
                self.ui,
                self.ui_bold,
                self.ui_small,
            ] {
                if !f.is_null() {
                    DeleteObject(f as *mut c_void);
                }
            }
        }
    }
}

pub unsafe fn text_width(hdc: HDC, s: &str) -> i32 {
    if s.is_empty() {
        return 0;
    }
    let mut sz: SIZE = unsafe { std::mem::zeroed() };
    unsafe {
        with_wide(s, |w| {
            GetTextExtentPoint32W(hdc, w.as_ptr(), w.len() as i32 - 1, &mut sz);
        });
    }
    sz.cx
}

pub unsafe fn fill_round_border(
    hdc: HDC,
    r: &RECT,
    fill: u32,
    border: u32,
    border_w: i32,
    radius: i32,
) {
    if unsafe {
        gfx::round_rect_aa(
            hdc,
            r,
            gfx::argb(255, fill),
            gfx::argb(255, border),
            border_w as f32,
            radius as f32,
        )
    } {
        return;
    }
    unsafe {
        let brush = CreateSolidBrush(fill);
        let pen = CreatePen(PS_SOLID, border_w, border);
        let ob = SelectObject(hdc, brush as *mut c_void);
        let op = SelectObject(hdc, pen as *mut c_void);
        RoundRect(hdc, r.left, r.top, r.right, r.bottom, radius * 2, radius * 2);
        SelectObject(hdc, ob);
        SelectObject(hdc, op);
        DeleteObject(brush as *mut c_void);
        DeleteObject(pen as *mut c_void);
    }
}

pub unsafe fn fill_round(hdc: HDC, r: &RECT, clr: u32, radius: i32) {
    if unsafe { gfx::round_rect_aa(hdc, r, gfx::argb(255, clr), 0, 0.0, radius as f32) } {
        return;
    }
    unsafe { fill_round_border(hdc, r, clr, clr, 1, radius) };
}

pub unsafe fn fill_round_shadow(
    hdc: HDC,
    r: &RECT,
    fill: u32,
    border: u32,
    radius: i32,
) {
    unsafe {
        gfx::drop_shadow_aa(hdc, r, radius as f32);
        fill_round_border(hdc, r, fill, border, 1, radius);
    }
}

pub unsafe fn fill_rect(hdc: HDC, r: &RECT, clr: u32) {
    if unsafe { gfx::fill_rect_fast(hdc, r, clr) } {
        return;
    }
    unsafe {
        let brush = CreateSolidBrush(clr);
        FillRect(hdc, r, brush);
        DeleteObject(brush as *mut c_void);
    }
}

pub unsafe fn hline(hdc: HDC, x1: i32, y: i32, x2: i32, clr: u32) {
    let r = RECT {
        left: x1.min(x2),
        top: y,
        right: x1.max(x2).max(x1.min(x2) + 1),
        bottom: y + 1,
    };
    if unsafe { gfx::fill_rect_fast(hdc, &r, clr) } {
        return;
    }
    unsafe {
        let pen = CreatePen(PS_SOLID, 1, clr);
        let op = SelectObject(hdc, pen as *mut c_void);
        MoveToEx(hdc, x1, y, std::ptr::null_mut());
        LineTo(hdc, x2, y);
        SelectObject(hdc, op);
        DeleteObject(pen as *mut c_void);
    }
}

pub unsafe fn text_at(hdc: HDC, x: i32, y: i32, w: i32, h: i32, s: &str, clr: u32, center: bool) {
    let mut r = RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    };
    unsafe {
        SetTextColor(hdc, clr);
        with_wide(s, |t| {
            DrawTextW(
                hdc,
                t.as_ptr(),
                t.len() as i32 - 1,
                &mut r,
                DT_SINGLELINE
                    | DT_VCENTER
                    | DT_END_ELLIPSIS
                    | DT_NOPREFIX
                    | if center { DT_CENTER } else { 0 },
            );
        });
    }
    gfx::mark_gdi_dirty();
}

pub unsafe fn draw_wrapped(hdc: HDC, text: &str, x: i32, y: i32, w: i32, clr: u32) -> i32 {
    if text.is_empty() || w <= 8 {
        return 0;
    }
    let mut r = RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y,
    };
    unsafe {
        SetTextColor(hdc, clr);
        with_wide(text, |t| {
            let h = DrawTextW(
                hdc,
                t.as_ptr(),
                t.len() as i32 - 1,
                &mut r,
                DT_WORDBREAK | DT_NOPREFIX | DT_CALCRECT,
            );
            if h <= 0 {
                return 0;
            }
            r.bottom = y + h;
            DrawTextW(hdc, t.as_ptr(), t.len() as i32 - 1, &mut r, DT_WORDBREAK | DT_NOPREFIX);
            gfx::mark_gdi_dirty();
            h
        })
    }
}

pub unsafe fn draw_bitmap_fit(hdc: HDC, img: &DecodedImage, x: i32, y: i32, dw: i32, dh: i32) {
    unsafe {
        let img_dc = CreateCompatibleDC(hdc);
        if img_dc.is_null() {
            return;
        }
        let old = SelectObject(img_dc, img.hbitmap as *mut c_void);
        SetStretchBltMode(hdc, HALFTONE as i32);
        SetBrushOrgEx(hdc, 0, 0, std::ptr::null_mut());
        StretchBlt(hdc, x, y, dw, dh, img_dc, 0, 0, img.width, img.height, SRCCOPY);
        SelectObject(img_dc, old);
        DeleteDC(img_dc);
    }
    gfx::mark_gdi_dirty();
}

fn needs_full_backbuffer(s: &State) -> bool {
    s.tabs[s.active].engine != EngineMode::Pro
        || s.overlay_active()
        || s.toast_active()
        || s.fullscreen_origin.is_some()
        || s.sec_prompt.is_some()
}

/// Drops or shrinks the persistent DIB backbuffer when minimized or while Pro WebView2 covers the body.
pub fn release_backbuffer_if_idle(s: &mut State) {
    if s.is_minimized {
        s.backbuffer = None;
        return;
    }
    if !needs_full_backbuffer(s) {
        let th = s.top_h().max(1);
        let w = s.size.0;
        if let Some(bb) = s.backbuffer.as_mut() {
            let _ = bb.shrink_if_idle(w, th);
        }
    }
}

pub unsafe fn paint_buffered(s: &mut State, screen_dc: HDC) {
    if s.is_minimized {
        release_backbuffer_if_idle(s);
        return;
    }
    let mut rect: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(s.hwnd, &mut rect) };
    if rect.right >= 320 && rect.bottom >= 240 {
        s.size = (rect.right, rect.bottom);
    }
    let (w, h) = s.size;
    let chrome_only = !needs_full_backbuffer(s);
    let target_h = if chrome_only { s.top_h().clamp(1, h.max(1)) } else { h };
    let need_alloc = match &s.backbuffer {
        Some(bb) => bb.w != w || bb.h != target_h,
        None => true,
    };
    if need_alloc {
        if let Some(bb) = s.backbuffer.as_mut() {
            if !bb.shrink_if_idle(w, target_h) {
                s.backbuffer = unsafe { Backbuffer::new(screen_dc, w, target_h) };
            }
        } else {
            s.backbuffer = unsafe { Backbuffer::new(screen_dc, w, target_h) };
        }
    }
    if let Some(bb) = s.backbuffer.take() {
        let mem_dc = bb.hdc;
        let mem_bits = bb.bits;
        unsafe { gfx::begin_frame(mem_dc, mem_bits, w, target_h) };
        if chrome_only {
            let dpi = s.dpi;
            s.ensure_fonts();
            unsafe {
                SetBkMode(mem_dc, TRANSPARENT as i32);
                let old_font = SelectObject(mem_dc, s.fonts_ref().ui as *mut c_void);
                chrome::paint_chrome(s, mem_dc, w, dpi);
                SelectObject(mem_dc, old_font);
            }
            s.paints += 1;
        } else {
            unsafe { paint_content(s, mem_dc, w, h) };
        }
        gfx::end_frame();
        unsafe { BitBlt(screen_dc, 0, 0, w, target_h, mem_dc, 0, 0, SRCCOPY) };
        s.backbuffer = Some(bb);
        return;
    }
    if chrome_only {
        let dpi = s.dpi;
        s.ensure_fonts();
        unsafe {
            SetBkMode(screen_dc, TRANSPARENT as i32);
            let old_font = SelectObject(screen_dc, s.fonts_ref().ui as *mut c_void);
            chrome::paint_chrome(s, screen_dc, w, dpi);
            SelectObject(screen_dc, old_font);
        }
        s.paints += 1;
    } else {
        unsafe { paint_content(s, screen_dc, w, h) };
    }
}

/// Repaints only `dirty` into the persistent backbuffer and blits strictly that region
/// (fast path for blinking caret, loading progress bar, and localized hover updates).
pub unsafe fn paint_rect_buffered(s: &mut State, screen_dc: HDC, dirty: RECT) {
    if s.is_minimized {
        return;
    }
    let (w, h) = s.size;
    let chrome_only = !needs_full_backbuffer(s);
    let target_h = if chrome_only { s.top_h().clamp(1, h.max(1)) } else { h };
    let x0 = dirty.left.clamp(0, w);
    let y0 = dirty.top.clamp(0, target_h);
    let x1 = dirty.right.clamp(0, w);
    let y1 = dirty.bottom.clamp(0, target_h);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let match_sz = matches!(&s.backbuffer, Some(bb) if bb.w == w && bb.h == target_h);
    if !match_sz {
        unsafe { paint_buffered(s, screen_dc) };
        return;
    }
    if let Some(bb) = s.backbuffer.take() {
        let mem_dc = bb.hdc;
        let mem_bits = bb.bits;
        let dpi = s.dpi;
        let top = s.top_h();
        unsafe { gfx::begin_frame(mem_dc, mem_bits, w, target_h) };
        unsafe {
            SetBkMode(mem_dc, TRANSPARENT as i32);
            s.ensure_fonts();
            let old_font = SelectObject(mem_dc, s.fonts_ref().ui as *mut c_void);
            if y0 < top {
                chrome::paint_chrome(s, mem_dc, w, dpi);
            }
            if !chrome_only && y1 > top {
                fill_rect(
                    mem_dc,
                    &RECT { left: x0, top: y0.max(top), right: x1, bottom: y1 },
                    s.theme.main_bg,
                );
                if s.tabs[s.active].engine == EngineMode::Lite {
                    if s.tabs[s.active].url == "lumen://welcome" {
                        wizard::paint_onboarding(s, mem_dc, w, h);
                    } else if s.tabs[s.active].url == "lumen://ticket" {
                        wizard::paint_ticket(s, mem_dc, w, h);
                    } else if s.tabs[s.active].url == "lumen://warning" {
                        page::paint_warning(s, mem_dc, w, h);
                    } else if s.tabs[s.active].is_new_tab() {
                        page::paint_newtab(s, mem_dc, w, h);
                    } else if !s.tabs[s.active].doc.results.is_empty() {
                        page::paint_search_results(s, mem_dc, w, h);
                    } else {
                        page::paint_document(s, mem_dc, h);
                    }
                    page::paint_scrollbar(s, mem_dc, w, h);
                }
            }
            if !chrome_only {
                popups::paint_overlays(s, mem_dc, w, h);
            }
            SelectObject(mem_dc, old_font);
        }
        gfx::end_frame();
        unsafe { BitBlt(screen_dc, x0, y0, x1 - x0, y1 - y0, mem_dc, x0, y0, SRCCOPY) };
        s.backbuffer = Some(bb);
        s.paints += 1;
    }
}

unsafe fn paint_content(s: &mut State, hdc: HDC, w: i32, h: i32) {
    let th = s.theme;
    let dpi = s.dpi;
    let top = s.top_h();
    s.ensure_fonts();
    unsafe {
        SetBkMode(hdc, TRANSPARENT as i32);
        let old_font = SelectObject(hdc, s.fonts_ref().ui as *mut c_void);

        chrome::paint_chrome(s, hdc, w, dpi);

        fill_rect(
            hdc,
            &RECT {
                left: 0,
                top,
                right: w,
                bottom: h,
            },
            th.main_bg,
        );
        s.hit_regions.clear();
        s.speed_dial_rects.clear();
        s.newtab_pill_rects.clear();
        s.newtab_search_rect = None;
        s.onboard_regions.clear();
        s.ticket_regions.clear();

        if s.tabs[s.active].engine == EngineMode::Pro {
            SelectObject(hdc, s.fonts_ref().h3 as *mut c_void);
            text_at(
                hdc,
                PAD * 4,
                top + (h - top) / 2 - 24,
                w - PAD * 8,
                28,
                if s.overlay_active() {
                    "Pro page running in background — close menu to return"
                } else {
                    "Loading Full (Pro) engine (YouTube / Spotify / Twitch / Chrome MV3)…"
                },
                th.dim,
                true,
            );
            SelectObject(hdc, s.fonts_ref().ui_small as *mut c_void);
            text_at(
                hdc,
                PAD * 4,
                top + (h - top) / 2 + 8,
                w - PAD * 8,
                22,
                &s.tabs[s.active].status,
                th.accent,
                true,
            );
        } else if s.tabs[s.active].url == "lumen://welcome" {
            wizard::paint_onboarding(s, hdc, w, h);
        } else if s.tabs[s.active].url == "lumen://ticket" {
            wizard::paint_ticket(s, hdc, w, h);
        } else if s.tabs[s.active].url == "lumen://warning" {
            page::paint_warning(s, hdc, w, h);
        } else if s.tabs[s.active].is_new_tab() {
            page::paint_newtab(s, hdc, w, h);
        } else {
            if !s.tabs[s.active].layout_done && s.tabs[s.active].doc.results.is_empty() {
                page::layout_active_tab(s, hdc, w);
            }

            let st = s.tabs[s.active].status.as_str();
            let show_banner = st.starts_with("BLOCKED")
                || st.starts_with("error:")
                || st.starts_with("loading")
                || st.contains("imported")
                || st.contains("Installed")
                || st.contains("trimmed")
                || st.contains("copied")
                || st.contains("removed")
                || st.contains("Saved")
                || st.contains("Exported");
            if show_banner {
                let b_clr = if st.starts_with("BLOCKED") || st.starts_with("error:") {
                    th.danger
                } else {
                    th.accent
                };
                SelectObject(hdc, s.fonts_ref().ui_small as *mut c_void);
                let sx = if !s.tabs[s.active].doc.results.is_empty() {
                    search_left_x(w, dpi)
                } else {
                    PAD * 2
                };
                text_at(
                    hdc,
                    sx,
                    top + 2,
                    w - sx - SCROLLBAR_W - PAD,
                    20,
                    st,
                    b_clr,
                    false,
                );
            }

            if !s.tabs[s.active].doc.results.is_empty() {
                page::paint_search_results(s, hdc, w, h);
            } else {
                page::paint_document(s, hdc, h);
            }
            page::paint_scrollbar(s, hdc, w, h);
        }

        popups::paint_overlays(s, hdc, w, h);

        SelectObject(hdc, old_font);
    }
    s.paints += 1;
}
