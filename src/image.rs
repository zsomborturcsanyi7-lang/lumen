//! Image decoding via Windows built-in GDI+ (`gdiplus.dll` + `ole32.dll`).
//! Pure-Rust header-first dimension sniffing blocks decompression bombs and rejects
//! undecodable formats (e.g. WebP/AVIF/SVG) before `gdiplus.dll` is even loaded.
//! Draws straight into a compact target bitmap to avoid full-size intermediate `HBITMAP` spikes.

use std::ffi::c_void;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{FreeLibrary, GlobalFree};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SRCCOPY, SelectObject, SetStretchBltMode, StretchBlt, HALFTONE, HBITMAP, HDC,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};

const MAX_INPUT_BYTES: usize = 6 * 1024 * 1024;
const MAX_IMAGE_DIM: u32 = 4096;
const MAX_IMAGE_PIXELS: u64 = 4_194_304; // 4 MP -> max ~16 MB transient ARGB
const INTERPOLATION_HIGH_QUALITY_BICUBIC: i32 = 7;

#[repr(C)]
struct GdiplusStartupInput {
    gdiplus_version: u32,
    debug_event_callback: *mut c_void,
    suppress_background_thread: i32,
    suppress_external_codecs: i32,
}

type FnGdiplusStartup = unsafe extern "system" fn(
    *mut usize,
    *const GdiplusStartupInput,
    *mut c_void,
) -> i32;
type FnCreateBitmapFromStream = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
type FnGetImageWidth = unsafe extern "system" fn(*mut c_void, *mut u32) -> i32;
type FnGetImageHeight = unsafe extern "system" fn(*mut c_void, *mut u32) -> i32;
type FnDisposeImage = unsafe extern "system" fn(*mut c_void) -> i32;
type FnCreateFromHdc = unsafe extern "system" fn(HDC, *mut *mut c_void) -> i32;
type FnSetInterpolationMode = unsafe extern "system" fn(*mut c_void, i32) -> i32;
type FnGraphicsClear = unsafe extern "system" fn(*mut c_void, u32) -> i32;
type FnDrawImageRectI =
    unsafe extern "system" fn(*mut c_void, *mut c_void, i32, i32, i32, i32) -> i32;
type FnDeleteGraphics = unsafe extern "system" fn(*mut c_void) -> i32;
type FnCreateStreamOnHGlobal =
    unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> i32;

struct GdiPlusApi {
    create_bitmap_from_stream: FnCreateBitmapFromStream,
    get_width: FnGetImageWidth,
    get_height: FnGetImageHeight,
    dispose_image: FnDisposeImage,
    create_from_hdc: FnCreateFromHdc,
    set_interpolation_mode: FnSetInterpolationMode,
    graphics_clear: FnGraphicsClear,
    draw_image_rect_i: FnDrawImageRectI,
    delete_graphics: FnDeleteGraphics,
    create_stream: FnCreateStreamOnHGlobal,
}

unsafe impl Send for GdiPlusApi {}
unsafe impl Sync for GdiPlusApi {}

static API: OnceLock<Option<GdiPlusApi>> = OnceLock::new();

fn api() -> Option<&'static GdiPlusApi> {
    API.get_or_init(|| unsafe {
        let gdi_name: Vec<u16> = "gdiplus.dll\0".encode_utf16().collect();
        let ole_name: Vec<u16> = "ole32.dll\0".encode_utf16().collect();
        let h_gdi = LoadLibraryW(gdi_name.as_ptr());
        if h_gdi.is_null() {
            return None;
        }
        let h_ole = LoadLibraryW(ole_name.as_ptr());
        if h_ole.is_null() {
            FreeLibrary(h_gdi);
            return None;
        }
        let load_all = || -> Option<GdiPlusApi> {
            macro_rules! load {
                ($h:expr, $sym:literal, $ty:ty) => {{
                    let p = GetProcAddress($h, concat!($sym, "\0").as_ptr())?;
                    std::mem::transmute::<_, $ty>(p)
                }};
            }
            let startup: FnGdiplusStartup = load!(h_gdi, "GdiplusStartup", FnGdiplusStartup);
            let create_bitmap_from_stream = load!(
                h_gdi,
                "GdipCreateBitmapFromStream",
                FnCreateBitmapFromStream
            );
            let get_width = load!(h_gdi, "GdipGetImageWidth", FnGetImageWidth);
            let get_height = load!(h_gdi, "GdipGetImageHeight", FnGetImageHeight);
            let dispose_image = load!(h_gdi, "GdipDisposeImage", FnDisposeImage);
            let create_from_hdc = load!(h_gdi, "GdipCreateFromHDC", FnCreateFromHdc);
            let set_interpolation_mode =
                load!(h_gdi, "GdipSetInterpolationMode", FnSetInterpolationMode);
            let graphics_clear = load!(h_gdi, "GdipGraphicsClear", FnGraphicsClear);
            let draw_image_rect_i = load!(h_gdi, "GdipDrawImageRectI", FnDrawImageRectI);
            let delete_graphics = load!(h_gdi, "GdipDeleteGraphics", FnDeleteGraphics);
            let create_stream = load!(h_ole, "CreateStreamOnHGlobal", FnCreateStreamOnHGlobal);

            let mut token: usize = 0;
            let input = GdiplusStartupInput {
                gdiplus_version: 1,
                debug_event_callback: std::ptr::null_mut(),
                suppress_background_thread: 0,
                // Block untrusted third-party external codecs on the host OS.
                suppress_external_codecs: 1,
            };
            if startup(&mut token, &input, std::ptr::null_mut()) != 0 {
                return None;
            }
            Some(GdiPlusApi {
                create_bitmap_from_stream,
                get_width,
                get_height,
                dispose_image,
                create_from_hdc,
                set_interpolation_mode,
                graphics_clear,
                draw_image_rect_i,
                delete_graphics,
                create_stream,
            })
        };
        let res = load_all();
        if res.is_none() {
            FreeLibrary(h_ole);
            FreeLibrary(h_gdi);
        }
        res
    })
    .as_ref()
}

/// Calls COM `IUnknown::Release` via the `IStream` vtable (slot 2).
unsafe fn release_com(stream: *mut c_void) {
    if stream.is_null() {
        return;
    }
    unsafe {
        let vtbl = *(stream as *const *const *const c_void);
        let release: unsafe extern "system" fn(*mut c_void) -> u32 =
            std::mem::transmute(*vtbl.add(2));
        release(stream);
    }
}

/// Decoded, scaled Win32 `HBITMAP` with RAII cleanup.
pub struct DecodedImage {
    pub hbitmap: HBITMAP,
    pub width: i32,
    pub height: i32,
}

impl Drop for DecodedImage {
    fn drop(&mut self) {
        if !self.hbitmap.is_null() {
            unsafe {
                DeleteObject(self.hbitmap as *mut c_void);
            }
            self.hbitmap = std::ptr::null_mut();
        }
    }
}

fn is_allowed_dimensions(w: u32, h: u32) -> bool {
    w > 0
        && h > 0
        && w <= MAX_IMAGE_DIM
        && h <= MAX_IMAGE_DIM
        && (w as u64).saturating_mul(h as u64) <= MAX_IMAGE_PIXELS
}

#[inline]
fn u16_le(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

#[inline]
fn u16_be(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_be_bytes([s[0], s[1]]))
}

#[inline]
fn u32_le(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

#[inline]
fn u32_be(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn sniff_jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2usize;
    for _ in 0..1024 {
        while i < bytes.len() && bytes[i] != 0xFF {
            i += 1;
        }
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        let marker = bytes[i];
        i += 1;
        // Standalone markers without length field.
        if marker == 0x01 || (0xD0..=0xD8).contains(&marker) {
            continue;
        }
        // EOI or SOS before SOF -> cannot safely determine size.
        if marker == 0xD9 || marker == 0xDA {
            return None;
        }
        let seg_len = u16_be(bytes, i)? as usize;
        if seg_len < 2 || i.saturating_add(seg_len) > bytes.len() {
            return None;
        }
        if matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        ) {
            if seg_len < 7 {
                return None;
            }
            let h = u16_be(bytes, i + 3)? as u32;
            let w = u16_be(bytes, i + 5)? as u32;
            return Some((w, h));
        }
        i += seg_len;
    }
    None
}

fn sniff_tiff_dimensions(bytes: &[u8], le: bool) -> Option<(u32, u32)> {
    let read_u16 = |off: usize| if le { u16_le(bytes, off) } else { u16_be(bytes, off) };
    let read_u32 = |off: usize| if le { u32_le(bytes, off) } else { u32_be(bytes, off) };
    let ifd = read_u32(4)? as usize;
    let count = read_u16(ifd)? as usize;
    let mut w: Option<u32> = None;
    let mut h: Option<u32> = None;
    let entry_base = ifd.checked_add(2)?;
    for idx in 0..count.min(256) {
        let off = entry_base.checked_add(idx * 12)?;
        if off + 12 > bytes.len() {
            break;
        }
        let tag = read_u16(off)?;
        let ftype = read_u16(off + 2)?;
        let fcount = read_u32(off + 4)?;
        if (tag == 256 || tag == 257) && fcount == 1 {
            let val = match ftype {
                3 => read_u16(off + 8)? as u32,
                4 => read_u32(off + 8)?,
                _ => return None,
            };
            if tag == 256 {
                w = Some(val);
            } else {
                h = Some(val);
            }
            if let (Some(ww), Some(hh)) = (w, h) {
                return Some((ww, hh));
            }
        }
    }
    None
}

/// Pure-Rust header sniff for PNG/GIF/BMP/JPEG/ICO/TIFF (explicitly rejects WebP & unknown bytes).
pub(crate) fn sniff_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 16 {
        return None;
    }
    // Reject WebP upfront (not natively decoded by stock GDI+).
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return None;
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        if bytes.len() >= 24 && bytes.get(12..16) == Some(b"IHDR") {
            return Some((u32_be(bytes, 16)?, u32_be(bytes, 20)?));
        }
        return None;
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some((u16_le(bytes, 6)? as u32, u16_le(bytes, 8)? as u32));
    }
    if bytes.starts_with(b"BM") {
        let dib_sz = u32_le(bytes, 14)?;
        if dib_sz == 12 {
            return Some((u16_le(bytes, 18)? as u32, u16_le(bytes, 20)? as u32));
        }
        if dib_sz >= 40 && bytes.len() >= 26 {
            let w = u32_le(bytes, 18)? as i32;
            let h = u32_le(bytes, 22)? as i32;
            return Some((w.unsigned_abs(), h.unsigned_abs()));
        }
        return None;
    }
    if bytes.starts_with(b"\xFF\xD8") {
        return sniff_jpeg_dimensions(bytes);
    }
    if bytes.starts_with(b"\x00\x00\x01\x00") || bytes.starts_with(b"\x00\x00\x02\x00") {
        let count = u16_le(bytes, 4)? as usize;
        if count == 0 || bytes.len() < 6 + count.min(64) * 16 {
            return None;
        }
        let mut max_w = 0u32;
        let mut max_h = 0u32;
        for idx in 0..count.min(64) {
            let base = 6 + idx * 16;
            let w = if bytes[base] == 0 {
                256
            } else {
                bytes[base] as u32
            };
            let h = if bytes[base + 1] == 0 {
                256
            } else {
                bytes[base + 1] as u32
            };
            max_w = max_w.max(w);
            max_h = max_h.max(h);
        }
        return Some((max_w, max_h));
    }
    if bytes.starts_with(b"II*\0") {
        return sniff_tiff_dimensions(bytes, true);
    }
    if bytes.starts_with(b"MM\0*") {
        return sniff_tiff_dimensions(bytes, false);
    }
    None
}

/// Decodes an in-memory image (PNG/JPEG/GIF/BMP/TIFF/ICO) into an `HBITMAP`
/// capped at `max_w x max_h` and strict pixel limits to prevent RAM DoS.
/// `bg_argb`: background fill color for transparent PNGs (`0xFFRRGGBB`).
pub fn decode_to_bitmap(
    bytes: &[u8],
    max_w: i32,
    max_h: i32,
    bg_argb: u32,
) -> Option<DecodedImage> {
    if bytes.len() < 16 || bytes.len() > MAX_INPUT_BYTES || max_w <= 0 || max_h <= 0 {
        return None;
    }
    // Pre-decode header sniff rejects bombs and unsupported formats without loading GDI+.
    let (hdr_w, hdr_h) = sniff_dimensions(bytes)?;
    if !is_allowed_dimensions(hdr_w, hdr_h) {
        return None;
    }
    let api = api()?;
    unsafe {
        let hglob = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
        if hglob.is_null() {
            return None;
        }
        let ptr = GlobalLock(hglob) as *mut u8;
        if ptr.is_null() {
            let _ = GlobalFree(hglob);
            return None;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        GlobalUnlock(hglob);

        let mut stream: *mut c_void = std::ptr::null_mut();
        // fDeleteOnRelease = 1 -> COM stream owns the HGLOBAL only on success.
        if (api.create_stream)(hglob, 1, &mut stream) != 0 || stream.is_null() {
            let _ = GlobalFree(hglob);
            return None;
        }

        let mut gp_bmp: *mut c_void = std::ptr::null_mut();
        let st = (api.create_bitmap_from_stream)(stream, &mut gp_bmp);
        if st != 0 || gp_bmp.is_null() {
            release_com(stream);
            return None;
        }

        let mut w: u32 = 0;
        let mut h: u32 = 0;
        let ws = (api.get_width)(gp_bmp, &mut w);
        let hs = (api.get_height)(gp_bmp, &mut h);
        if ws != 0 || hs != 0 || !is_allowed_dimensions(w, h) {
            (api.dispose_image)(gp_bmp);
            // Keep stream alive until after GdipDisposeImage (GDI+ contract).
            release_com(stream);
            return None;
        }

        let (sw, sh) = (w as i32, h as i32);
        let mut dw = sw;
        let mut dh = sh;
        if dw > max_w {
            dh = (dh as i64 * max_w as i64 / dw as i64).max(1) as i32;
            dw = max_w;
        }
        if dh > max_h {
            dw = (dw as i64 * max_h as i64 / dh as i64).max(1) as i32;
            dh = max_h;
        }

        // Render straight onto the compact target HBITMAP (no full-size intermediate HBITMAP).
        let screen = GetDC(std::ptr::null_mut());
        if screen.is_null() {
            (api.dispose_image)(gp_bmp);
            release_com(stream);
            return None;
        }
        let dst_dc = CreateCompatibleDC(screen);
        let small = CreateCompatibleBitmap(screen, dw, dh);
        ReleaseDC(std::ptr::null_mut(), screen);
        if dst_dc.is_null() || small.is_null() {
            if !dst_dc.is_null() {
                DeleteDC(dst_dc);
            }
            if !small.is_null() {
                DeleteObject(small as *mut c_void);
            }
            (api.dispose_image)(gp_bmp);
            release_com(stream);
            return None;
        }

        let old_dst = SelectObject(dst_dc, small as *mut c_void);
        let mut gp_gfx: *mut c_void = std::ptr::null_mut();
        let draw_ok = if (api.create_from_hdc)(dst_dc, &mut gp_gfx) == 0 && !gp_gfx.is_null() {
            let _ = (api.set_interpolation_mode)(gp_gfx, INTERPOLATION_HIGH_QUALITY_BICUBIC);
            let _ = (api.graphics_clear)(gp_gfx, bg_argb);
            let ds = (api.draw_image_rect_i)(gp_gfx, gp_bmp, 0, 0, dw, dh);
            (api.delete_graphics)(gp_gfx);
            ds == 0
        } else {
            false
        };
        SelectObject(dst_dc, old_dst);
        DeleteDC(dst_dc);
        (api.dispose_image)(gp_bmp);
        release_com(stream);

        if !draw_ok {
            DeleteObject(small as *mut c_void);
            return None;
        }

        Some(DecodedImage {
            hbitmap: small,
            width: dw,
            height: dh,
        })
    }
}

/// Draws a decoded image onto the destination DC at `(x, y)`.
pub unsafe fn draw_bitmap(hdc: HDC, img: &DecodedImage, x: i32, y: i32, draw_w: i32, draw_h: i32) {
    if img.hbitmap.is_null() || draw_w <= 0 || draw_h <= 0 {
        return;
    }
    unsafe {
        let mem_dc = CreateCompatibleDC(hdc);
        if mem_dc.is_null() {
            return;
        }
        let old = SelectObject(mem_dc, img.hbitmap as *mut c_void);
        if draw_w == img.width && draw_h == img.height {
            BitBlt(hdc, x, y, draw_w, draw_h, mem_dc, 0, 0, SRCCOPY);
        } else {
            SetStretchBltMode(hdc, HALFTONE as i32);
            StretchBlt(
                hdc,
                x,
                y,
                draw_w,
                draw_h,
                mem_dc,
                0,
                0,
                img.width,
                img.height,
                SRCCOPY,
            );
        }
        SelectObject(mem_dc, old);
        DeleteDC(mem_dc);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dimension_and_input_caps_enforced() {
        assert!(is_allowed_dimensions(1920, 1080));
        assert!(is_allowed_dimensions(4096, 1024));
        assert!(!is_allowed_dimensions(0, 100));
        assert!(!is_allowed_dimensions(4097, 100));
        assert!(!is_allowed_dimensions(4096, 2048)); // 8.4M > 4.2M cap
        assert!(decode_to_bitmap(&[], 100, 100, 0xFF000000).is_none());
        assert!(decode_to_bitmap(&[0u8; 32], 0, 100, 0xFF000000).is_none());
        assert!(decode_to_bitmap(&[0u8; 32], 100, -1, 0xFF000000).is_none());
    }

    #[test]
    fn header_sniff_blocks_bombs_and_webp() {
        // 10000x10000 PNG IHDR bomb
        let mut png = vec![0u8; 24];
        png[0..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png[12..16].copy_from_slice(b"IHDR");
        png[16..20].copy_from_slice(&10_000u32.to_be_bytes());
        png[20..24].copy_from_slice(&10_000u32.to_be_bytes());
        assert_eq!(sniff_dimensions(&png), Some((10_000, 10_000)));
        assert!(decode_to_bitmap(&png, 64, 64, 0xFF000000).is_none());

        // GIF89a
        let mut gif = vec![0u8; 16];
        gif[0..6].copy_from_slice(b"GIF89a");
        gif[6..8].copy_from_slice(&320u16.to_le_bytes());
        gif[8..10].copy_from_slice(&200u16.to_le_bytes());
        assert_eq!(sniff_dimensions(&gif), Some((320, 200)));

        // BMP with negative (top-down) height
        let mut bmp = vec![0u8; 26];
        bmp[0..2].copy_from_slice(b"BM");
        bmp[14..18].copy_from_slice(&40u32.to_le_bytes());
        bmp[18..22].copy_from_slice(&128i32.to_le_bytes());
        bmp[22..26].copy_from_slice(&(-64i32).to_le_bytes());
        assert_eq!(sniff_dimensions(&bmp), Some((128, 64)));

        // JPEG SOF0
        let jpeg = [
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x01,
            0xE0, 0x02, 0x80, 0x01, 0x01, 0x11, 0x00,
        ];
        assert_eq!(sniff_dimensions(&jpeg), Some((640, 480)));

        // ICO (0 => 256)
        let mut ico = vec![0u8; 22];
        ico[0..4].copy_from_slice(b"\x00\x00\x01\x00");
        ico[4..6].copy_from_slice(&1u16.to_le_bytes());
        ico[6] = 0;
        ico[7] = 32;
        assert_eq!(sniff_dimensions(&ico), Some((256, 32)));

        // TIFF LE
        let mut tiff = vec![0u8; 36];
        tiff[0..4].copy_from_slice(b"II*\0");
        tiff[4..8].copy_from_slice(&8u32.to_le_bytes());
        tiff[8..10].copy_from_slice(&2u16.to_le_bytes());
        tiff[10..12].copy_from_slice(&256u16.to_le_bytes());
        tiff[12..14].copy_from_slice(&4u16.to_le_bytes());
        tiff[14..18].copy_from_slice(&1u32.to_le_bytes());
        tiff[18..22].copy_from_slice(&800u32.to_le_bytes());
        tiff[22..24].copy_from_slice(&257u16.to_le_bytes());
        tiff[24..26].copy_from_slice(&3u16.to_le_bytes());
        tiff[26..30].copy_from_slice(&1u32.to_le_bytes());
        tiff[30..32].copy_from_slice(&600u16.to_le_bytes());
        assert_eq!(sniff_dimensions(&tiff), Some((800, 600)));

        // WebP rejected upfront
        assert_eq!(sniff_dimensions(b"RIFF\x24\x00\x00\x00WEBPVP8 0000"), None);
    }
}
