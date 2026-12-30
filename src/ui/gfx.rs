//! High-speed subpixel SDF anti-aliased vector, shadow & gradient renderer directly
//! targeting a persistent 32-bpp DIB framebuffer (`0` per-frame GDI+ heap allocs),
//! with safe GDI+ fallback when called off-buffer.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::{GdiFlush, HDC};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PointF {
    pub x: f32,
    pub y: f32,
}

#[repr(C)]
struct GdiplusStartupInput {
    gdiplus_version: u32,
    debug_event_callback: *mut c_void,
    suppress_background_thread: i32,
    suppress_external_codecs: i32,
}

type FnGdiplusStartup =
    unsafe extern "system" fn(*mut usize, *const GdiplusStartupInput, *mut c_void) -> i32;
type FnCreateFromHDC = unsafe extern "system" fn(HDC, *mut *mut c_void) -> i32;
type FnDeleteGraphics = unsafe extern "system" fn(*mut c_void) -> i32;
type FnSetSmoothingMode = unsafe extern "system" fn(*mut c_void, i32) -> i32;
type FnSetPixelOffsetMode = unsafe extern "system" fn(*mut c_void, i32) -> i32;
type FnSetInterpolationMode = unsafe extern "system" fn(*mut c_void, i32) -> i32;
type FnCreateSolidFill = unsafe extern "system" fn(u32, *mut *mut c_void) -> i32;
type FnCreateLineBrush =
    unsafe extern "system" fn(*const PointF, *const PointF, u32, u32, i32, *mut *mut c_void) -> i32;
type FnDeleteBrush = unsafe extern "system" fn(*mut c_void) -> i32;
type FnCreatePen1 = unsafe extern "system" fn(u32, f32, i32, *mut *mut c_void) -> i32;
type FnDeletePen = unsafe extern "system" fn(*mut c_void) -> i32;
type FnSetPenCap = unsafe extern "system" fn(*mut c_void, i32) -> i32;
type FnSetPenLineJoin = unsafe extern "system" fn(*mut c_void, i32) -> i32;
type FnCreatePath = unsafe extern "system" fn(i32, *mut *mut c_void) -> i32;
type FnDeletePath = unsafe extern "system" fn(*mut c_void) -> i32;
type FnAddPathArc = unsafe extern "system" fn(*mut c_void, f32, f32, f32, f32, f32, f32) -> i32;
type FnClosePathFigure = unsafe extern "system" fn(*mut c_void) -> i32;
type FnFillPath = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) -> i32;
type FnDrawPath = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) -> i32;
type FnFillEllipse = unsafe extern "system" fn(*mut c_void, *mut c_void, f32, f32, f32, f32) -> i32;
type FnDrawEllipse = unsafe extern "system" fn(*mut c_void, *mut c_void, f32, f32, f32, f32) -> i32;
type FnDrawLine = unsafe extern "system" fn(*mut c_void, *mut c_void, f32, f32, f32, f32) -> i32;
type FnDrawArc = unsafe extern "system" fn(*mut c_void, *mut c_void, f32, f32, f32, f32, f32, f32) -> i32;
type FnDrawLines = unsafe extern "system" fn(*mut c_void, *mut c_void, *const PointF, i32) -> i32;
type FnFillPolygon = unsafe extern "system" fn(*mut c_void, *mut c_void, *const PointF, i32, i32) -> i32;
type FnDrawPolygon = unsafe extern "system" fn(*mut c_void, *mut c_void, *const PointF, i32) -> i32;
type FnCreateBitmapFromStream = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
type FnDisposeImage = unsafe extern "system" fn(*mut c_void) -> i32;
type FnDrawImageRect = unsafe extern "system" fn(*mut c_void, *mut c_void, f32, f32, f32, f32) -> i32;
type FnCreateStreamOnHGlobal = unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> i32;

struct GfxApi {
    create_from_hdc: FnCreateFromHDC,
    delete_graphics: FnDeleteGraphics,
    set_smoothing: FnSetSmoothingMode,
    set_pixel_offset: FnSetPixelOffsetMode,
    set_interp: FnSetInterpolationMode,
    create_solid_fill: FnCreateSolidFill,
    create_line_brush: FnCreateLineBrush,
    delete_brush: FnDeleteBrush,
    create_pen: FnCreatePen1,
    delete_pen: FnDeletePen,
    set_start_cap: FnSetPenCap,
    set_end_cap: FnSetPenCap,
    set_line_join: FnSetPenLineJoin,
    create_path: FnCreatePath,
    delete_path: FnDeletePath,
    add_arc: FnAddPathArc,
    close_fig: FnClosePathFigure,
    fill_path: FnFillPath,
    draw_path: FnDrawPath,
    fill_ellipse: FnFillEllipse,
    draw_ellipse: FnDrawEllipse,
    draw_line: FnDrawLine,
    draw_arc: FnDrawArc,
    draw_lines: FnDrawLines,
    fill_polygon: FnFillPolygon,
    draw_polygon: FnDrawPolygon,
    create_bitmap_from_stream: FnCreateBitmapFromStream,
    dispose_image: FnDisposeImage,
    draw_image_rect: FnDrawImageRect,
    create_stream: FnCreateStreamOnHGlobal,
}

unsafe impl Send for GfxApi {}
unsafe impl Sync for GfxApi {}

static GFX: OnceLock<Option<GfxApi>> = OnceLock::new();
static EMBLEM_RAW: OnceLock<Option<(i32, i32, Vec<u32>)>> = OnceLock::new();

const EMBLEM_PNG: &[u8] = include_bytes!("../../assets/lumen_emblem.png");

#[derive(Clone, Copy)]
struct ActiveSurface {
    hdc: usize,
    bits: *mut u32,
    w: i32,
    h: i32,
}

thread_local! {
    static SURFACE: Cell<Option<ActiveSurface>> = const { Cell::new(None) };
    static GDI_DIRTY: Cell<bool> = const { Cell::new(false) };
    static EMBLEM_SCALED: RefCell<Vec<(i32, Vec<u32>)>> = const { RefCell::new(Vec::new()) };
}

pub unsafe fn begin_frame(hdc: HDC, bits: *mut u32, w: i32, h: i32) {
    SURFACE.set(if !bits.is_null() && w > 0 && h > 0 {
        Some(ActiveSurface {
            hdc: hdc as usize,
            bits,
            w,
            h,
        })
    } else {
        None
    });
    GDI_DIRTY.set(false);
}

pub fn end_frame() {
    if GDI_DIRTY.get() {
        unsafe { GdiFlush() };
        GDI_DIRTY.set(false);
    }
    SURFACE.set(None);
}

#[inline(always)]
pub fn mark_gdi_dirty() {
    if SURFACE.get().is_some() {
        GDI_DIRTY.set(true);
    }
}

#[inline(always)]
unsafe fn with_surface<F: FnOnce(&mut [u32], i32, i32)>(hdc: HDC, f: F) -> bool {
    let Some(s) = SURFACE.get() else {
        return false;
    };
    if s.hdc != hdc as usize {
        return false;
    }
    if GDI_DIRTY.get() {
        unsafe { GdiFlush() };
        GDI_DIRTY.set(false);
    }
    let len = (s.w as usize) * (s.h as usize);
    let slice = unsafe { std::slice::from_raw_parts_mut(s.bits, len) };
    f(slice, s.w, s.h);
    true
}

fn gfx_api() -> Option<&'static GfxApi> {
    GFX.get_or_init(|| unsafe {
        let gdi_w: Vec<u16> = "gdiplus.dll\0".encode_utf16().collect();
        let ole_w: Vec<u16> = "ole32.dll\0".encode_utf16().collect();
        let hg = LoadLibraryW(gdi_w.as_ptr());
        let ho = LoadLibraryW(ole_w.as_ptr());
        if hg.is_null() || ho.is_null() {
            return None;
        }
        macro_rules! load {
            ($h:expr, $sym:literal, $ty:ty) => {{
                let p = GetProcAddress($h, concat!($sym, "\0").as_ptr())?;
                std::mem::transmute::<_, $ty>(p)
            }};
        }
        let startup: FnGdiplusStartup = load!(hg, "GdiplusStartup", FnGdiplusStartup);
        let mut token: usize = 0;
        let input = GdiplusStartupInput {
            gdiplus_version: 1,
            debug_event_callback: std::ptr::null_mut(),
            suppress_background_thread: 0,
            suppress_external_codecs: 0,
        };
        if startup(&mut token, &input, std::ptr::null_mut()) != 0 {
            return None;
        }
        Some(GfxApi {
            create_from_hdc: load!(hg, "GdipCreateFromHDC", FnCreateFromHDC),
            delete_graphics: load!(hg, "GdipDeleteGraphics", FnDeleteGraphics),
            set_smoothing: load!(hg, "GdipSetSmoothingMode", FnSetSmoothingMode),
            set_pixel_offset: load!(hg, "GdipSetPixelOffsetMode", FnSetPixelOffsetMode),
            set_interp: load!(hg, "GdipSetInterpolationMode", FnSetInterpolationMode),
            create_solid_fill: load!(hg, "GdipCreateSolidFill", FnCreateSolidFill),
            create_line_brush: load!(hg, "GdipCreateLineBrush", FnCreateLineBrush),
            delete_brush: load!(hg, "GdipDeleteBrush", FnDeleteBrush),
            create_pen: load!(hg, "GdipCreatePen1", FnCreatePen1),
            delete_pen: load!(hg, "GdipDeletePen", FnDeletePen),
            set_start_cap: load!(hg, "GdipSetPenStartCap", FnSetPenCap),
            set_end_cap: load!(hg, "GdipSetPenEndCap", FnSetPenCap),
            set_line_join: load!(hg, "GdipSetPenLineJoin", FnSetPenLineJoin),
            create_path: load!(hg, "GdipCreatePath", FnCreatePath),
            delete_path: load!(hg, "GdipDeletePath", FnDeletePath),
            add_arc: load!(hg, "GdipAddPathArc", FnAddPathArc),
            close_fig: load!(hg, "GdipClosePathFigure", FnClosePathFigure),
            fill_path: load!(hg, "GdipFillPath", FnFillPath),
            draw_path: load!(hg, "GdipDrawPath", FnDrawPath),
            fill_ellipse: load!(hg, "GdipFillEllipse", FnFillEllipse),
            draw_ellipse: load!(hg, "GdipDrawEllipse", FnDrawEllipse),
            draw_line: load!(hg, "GdipDrawLine", FnDrawLine),
            draw_arc: load!(hg, "GdipDrawArc", FnDrawArc),
            draw_lines: load!(hg, "GdipDrawLines", FnDrawLines),
            fill_polygon: load!(hg, "GdipFillPolygon", FnFillPolygon),
            draw_polygon: load!(hg, "GdipDrawPolygon", FnDrawPolygon),
            create_bitmap_from_stream: load!(hg, "GdipCreateBitmapFromStream", FnCreateBitmapFromStream),
            dispose_image: load!(hg, "GdipDisposeImage", FnDisposeImage),
            draw_image_rect: load!(hg, "GdipDrawImageRect", FnDrawImageRect),
            create_stream: load!(ho, "CreateStreamOnHGlobal", FnCreateStreamOnHGlobal),
        })
    })
    .as_ref()
}

pub const fn argb(alpha: u8, clr: u32) -> u32 {
    let r = clr & 0xFF;
    let g = (clr >> 8) & 0xFF;
    let b = (clr >> 16) & 0xFF;
    ((alpha as u32) << 24) | (r << 16) | (g << 8) | b
}

#[inline(always)]
const fn colorref_to_opaque_bgra(clr: u32) -> u32 {
    let r = clr & 0xFF;
    let g = (clr >> 8) & 0xFF;
    let b = (clr >> 16) & 0xFF;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

#[inline(always)]
fn blend_argb_u8(dst: u32, src_rgb: u32, sa: u32) -> u32 {
    if sa == 0 {
        return dst;
    }
    if sa >= 255 {
        return 0xFF00_0000 | src_rgb;
    }
    let inv = 255 - sa;
    let sr = (src_rgb >> 16) & 0xFF;
    let sg = (src_rgb >> 8) & 0xFF;
    let sb = src_rgb & 0xFF;
    let dr = (dst >> 16) & 0xFF;
    let dg = (dst >> 8) & 0xFF;
    let db = dst & 0xFF;
    let rr = (sr * sa + dr * inv + 127) / 255;
    let gg = (sg * sa + dg * inv + 127) / 255;
    let bb = (sb * sa + db * inv + 127) / 255;
    0xFF00_0000 | (rr << 16) | (gg << 8) | bb
}

#[inline(always)]
fn blend_argb_cov(dst: u32, src_argb: u32, cov: f32) -> u32 {
    let base_a = src_argb >> 24;
    if base_a == 0 || cov <= 0.002 {
        return dst;
    }
    let sa = if cov >= 0.998 {
        base_a
    } else {
        (base_a as f32 * cov + 0.5) as u32
    };
    blend_argb_u8(dst, src_argb & 0x00FF_FFFF, sa)
}

#[inline(always)]
fn blend_premul(dst: u32, src_premul: u32) -> u32 {
    let sa = src_premul >> 24;
    if sa == 0 {
        return dst;
    }
    if sa == 255 {
        return src_premul;
    }
    let inv = 255 - sa;
    let sr = (src_premul >> 16) & 0xFF;
    let sg = (src_premul >> 8) & 0xFF;
    let sb = src_premul & 0xFF;
    let dr = (dst >> 16) & 0xFF;
    let dg = (dst >> 8) & 0xFF;
    let db = dst & 0xFF;
    let rr = (sr + (dr * inv + 127) / 255).min(255);
    let gg = (sg + (dg * inv + 127) / 255).min(255);
    let bb = (sb + (db * inv + 127) / 255).min(255);
    0xFF00_0000 | (rr << 16) | (gg << 8) | bb
}

#[inline(always)]
fn lerp_argb(c1: u32, c2: u32, t: f32) -> u32 {
    let u = t.clamp(0.0, 1.0);
    let ch = |a: u32, b: u32, sh: u32| -> u32 {
        let va = ((a >> sh) & 0xFF) as f32;
        let vb = ((b >> sh) & 0xFF) as f32;
        (va + (vb - va) * u).round().clamp(0.0, 255.0) as u32
    };
    (ch(c1, c2, 24) << 24) | (ch(c1, c2, 16) << 16) | (ch(c1, c2, 8) << 8) | ch(c1, c2, 0)
}

#[inline(always)]
fn dist_sq_pt_seg(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let vx = bx - ax;
    let vy = by - ay;
    let wx = px - ax;
    let wy = py - ay;
    let len2 = vx * vx + vy * vy;
    if len2 <= 1e-6 {
        return wx * wx + wy * wy;
    }
    let t = ((wx * vx + wy * vy) / len2).clamp(0.0, 1.0);
    let dx = px - (ax + t * vx);
    let dy = py - (ay + t * vy);
    dx * dx + dy * dy
}

#[inline(always)]
fn box_sdf(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - hx + r;
    let qy = (py - cy).abs() - hy + r;
    if qx <= 0.0 && qy <= 0.0 {
        return qx.max(qy) - r;
    }
    if qx <= 0.0 {
        return qy - r;
    }
    if qy <= 0.0 {
        return qx - r;
    }
    (qx * qx + qy * qy).sqrt() - r
}

/// Fast zero-handle direct framebuffer fill when `SURFACE` matches `hdc`.
pub unsafe fn fill_rect_fast(hdc: HDC, r: &RECT, colorref: u32) -> bool {
    let bgra = colorref_to_opaque_bgra(colorref);
    unsafe {
        with_surface(hdc, |buf, w, h| {
            let x0 = r.left.max(0);
            let y0 = r.top.max(0);
            let x1 = r.right.min(w);
            let y1 = r.bottom.min(h);
            if x0 >= x1 || y0 >= y1 {
                return;
            }
            for y in y0..y1 {
                let row = (y as usize) * (w as usize);
                buf[row + x0 as usize..row + x1 as usize].fill(bgra);
            }
        })
    }
}

pub unsafe fn round_rect_aa(
    hdc: HDC,
    r: &RECT,
    fill_argb: u32,
    border_argb: u32,
    border_w: f32,
    radius: f32,
) -> bool {
    let w = (r.right - r.left) as f32;
    let h = (r.bottom - r.top) as f32;
    if w <= 1.0 || h <= 1.0 {
        return false;
    }
    let has_fill = (fill_argb >> 24) > 0;
    let has_border = (border_argb >> 24) > 0 && border_w > 0.0;
    if !has_fill && !has_border {
        return true;
    }
    let handled = unsafe {
        with_surface(hdc, |buf, sw, sh| {
            let hx = w * 0.5;
            let hy = h * 0.5;
            let rr = radius.min(hx).min(hy).max(0.5);
            let cx = r.left as f32 + hx;
            let cy = r.top as f32 + hy;
            let pad = 2;
            let x0 = (r.left - pad).max(0);
            let y0 = (r.top - pad).max(0);
            let x1 = (r.right + pad).min(sw);
            let y1 = (r.bottom + pad).min(sh);
            if x0 >= x1 || y0 >= y1 {
                return;
            }
            let solid_fill_u32 = 0xFF00_0000 | (fill_argb & 0x00FF_FFFF);
            let is_opaque_fill = (fill_argb >> 24) == 255;
            let fill_rgb = fill_argb & 0x00FF_FFFF;
            let fill_a = fill_argb >> 24;
            let bw = if has_border { border_w } else { 0.0 };
            let flat_inset = rr.ceil() as i32 + bw.ceil() as i32 + 1;
            let flat_x0 = (r.left + flat_inset).max(x0);
            let flat_x1 = (r.right - flat_inset).min(x1);
            let flat_y0 = (r.top + flat_inset).max(y0);
            let flat_y1 = (r.bottom - flat_inset).min(y1);

            for y in y0..y1 {
                let row = (y as usize) * (sw as usize);
                let in_flat_y = y >= flat_y0 && y < flat_y1 && flat_x0 < flat_x1;
                if in_flat_y {
                    let py = y as f32 + 0.5;
                    for x in x0..flat_x0 {
                        paint_rr_px(
                            &mut buf[row + x as usize],
                            x as f32 + 0.5,
                            py,
                            cx,
                            cy,
                            hx,
                            hy,
                            rr,
                            has_fill,
                            fill_argb,
                            has_border,
                            border_argb,
                            bw,
                        );
                    }
                    if has_fill {
                        if is_opaque_fill {
                            buf[row + flat_x0 as usize..row + flat_x1 as usize].fill(solid_fill_u32);
                        } else {
                            for px in &mut buf[row + flat_x0 as usize..row + flat_x1 as usize] {
                                *px = blend_argb_u8(*px, fill_rgb, fill_a);
                            }
                        }
                    }
                    for x in flat_x1..x1 {
                        paint_rr_px(
                            &mut buf[row + x as usize],
                            x as f32 + 0.5,
                            py,
                            cx,
                            cy,
                            hx,
                            hy,
                            rr,
                            has_fill,
                            fill_argb,
                            has_border,
                            border_argb,
                            bw,
                        );
                    }
                } else {
                    let py = y as f32 + 0.5;
                    for x in x0..x1 {
                        paint_rr_px(
                            &mut buf[row + x as usize],
                            x as f32 + 0.5,
                            py,
                            cx,
                            cy,
                            hx,
                            hy,
                            rr,
                            has_fill,
                            fill_argb,
                            has_border,
                            border_argb,
                            bw,
                        );
                    }
                }
            }
        })
    };
    if handled {
        return true;
    }

    unsafe {
        with_graphics(hdc, |api, g| {
            let path = make_round_path(api, r.left as f32, r.top as f32, w, h, radius);
            if path.is_null() {
                return;
            }
            if has_fill {
                let mut brush: *mut c_void = std::ptr::null_mut();
                if (api.create_solid_fill)(fill_argb, &mut brush) == 0 && !brush.is_null() {
                    (api.fill_path)(g, brush, path);
                    (api.delete_brush)(brush);
                }
            }
            if has_border {
                let inset = (border_w * 0.5).max(0.5);
                let bpath = if (w - border_w) > 2.0 && (h - border_w) > 2.0 {
                    make_round_path(
                        api,
                        r.left as f32 + inset,
                        r.top as f32 + inset,
                        w - border_w,
                        h - border_w,
                        (radius - inset).max(0.5),
                    )
                } else {
                    std::ptr::null_mut()
                };
                let pen = make_round_pen(api, border_argb, border_w);
                if !pen.is_null() {
                    let target = if !bpath.is_null() { bpath } else { path };
                    (api.draw_path)(g, pen, target);
                    (api.delete_pen)(pen);
                }
                if !bpath.is_null() {
                    (api.delete_path)(bpath);
                }
            }
            (api.delete_path)(path);
        })
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn paint_rr_px(
    dst: &mut u32,
    px: f32,
    py: f32,
    cx: f32,
    cy: f32,
    hx: f32,
    hy: f32,
    rr: f32,
    has_fill: bool,
    fill_argb: u32,
    has_border: bool,
    border_argb: u32,
    bw: f32,
) {
    let d = box_sdf(px, py, cx, cy, hx, hy, rr);
    if d >= 0.5 {
        return;
    }
    if has_fill {
        let cov = (0.5 - d).clamp(0.0, 1.0);
        *dst = blend_argb_cov(*dst, fill_argb, cov);
    }
    if has_border && d > -(bw + 0.5) {
        let outer = (0.5 - d).clamp(0.0, 1.0);
        let inner = (0.5 - (d + bw)).clamp(0.0, 1.0);
        let bc = outer - inner;
        if bc > 0.004 {
            *dst = blend_argb_cov(*dst, border_argb, bc);
        }
    }
}

/// Fast macOS-style continuous soft ambient drop shadow around a card or floating panel.
pub unsafe fn drop_shadow_aa(hdc: HDC, r: &RECT, radius: f32) {
    let handled = unsafe {
        with_surface(hdc, |buf, sw, sh| {
            let spread = 8i32;
            let y_off = 2.0f32;
            let x0 = (r.left - spread).max(0);
            let y0 = (r.top - spread + 2).max(0);
            let x1 = (r.right + spread).min(sw);
            let y1 = (r.bottom + spread + 2).min(sh);
            if x0 >= x1 || y0 >= y1 {
                return;
            }
            let w = (r.right - r.left) as f32;
            let h = (r.bottom - r.top) as f32;
            let hx = w * 0.5;
            let hy = h * 0.5;
            let rr = radius.min(hx).min(hy).max(0.5);
            let cx = r.left as f32 + hx;
            let cy = r.top as f32 + hy + y_off;
            let ir = radius.ceil() as i32 + 2;
            let skip_x0 = (r.left + ir).max(x0);
            let skip_x1 = (r.right - ir).min(x1);
            let skip_y0 = (r.top + ir + 2).max(y0);
            let skip_y1 = (r.bottom - ir + 2).min(y1);

            let shadow_px = |px_slot: &mut u32, fx: f32, py: f32| {
                let d = box_sdf(fx, py, cx, cy, hx, hy, rr);
                if d > 0.0 && d < 8.0 {
                    let t = 1.0 - d * 0.125;
                    let sa = (t * t * 56.1 + 0.5) as u32;
                    if sa > 0 {
                        *px_slot = blend_argb_u8(*px_slot, 0, sa);
                    }
                }
            };

            for y in y0..y1 {
                let row = (y as usize) * (sw as usize);
                let py = y as f32 + 0.5;
                let skip_mid = y >= skip_y0 && y < skip_y1 && skip_x0 < skip_x1;
                if skip_mid {
                    for x in x0..skip_x0 {
                        shadow_px(&mut buf[row + x as usize], x as f32 + 0.5, py);
                    }
                    for x in skip_x1..x1 {
                        shadow_px(&mut buf[row + x as usize], x as f32 + 0.5, py);
                    }
                } else {
                    for x in x0..x1 {
                        shadow_px(&mut buf[row + x as usize], x as f32 + 0.5, py);
                    }
                }
            }
        })
    };
    if handled {
        return;
    }

    let layers = [(6i32, 12u8), (2, 30)];
    unsafe {
        with_graphics(hdc, |api, g| {
            for (expand, alpha) in layers {
                let path = make_round_path(
                    api,
                    (r.left - expand) as f32,
                    (r.top - expand / 2 + 2) as f32,
                    (r.right - r.left + expand * 2) as f32,
                    (r.bottom - r.top + expand * 2) as f32,
                    radius + expand as f32,
                );
                if !path.is_null() {
                    let mut brush: *mut c_void = std::ptr::null_mut();
                    if (api.create_solid_fill)((alpha as u32) << 24, &mut brush) == 0 && !brush.is_null() {
                        (api.fill_path)(g, brush, path);
                        (api.delete_brush)(brush);
                    }
                    (api.delete_path)(path);
                }
            }
        });
    }
}

pub unsafe fn gradient_round_rect_aa(
    hdc: HDC,
    r: &RECT,
    top_argb: u32,
    bot_argb: u32,
    border_argb: u32,
    border_w: f32,
    radius: f32,
) -> bool {
    let w = (r.right - r.left) as f32;
    let h = (r.bottom - r.top) as f32;
    if w <= 1.0 || h <= 1.0 {
        return false;
    }
    let has_border = (border_argb >> 24) > 0 && border_w > 0.0;
    let handled = unsafe {
        with_surface(hdc, |buf, sw, sh| {
            let hx = w * 0.5;
            let hy = h * 0.5;
            let rr = radius.min(hx).min(hy).max(0.5);
            let cx = r.left as f32 + hx;
            let cy = r.top as f32 + hy;
            let pad = 2;
            let x0 = (r.left - pad).max(0);
            let y0 = (r.top - pad).max(0);
            let x1 = (r.right + pad).min(sw);
            let y1 = (r.bottom + pad).min(sh);
            let flat_inset = rr.ceil() as i32 + (if has_border { border_w.ceil() as i32 } else { 0 }) + 1;
            let flat_x0 = (r.left + flat_inset).max(x0);
            let flat_x1 = (r.right - flat_inset).min(x1);
            let flat_y0 = (r.top + flat_inset).max(y0);
            let flat_y1 = (r.bottom - flat_inset).min(y1);
            for y in y0..y1 {
                let py = y as f32 + 0.5;
                let t = ((py - r.top as f32) / h).clamp(0.0, 1.0);
                let fill = lerp_argb(top_argb, bot_argb, t);
                let row = (y as usize) * (sw as usize);
                if y >= flat_y0 && y < flat_y1 && flat_x0 < flat_x1 {
                    for x in x0..flat_x0 {
                        paint_rr_px(
                            &mut buf[row + x as usize],
                            x as f32 + 0.5,
                            py,
                            cx,
                            cy,
                            hx,
                            hy,
                            rr,
                            true,
                            fill,
                            has_border,
                            border_argb,
                            border_w,
                        );
                    }
                    let fa = fill >> 24;
                    if fa == 255 {
                        buf[row + flat_x0 as usize..row + flat_x1 as usize]
                            .fill(0xFF00_0000 | (fill & 0x00FF_FFFF));
                    } else if fa > 0 {
                        let frgb = fill & 0x00FF_FFFF;
                        for px in &mut buf[row + flat_x0 as usize..row + flat_x1 as usize] {
                            *px = blend_argb_u8(*px, frgb, fa);
                        }
                    }
                    for x in flat_x1..x1 {
                        paint_rr_px(
                            &mut buf[row + x as usize],
                            x as f32 + 0.5,
                            py,
                            cx,
                            cy,
                            hx,
                            hy,
                            rr,
                            true,
                            fill,
                            has_border,
                            border_argb,
                            border_w,
                        );
                    }
                } else {
                    for x in x0..x1 {
                        paint_rr_px(
                            &mut buf[row + x as usize],
                            x as f32 + 0.5,
                            py,
                            cx,
                            cy,
                            hx,
                            hy,
                            rr,
                            true,
                            fill,
                            has_border,
                            border_argb,
                            border_w,
                        );
                    }
                }
            }
        })
    };
    if handled {
        return true;
    }

    unsafe {
        with_graphics(hdc, |api, g| {
            let path = make_round_path(api, r.left as f32, r.top as f32, w, h, radius);
            if path.is_null() {
                return;
            }
            let p1 = PointF { x: r.left as f32, y: r.top as f32 };
            let p2 = PointF { x: r.left as f32, y: r.bottom as f32 };
            let mut brush: *mut c_void = std::ptr::null_mut();
            if (api.create_line_brush)(&p1, &p2, top_argb, bot_argb, 3, &mut brush) == 0
                && !brush.is_null()
            {
                (api.fill_path)(g, brush, path);
                (api.delete_brush)(brush);
            }
            if has_border {
                let pen = make_round_pen(api, border_argb, border_w);
                if !pen.is_null() {
                    (api.draw_path)(g, pen, path);
                    (api.delete_pen)(pen);
                }
            }
            (api.delete_path)(path);
        })
    }
}

pub unsafe fn draw_line_aa(hdc: HDC, x1: f32, y1: f32, x2: f32, y2: f32, width: f32, argb_clr: u32) {
    if (argb_clr >> 24) == 0 {
        return;
    }
    let hw = (width * 0.5).max(0.45);
    let max_d2 = (hw + 0.5) * (hw + 0.5);
    let handled = unsafe {
        with_surface(hdc, |buf, sw, sh| {
            let pad = hw + 1.5;
            let bx0 = (x1.min(x2) - pad).floor().max(0.0) as i32;
            let by0 = (y1.min(y2) - pad).floor().max(0.0) as i32;
            let bx1 = ((x1.max(x2) + pad).ceil() as i32).min(sw);
            let by1 = ((y1.max(y2) + pad).ceil() as i32).min(sh);
            for y in by0..by1 {
                let row = (y as usize) * (sw as usize);
                let py = y as f32 + 0.5;
                for x in bx0..bx1 {
                    let d2 = dist_sq_pt_seg(x as f32 + 0.5, py, x1, y1, x2, y2);
                    if d2 < max_d2 {
                        let cov = (0.5 - (d2.sqrt() - hw)).clamp(0.0, 1.0);
                        buf[row + x as usize] = blend_argb_cov(buf[row + x as usize], argb_clr, cov);
                    }
                }
            }
        })
    };
    if handled {
        return;
    }

    unsafe {
        with_graphics(hdc, |api, g| {
            let pen = make_round_pen(api, argb_clr, width);
            if !pen.is_null() {
                (api.draw_line)(g, pen, x1, y1, x2, y2);
                (api.delete_pen)(pen);
            }
        });
    }
}

pub unsafe fn draw_arc_aa(
    hdc: HDC,
    cx: f32,
    cy: f32,
    r: f32,
    start_deg: f32,
    sweep_deg: f32,
    width: f32,
    argb_clr: u32,
) {
    if r <= 0.5 {
        return;
    }
    let hw = (width * 0.5).max(0.45);
    let handled = unsafe {
        with_surface(hdc, |buf, sw, sh| {
            let pad = r + hw + 2.0;
            let bx0 = (cx - pad).floor().max(0.0) as i32;
            let by0 = (cy - pad).floor().max(0.0) as i32;
            let bx1 = ((cx + pad).ceil() as i32).min(sw);
            let by1 = ((cy + pad).ceil() as i32).min(sh);
            let full = sweep_deg.abs() >= 359.5;
            let s_norm = start_deg.rem_euclid(360.0);
            let swp = sweep_deg.clamp(-360.0, 360.0);
            let a0 = s_norm.to_radians();
            let a1 = (s_norm + swp).to_radians();
            let p0x = cx + r * a0.cos();
            let p0y = cy + r * a0.sin();
            let p1x = cx + r * a1.cos();
            let p1y = cy + r * a1.sin();
            let r_min2 = (r - hw - 1.5).max(0.0).powi(2);
            let r_max2 = (r + hw + 1.5).powi(2);

            for y in by0..by1 {
                let row = (y as usize) * (sw as usize);
                let dy = y as f32 + 0.5 - cy;
                for x in bx0..bx1 {
                    let dx = x as f32 + 0.5 - cx;
                    let d2 = dx * dx + dy * dy;
                    if d2 < r_min2 || d2 > r_max2 {
                        continue;
                    }
                    let dist = if full {
                        (d2.sqrt() - r).abs() - hw
                    } else {
                        let ang = dy.atan2(dx).to_degrees().rem_euclid(360.0);
                        let rel = if swp >= 0.0 {
                            (ang - s_norm).rem_euclid(360.0) <= swp
                        } else {
                            (s_norm - ang).rem_euclid(360.0) <= -swp
                        };
                        if rel {
                            (d2.sqrt() - r).abs() - hw
                        } else {
                            let e0 = ((x as f32 + 0.5 - p0x).powi(2) + (y as f32 + 0.5 - p0y).powi(2)).sqrt();
                            let e1 = ((x as f32 + 0.5 - p1x).powi(2) + (y as f32 + 0.5 - p1y).powi(2)).sqrt();
                            e0.min(e1) - hw
                        }
                    };
                    if dist < 0.5 {
                        let cov = (0.5 - dist).clamp(0.0, 1.0);
                        buf[row + x as usize] = blend_argb_cov(buf[row + x as usize], argb_clr, cov);
                    }
                }
            }
        })
    };
    if handled {
        return;
    }

    unsafe {
        with_graphics(hdc, |api, g| {
            let pen = make_round_pen(api, argb_clr, width);
            if !pen.is_null() {
                (api.draw_arc)(g, pen, cx - r, cy - r, r * 2.0, r * 2.0, start_deg, sweep_deg);
                (api.delete_pen)(pen);
            }
        });
    }
}

pub unsafe fn fill_circle_aa(hdc: HDC, cx: f32, cy: f32, r: f32, argb_clr: u32) {
    if r <= 0.5 || (argb_clr >> 24) == 0 {
        return;
    }
    let inner_r2 = (r - 0.5).max(0.0) * (r - 0.5).max(0.0);
    let outer_r2 = (r + 0.5) * (r + 0.5);
    let handled = unsafe {
        with_surface(hdc, |buf, sw, sh| {
            let pad = r + 1.5;
            let bx0 = (cx - pad).floor().max(0.0) as i32;
            let by0 = (cy - pad).floor().max(0.0) as i32;
            let bx1 = ((cx + pad).ceil() as i32).min(sw);
            let by1 = ((cy + pad).ceil() as i32).min(sh);
            for y in by0..by1 {
                let row = (y as usize) * (sw as usize);
                let dy = y as f32 + 0.5 - cy;
                let dy2 = dy * dy;
                for x in bx0..bx1 {
                    let dx = x as f32 + 0.5 - cx;
                    let d2 = dx * dx + dy2;
                    if d2 >= outer_r2 {
                        continue;
                    }
                    if d2 <= inner_r2 {
                        buf[row + x as usize] = blend_argb_u8(buf[row + x as usize], argb_clr & 0x00FF_FFFF, argb_clr >> 24);
                    } else {
                        let cov = (0.5 - (d2.sqrt() - r)).clamp(0.0, 1.0);
                        buf[row + x as usize] = blend_argb_cov(buf[row + x as usize], argb_clr, cov);
                    }
                }
            }
        })
    };
    if handled {
        return;
    }

    unsafe {
        with_graphics(hdc, |api, g| {
            let mut brush: *mut c_void = std::ptr::null_mut();
            if (api.create_solid_fill)(argb_clr, &mut brush) == 0 && !brush.is_null() {
                (api.fill_ellipse)(g, brush, cx - r, cy - r, r * 2.0, r * 2.0);
                (api.delete_brush)(brush);
            }
        });
    }
}

pub unsafe fn stroke_circle_aa(hdc: HDC, cx: f32, cy: f32, r: f32, width: f32, argb_clr: u32) {
    if r <= 0.5 || (argb_clr >> 24) == 0 {
        return;
    }
    let hw = (width * 0.5).max(0.45);
    let r_min = (r - hw - 0.5).max(0.0);
    let r_max = r + hw + 0.5;
    let r_min2 = r_min * r_min;
    let r_max2 = r_max * r_max;
    let handled = unsafe {
        with_surface(hdc, |buf, sw, sh| {
            let pad = r_max + 1.0;
            let bx0 = (cx - pad).floor().max(0.0) as i32;
            let by0 = (cy - pad).floor().max(0.0) as i32;
            let bx1 = ((cx + pad).ceil() as i32).min(sw);
            let by1 = ((cy + pad).ceil() as i32).min(sh);
            for y in by0..by1 {
                let row = (y as usize) * (sw as usize);
                let dy = y as f32 + 0.5 - cy;
                let dy2 = dy * dy;
                for x in bx0..bx1 {
                    let dx = x as f32 + 0.5 - cx;
                    let d2 = dx * dx + dy2;
                    if d2 < r_min2 || d2 > r_max2 {
                        continue;
                    }
                    let d = (d2.sqrt() - r).abs() - hw;
                    if d < 0.5 {
                        let cov = (0.5 - d).clamp(0.0, 1.0);
                        buf[row + x as usize] = blend_argb_cov(buf[row + x as usize], argb_clr, cov);
                    }
                }
            }
        })
    };
    if handled {
        return;
    }

    unsafe {
        with_graphics(hdc, |api, g| {
            let pen = make_round_pen(api, argb_clr, width);
            if !pen.is_null() {
                (api.draw_ellipse)(g, pen, cx - r, cy - r, r * 2.0, r * 2.0);
                (api.delete_pen)(pen);
            }
        });
    }
}

pub unsafe fn draw_polyline_aa(hdc: HDC, pts: &[PointF], width: f32, argb_clr: u32) {
    if pts.len() < 2 {
        return;
    }
    let hw = (width * 0.5).max(0.45);
    let handled = unsafe {
        with_surface(hdc, |buf, sw, sh| {
            let mut minx = pts[0].x;
            let mut maxx = pts[0].x;
            let mut miny = pts[0].y;
            let mut maxy = pts[0].y;
            for p in &pts[1..] {
                minx = minx.min(p.x);
                maxx = maxx.max(p.x);
                miny = miny.min(p.y);
                maxy = maxy.max(p.y);
            }
            let pad = hw + 1.5;
            let bx0 = (minx - pad).floor().max(0.0) as i32;
            let by0 = (miny - pad).floor().max(0.0) as i32;
            let bx1 = ((maxx + pad).ceil() as i32).min(sw);
            let by1 = ((maxy + pad).ceil() as i32).min(sh);
            for y in by0..by1 {
                let row = (y as usize) * (sw as usize);
                let py = y as f32 + 0.5;
                for x in bx0..bx1 {
                    let px = x as f32 + 0.5;
                    let mut best2 = f32::MAX;
                    for seg in pts.windows(2) {
                        best2 = best2.min(dist_sq_pt_seg(px, py, seg[0].x, seg[0].y, seg[1].x, seg[1].y));
                    }
                    let d = best2.sqrt() - hw;
                    if d < 0.5 {
                        let cov = (0.5 - d).clamp(0.0, 1.0);
                        buf[row + x as usize] = blend_argb_cov(buf[row + x as usize], argb_clr, cov);
                    }
                }
            }
        })
    };
    if handled {
        return;
    }

    unsafe {
        with_graphics(hdc, |api, g| {
            let pen = make_round_pen(api, argb_clr, width);
            if !pen.is_null() {
                (api.draw_lines)(g, pen, pts.as_ptr(), pts.len() as i32);
                (api.delete_pen)(pen);
            }
        });
    }
}

pub unsafe fn fill_poly_aa(hdc: HDC, pts: &[PointF], argb_clr: u32) {
    if pts.len() < 3 {
        return;
    }
    let handled = unsafe {
        with_surface(hdc, |buf, sw, sh| {
            let mut minx = pts[0].x;
            let mut maxx = pts[0].x;
            let mut miny = pts[0].y;
            let mut maxy = pts[0].y;
            for p in &pts[1..] {
                minx = minx.min(p.x);
                maxx = maxx.max(p.x);
                miny = miny.min(p.y);
                maxy = maxy.max(p.y);
            }
            let bx0 = (minx - 1.5).floor().max(0.0) as i32;
            let by0 = (miny - 1.5).floor().max(0.0) as i32;
            let bx1 = ((maxx + 1.5).ceil() as i32).min(sw);
            let by1 = ((maxy + 1.5).ceil() as i32).min(sh);
            let n = pts.len();
            for y in by0..by1 {
                let row = (y as usize) * (sw as usize);
                let py = y as f32 + 0.5;
                for x in bx0..bx1 {
                    let px = x as f32 + 0.5;
                    let mut inside = false;
                    let mut min2 = f32::MAX;
                    let mut j = n - 1;
                    for i in 0..n {
                        let a = pts[j];
                        let b = pts[i];
                        if ((a.y > py) != (b.y > py))
                            && (px < (b.x - a.x) * (py - a.y) / (b.y - a.y) + a.x)
                        {
                            inside = !inside;
                        }
                        min2 = min2.min(dist_sq_pt_seg(px, py, a.x, a.y, b.x, b.y));
                        j = i;
                    }
                    let sd = if inside { -min2.sqrt() } else { min2.sqrt() };
                    if sd < 0.5 {
                        let cov = (0.5 - sd).clamp(0.0, 1.0);
                        buf[row + x as usize] = blend_argb_cov(buf[row + x as usize], argb_clr, cov);
                    }
                }
            }
        })
    };
    if handled {
        return;
    }

    unsafe {
        with_graphics(hdc, |api, g| {
            let mut brush: *mut c_void = std::ptr::null_mut();
            if (api.create_solid_fill)(argb_clr, &mut brush) == 0 && !brush.is_null() {
                (api.fill_polygon)(g, brush, pts.as_ptr(), pts.len() as i32, 0);
                (api.delete_brush)(brush);
            }
        });
    }
}

pub unsafe fn draw_poly_aa(hdc: HDC, pts: &[PointF], width: f32, argb_clr: u32) {
    if pts.len() < 3 {
        return;
    }
    let hw = (width * 0.5).max(0.45);
    let handled = unsafe {
        with_surface(hdc, |buf, sw, sh| {
            let mut minx = pts[0].x;
            let mut maxx = pts[0].x;
            let mut miny = pts[0].y;
            let mut maxy = pts[0].y;
            for p in &pts[1..] {
                minx = minx.min(p.x);
                maxx = maxx.max(p.x);
                miny = miny.min(p.y);
                maxy = maxy.max(p.y);
            }
            let pad = hw + 1.5;
            let bx0 = (minx - pad).floor().max(0.0) as i32;
            let by0 = (miny - pad).floor().max(0.0) as i32;
            let bx1 = ((maxx + pad).ceil() as i32).min(sw);
            let by1 = ((maxy + pad).ceil() as i32).min(sh);
            let n = pts.len();
            for y in by0..by1 {
                let row = (y as usize) * (sw as usize);
                let py = y as f32 + 0.5;
                for x in bx0..bx1 {
                    let px = x as f32 + 0.5;
                    let mut best2 = f32::MAX;
                    let mut j = n - 1;
                    for i in 0..n {
                        best2 = best2.min(dist_sq_pt_seg(px, py, pts[j].x, pts[j].y, pts[i].x, pts[i].y));
                        j = i;
                    }
                    let d = best2.sqrt() - hw;
                    if d < 0.5 {
                        let cov = (0.5 - d).clamp(0.0, 1.0);
                        buf[row + x as usize] = blend_argb_cov(buf[row + x as usize], argb_clr, cov);
                    }
                }
            }
        })
    };
    if handled {
        return;
    }

    unsafe {
        with_graphics(hdc, |api, g| {
            let pen = make_round_pen(api, argb_clr, width);
            if !pen.is_null() {
                (api.draw_polygon)(g, pen, pts.as_ptr(), pts.len() as i32);
                (api.delete_pen)(pen);
            }
        });
    }
}

unsafe fn with_graphics<F: FnOnce(&GfxApi, *mut c_void)>(hdc: HDC, f: F) -> bool {
    let Some(api) = gfx_api() else {
        return false;
    };
    let mut g: *mut c_void = std::ptr::null_mut();
    unsafe {
        if (api.create_from_hdc)(hdc, &mut g) != 0 || g.is_null() {
            return false;
        }
        (api.set_smoothing)(g, 4);
        (api.set_pixel_offset)(g, 4);
        (api.set_interp)(g, 3);
        f(api, g);
        (api.delete_graphics)(g);
    }
    true
}

unsafe fn make_round_path(api: &GfxApi, x: f32, y: f32, w: f32, h: f32, r: f32) -> *mut c_void {
    let mut path: *mut c_void = std::ptr::null_mut();
    if unsafe { (api.create_path)(0, &mut path) } != 0 || path.is_null() {
        return std::ptr::null_mut();
    }
    let rr = r.min(w * 0.5).min(h * 0.5).max(0.5);
    let d = rr * 2.0;
    unsafe {
        (api.add_arc)(path, x, y, d, d, 180.0, 90.0);
        (api.add_arc)(path, x + w - d, y, d, d, 270.0, 90.0);
        (api.add_arc)(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
        (api.add_arc)(path, x, y + h - d, d, d, 90.0, 90.0);
        (api.close_fig)(path);
    }
    path
}

unsafe fn make_round_pen(api: &GfxApi, argb_clr: u32, width: f32) -> *mut c_void {
    let mut pen: *mut c_void = std::ptr::null_mut();
    unsafe {
        if (api.create_pen)(argb_clr, width, 2, &mut pen) == 0 && !pen.is_null() {
            (api.set_start_cap)(pen, 2);
            (api.set_end_cap)(pen, 2);
            (api.set_line_join)(pen, 2);
        }
    }
    pen
}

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

fn paeth_pred(a: u8, b: u8, c: u8) -> u8 {
    let p = a as i32 + b as i32 - c as i32;
    let pa = (p - a as i32).abs();
    let pb = (p - b as i32).abs();
    let pc = (p - c as i32).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// Decodes embedded `EMBLEM_PNG` purely in Rust via `miniz_oxide` (zero GDI+/COM load on cold start).
fn decode_png_premul(png: &[u8]) -> Option<(i32, i32, Vec<u32>)> {
    if png.len() < 8 || &png[..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let mut pos = 8usize;
    let mut w = 0usize;
    let mut h = 0usize;
    let mut color_type = 0u8;
    let mut idat = Vec::with_capacity(png.len());
    while pos + 12 <= png.len() {
        let len = u32::from_be_bytes([png[pos], png[pos + 1], png[pos + 2], png[pos + 3]]) as usize;
        let kind = &png[pos + 4..pos + 8];
        let payload_start = pos + 8;
        let payload_end = payload_start.checked_add(len)?;
        if payload_end + 4 > png.len() {
            return None;
        }
        let payload = &png[payload_start..payload_end];
        if kind == b"IHDR" && len >= 13 {
            w = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]) as usize;
            h = u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]) as usize;
            color_type = payload[9];
            if payload[8] != 8 || payload[10] != 0 || payload[11] != 0 || payload[12] != 0 {
                return None;
            }
        } else if kind == b"IDAT" {
            idat.extend_from_slice(payload);
        } else if kind == b"IEND" {
            break;
        }
        pos = payload_end + 4;
    }
    let bpp = match color_type {
        6 => 4usize,
        2 => 3usize,
        _ => return None,
    };
    if w == 0 || h == 0 || w > 512 || h > 512 {
        return None;
    }
    let raw = miniz_oxide::inflate::decompress_to_vec_zlib(&idat).ok()?;
    let stride = w * bpp;
    if raw.len() < h * (stride + 1) {
        return None;
    }
    let mut prev = vec![0u8; stride];
    let mut cur = vec![0u8; stride];
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        let row = &raw[y * (stride + 1)..(y + 1) * (stride + 1)];
        let ftype = row[0];
        let src = &row[1..];
        for x in 0..stride {
            let a = if x >= bpp { cur[x - bpp] } else { 0 };
            let b = prev[x];
            let c = if x >= bpp { prev[x - bpp] } else { 0 };
            cur[x] = match ftype {
                0 => src[x],
                1 => src[x].wrapping_add(a),
                2 => src[x].wrapping_add(b),
                3 => src[x].wrapping_add(((a as u16 + b as u16) >> 1) as u8),
                4 => src[x].wrapping_add(paeth_pred(a, b, c)),
                _ => return None,
            };
        }
        for x in 0..w {
            let i = x * bpp;
            let (r, g, b, a) = if bpp == 4 {
                (cur[i] as u32, cur[i + 1] as u32, cur[i + 2] as u32, cur[i + 3] as u32)
            } else {
                (cur[i] as u32, cur[i + 1] as u32, cur[i + 2] as u32, 255u32)
            };
            let pr = (r * a + 127) / 255;
            let pg = (g * a + 127) / 255;
            let pb = (b * a + 127) / 255;
            out.push((a << 24) | (pr << 16) | (pg << 8) | pb);
        }
        prev.copy_from_slice(&cur);
    }
    Some((w as i32, h as i32, out))
}

/// Decodes `EMBLEM_PNG` once purely in Rust into premultiplied BGRA `[u32]` pixels.
fn emblem_raw() -> Option<&'static (i32, i32, Vec<u32>)> {
    EMBLEM_RAW
        .get_or_init(|| decode_png_premul(EMBLEM_PNG))
        .as_ref()
}

fn resample_emblem(sw: i32, sh: i32, src: &[u32], dst_sz: i32) -> Vec<u32> {
    let n = dst_sz.max(8);
    let mut out = vec![0u32; (n * n) as usize];
    for dy in 0..n {
        let fy0 = (dy as f32 * sh as f32) / n as f32;
        let fy1 = ((dy + 1) as f32 * sh as f32) / n as f32;
        let y0 = (fy0.floor() as i32).clamp(0, sh - 1);
        let y1 = (fy1.ceil() as i32).clamp(y0 + 1, sh);
        for dx in 0..n {
            let fx0 = (dx as f32 * sw as f32) / n as f32;
            let fx1 = ((dx + 1) as f32 * sw as f32) / n as f32;
            let x0 = (fx0.floor() as i32).clamp(0, sw - 1);
            let x1 = (fx1.ceil() as i32).clamp(x0 + 1, sw);
            let mut sa = 0f32;
            let mut sr = 0f32;
            let mut sg = 0f32;
            let mut sb = 0f32;
            let mut cnt = 0f32;
            for sy in y0..y1 {
                let row = (sy as usize) * (sw as usize);
                for sx in x0..x1 {
                    let c = src[row + sx as usize];
                    sa += (c >> 24) as f32;
                    sr += ((c >> 16) & 0xFF) as f32;
                    sg += ((c >> 8) & 0xFF) as f32;
                    sb += (c & 0xFF) as f32;
                    cnt += 1.0;
                }
            }
            if cnt > 0.0 {
                let a = (sa / cnt).round().clamp(0.0, 255.0) as u32;
                let r = (sr / cnt).round().clamp(0.0, 255.0) as u32;
                let g = (sg / cnt).round().clamp(0.0, 255.0) as u32;
                let b = (sb / cnt).round().clamp(0.0, 255.0) as u32;
                out[(dy * n + dx) as usize] = (a << 24) | (r << 16) | (g << 8) | b;
            }
        }
    }
    out
}

/// Draws the embedded Nano Banana frosted-glass emblem centered at `(cx, cy)` with radius `r`.
pub unsafe fn draw_embedded_emblem(hdc: HDC, cx: f32, cy: f32, r: f32) -> bool {
    let Some((raw_w, raw_h, raw_px)) = emblem_raw() else {
        return false;
    };
    let d = (r * 2.0).round().max(8.0) as i32;
    let ox = (cx - r).round() as i32;
    let oy = (cy - r).round() as i32;

    let handled = unsafe {
        with_surface(hdc, |buf, sw, sh| {
            EMBLEM_SCALED.with(|cell| {
                let mut cache = cell.borrow_mut();
                if !cache.iter().any(|(sz, _)| *sz == d) {
                    if cache.len() >= 4 {
                        cache.remove(0);
                    }
                    cache.push((d, resample_emblem(*raw_w, *raw_h, raw_px, d)));
                }
                let sprite = &cache.iter().find(|(sz, _)| *sz == d).unwrap().1;
                for sy in 0..d {
                    let dy = oy + sy;
                    if dy < 0 || dy >= sh {
                        continue;
                    }
                    let drow = (dy as usize) * (sw as usize);
                    let srow = (sy as usize) * (d as usize);
                    for sx in 0..d {
                        let dx = ox + sx;
                        if dx < 0 || dx >= sw {
                            continue;
                        }
                        let sp = sprite[srow + sx as usize];
                        if (sp >> 24) > 0 {
                            buf[drow + dx as usize] = blend_premul(buf[drow + dx as usize], sp);
                        }
                    }
                }
            });
        })
    };
    if handled {
        return true;
    }

    unsafe {
        with_graphics(hdc, |api, g| {
            let mut stream: *mut c_void = std::ptr::null_mut();
            let hglob = GlobalAlloc(GMEM_MOVEABLE, EMBLEM_PNG.len());
            if hglob.is_null() {
                return;
            }
            let p = GlobalLock(hglob) as *mut u8;
            if p.is_null() {
                return;
            }
            std::ptr::copy_nonoverlapping(EMBLEM_PNG.as_ptr(), p, EMBLEM_PNG.len());
            GlobalUnlock(hglob);
            if (api.create_stream)(hglob, 1, &mut stream) != 0 || stream.is_null() {
                return;
            }
            let mut bmp: *mut c_void = std::ptr::null_mut();
            if (api.create_bitmap_from_stream)(stream, &mut bmp) == 0 && !bmp.is_null() {
                (api.draw_image_rect)(g, bmp, cx - r, cy - r, r * 2.0, r * 2.0);
                (api.dispose_image)(bmp);
            }
            release_com(stream);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gdiplus_and_emblem_load() {
        let (w, h, px) = emblem_raw().expect("embedded PNG should decode cleanly in pure Rust");
        assert!(*w == 96 && *h == 96 && px.len() == 96 * 96);
        assert!(px[48 * 96 + 48] >> 24 > 128);
        assert!(gfx_api().is_some());
        assert_eq!(argb(0x80, 0x00112233), 0x80332211);
    }
}
