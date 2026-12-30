//! Anti-aliased GDI+ vector icon set, breathing Apple-style loading spinner,
//! and embedded Nano Banana frosted-glass emblem (zero emoji).

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::HDC;

use super::gfx::{
    PointF, argb, draw_arc_aa, draw_embedded_emblem, draw_line_aa, draw_poly_aa,
    draw_polyline_aa, fill_circle_aa, fill_poly_aa, gradient_round_rect_aa, round_rect_aa,
    stroke_circle_aa,
};
use crate::theme::rgb;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Back,
    Forward,
    Reload,
    Stop,
    Home,
    Plus,
    Close,
    Minimize,
    Maximize,
    Restore,
    Lock,
    Shield,
    Globe,
    Bolt,
    StarFilled,
    StarOutline,
    Search,
    Download,
    Puzzle,
    Gear,
    Sun,
    Moon,
    DotsVertical,
    MusicNote,
    VolumeOn,
    SleepMoon,
    Import,
    Bookmark,
    HistoryClock,
    Check,
    User,
    Code,
    ChevronRight,
    ChevronUp,
    ChevronDown,
    Play,
    Compress,
    Store,
    Bug,
    Palette,
    Pin,
    VolumeOff,
    ShieldCheck,
    ShieldAlert,
    Command,
    BookOpen,
    Save,
    Copy,
    Trash,
}

/// Crisp anti-aliased status dot used on the Security Shield badge & pinned tabs.
pub unsafe fn draw_status_dot(hdc: HDC, cx: f32, cy: f32, r: f32, clr: u32, ring_clr: u32) {
    unsafe {
        fill_circle_aa(hdc, cx, cy, r + 1.4, argb(255, ring_clr));
        fill_circle_aa(hdc, cx, cy, r, argb(255, clr));
    }
}

/// Built-in Lumen emblem: uses the crisp embedded Nano Banana glass emblem on Sapphire Blue,
/// or a matching shaded GDI+ glass medallion with anti-aliased `L` for custom accent colors.
pub unsafe fn paint_brand_icon(
    hdc: HDC,
    cx: i32,
    cy: i32,
    r: i32,
    accent_idx: usize,
    accent_clr: u32,
    deep_clr: u32,
) {
    let fcx = cx as f32;
    let fcy = cy as f32;
    let fr = r.max(6) as f32;
    unsafe {
        if accent_idx == 0 && draw_embedded_emblem(hdc, fcx, fcy, fr) {
            return;
        }
        let box_r = RECT {
            left: cx - r,
            top: cy - r,
            right: cx + r,
            bottom: cy + r,
        };
        gradient_round_rect_aa(
            hdc,
            &box_r,
            argb(255, accent_clr),
            argb(255, deep_clr),
            argb(90, rgb(255, 255, 255)),
            1.2,
            fr,
        );
        stroke_circle_aa(hdc, fcx, fcy, (fr - 2.2).max(2.0), 0.9, argb(70, rgb(255, 255, 255)));
        let sx = fcx - fr * 0.22;
        let sy1 = fcy - fr * 0.42;
        let sy2 = fcy + fr * 0.40;
        let sx2 = fcx + fr * 0.30;
        draw_polyline_aa(
            hdc,
            &[
                PointF { x: sx, y: sy1 },
                PointF { x: sx, y: sy2 },
                PointF { x: sx2, y: sy2 },
            ],
            (fr * 0.24).clamp(1.8, 6.0),
            argb(245, rgb(255, 255, 255)),
        );
    }
}

/// 60 FPS anti-aliased Apple/Safari-style breathing indeterminate loading arc.
pub unsafe fn draw_spinner(
    hdc: HDC,
    cx: i32,
    cy: i32,
    sz: i32,
    angle_deg: f32,
    phase: f32,
    clr: u32,
) {
    let r = (sz as f32 * 0.44).max(4.0);
    let pw = (sz as f32 * 0.14).clamp(1.4, 2.5);
    let sweep = 110.0 + 135.0 * (0.5 + 0.5 * phase.sin());
    unsafe {
        stroke_circle_aa(hdc, cx as f32, cy as f32, r, pw, argb(38, clr));
        draw_arc_aa(hdc, cx as f32, cy as f32, r, angle_deg, sweep, pw, argb(255, clr));
    }
}

/// Draw a crisp anti-aliased GDI+ vector icon centered at `(cx, cy)` with size `sz`.
pub unsafe fn draw_icon(hdc: HDC, icon: Icon, cx: i32, cy: i32, sz: i32, clr: u32) {
    let fx = cx as f32;
    let fy = cy as f32;
    let r = (sz as f32 * 0.5).max(5.0);
    let pw = (sz as f32 * 0.115).clamp(1.4, 2.5);
    let c = argb(255, clr);

    unsafe {
        match icon {
            Icon::Back => {
                let d = r * 0.72;
                draw_line_aa(hdc, fx + d, fy, fx - d, fy, pw, c);
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx - d + d * 0.62, y: fy - d * 0.62 },
                        PointF { x: fx - d, y: fy },
                        PointF { x: fx - d + d * 0.62, y: fy + d * 0.62 },
                    ],
                    pw,
                    c,
                );
            }
            Icon::Forward => {
                let d = r * 0.72;
                draw_line_aa(hdc, fx - d, fy, fx + d, fy, pw, c);
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx + d - d * 0.62, y: fy - d * 0.62 },
                        PointF { x: fx + d, y: fy },
                        PointF { x: fx + d - d * 0.62, y: fy + d * 0.62 },
                    ],
                    pw,
                    c,
                );
            }
            Icon::Reload => {
                let rr = (r * 0.78).max(4.0);
                draw_arc_aa(hdc, fx, fy, rr, -45.0, 290.0, pw, c);
                let ax = fx + rr * 0.71;
                let ay = fy - rr * 0.71;
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: ax - r * 0.40, y: ay + r * 0.04 },
                        PointF { x: ax + r * 0.04, y: ay + r * 0.04 },
                        PointF { x: ax + r * 0.04, y: ay - r * 0.36 },
                    ],
                    pw,
                    c,
                );
            }
            Icon::Stop | Icon::Close => {
                let d = r * 0.62;
                draw_line_aa(hdc, fx - d, fy - d, fx + d, fy + d, pw, c);
                draw_line_aa(hdc, fx + d, fy - d, fx - d, fy + d, pw, c);
            }
            Icon::Home => {
                let d = r * 0.80;
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx - d, y: fy - d * 0.04 },
                        PointF { x: fx, y: fy - d * 0.88 },
                        PointF { x: fx + d, y: fy - d * 0.04 },
                    ],
                    pw,
                    c,
                );
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx - d * 0.68, y: fy - d * 0.16 },
                        PointF { x: fx - d * 0.68, y: fy + d * 0.82 },
                        PointF { x: fx + d * 0.68, y: fy + d * 0.82 },
                        PointF { x: fx + d * 0.68, y: fy - d * 0.16 },
                    ],
                    pw,
                    c,
                );
            }
            Icon::Plus => {
                let d = r * 0.68;
                draw_line_aa(hdc, fx - d, fy, fx + d, fy, pw, c);
                draw_line_aa(hdc, fx, fy - d, fx, fy + d, pw, c);
            }
            Icon::Minimize => {
                let d = r * 0.68;
                draw_line_aa(hdc, fx - d, fy, fx + d, fy, pw, c);
            }
            Icon::Maximize => {
                let d = r * 0.64;
                let rc = RECT {
                    left: (fx - d).round() as i32,
                    top: (fy - d).round() as i32,
                    right: (fx + d).round() as i32,
                    bottom: (fy + d).round() as i32,
                };
                round_rect_aa(hdc, &rc, 0, c, pw, 2.5);
            }
            Icon::Restore => {
                let d = r * 0.52;
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx - d * 0.4, y: fy - d * 1.15 },
                        PointF { x: fx + d * 1.15, y: fy - d * 1.15 },
                        PointF { x: fx + d * 1.15, y: fy + d * 0.4 },
                    ],
                    pw,
                    c,
                );
                let front = RECT {
                    left: (fx - d * 1.1).round() as i32,
                    top: (fy - d * 0.5).round() as i32,
                    right: (fx + d * 0.6).round() as i32,
                    bottom: (fy + d * 1.2).round() as i32,
                };
                round_rect_aa(hdc, &front, 0, c, pw, 2.0);
            }
            Icon::Lock => {
                let bw = r * 0.72;
                let bh = r * 0.66;
                let sw = bw * 0.62;
                draw_arc_aa(hdc, fx, fy - bh * 0.22, sw, 180.0, 180.0, pw, c);
                let body = RECT {
                    left: (fx - bw).round() as i32,
                    top: (fy - 1.0).round() as i32,
                    right: (fx + bw).round() as i32,
                    bottom: (fy + bh + 1.0).round() as i32,
                };
                round_rect_aa(hdc, &body, c, c, 0.5, 2.8);
            }
            Icon::Shield => {
                let d = r * 0.80;
                let pts = [
                    PointF { x: fx, y: fy - d },
                    PointF { x: fx + d * 0.86, y: fy - d * 0.58 },
                    PointF { x: fx + d * 0.78, y: fy + d * 0.24 },
                    PointF { x: fx, y: fy + d },
                    PointF { x: fx - d * 0.78, y: fy + d * 0.24 },
                    PointF { x: fx - d * 0.86, y: fy - d * 0.58 },
                ];
                draw_poly_aa(hdc, &pts, pw, c);
            }
            Icon::Globe => {
                let rr = r * 0.82;
                stroke_circle_aa(hdc, fx, fy, rr, pw, c);
                let mut mer = [PointF { x: 0.0, y: 0.0 }; 17];
                for (i, pt) in mer.iter_mut().enumerate() {
                    let a = (i as f32 / 16.0) * std::f32::consts::TAU;
                    pt.x = fx + rr * 0.44 * a.cos();
                    pt.y = fy + rr * a.sin();
                }
                draw_polyline_aa(hdc, &mer, pw * 0.86, c);
                draw_line_aa(hdc, fx - rr, fy, fx + rr, fy, pw * 0.86, c);
            }
            Icon::Bolt => {
                let d = r * 0.86;
                let pts = [
                    PointF { x: fx + d * 0.14, y: fy - d },
                    PointF { x: fx - d * 0.68, y: fy + d * 0.08 },
                    PointF { x: fx - d * 0.05, y: fy + d * 0.08 },
                    PointF { x: fx - d * 0.18, y: fy + d },
                    PointF { x: fx + d * 0.68, y: fy - d * 0.08 },
                    PointF { x: fx + d * 0.05, y: fy - d * 0.08 },
                ];
                fill_poly_aa(hdc, &pts, c);
            }
            Icon::StarFilled | Icon::StarOutline => {
                let ro = r * 0.88;
                let ri = ro * 0.42;
                let mut pts = [PointF { x: 0.0, y: 0.0 }; 10];
                for (i, pt) in pts.iter_mut().enumerate() {
                    let ang = -std::f32::consts::FRAC_PI_2
                        + (i as f32) * (std::f32::consts::PI / 5.0);
                    let rad = if i % 2 == 0 { ro } else { ri };
                    pt.x = fx + rad * ang.cos();
                    pt.y = fy + rad * ang.sin();
                }
                if matches!(icon, Icon::StarFilled) {
                    fill_poly_aa(hdc, &pts, c);
                } else {
                    draw_poly_aa(hdc, &pts, pw, c);
                }
            }
            Icon::Search => {
                let rr = (r * 0.56).max(3.5);
                let ox = fx - rr * 0.30;
                let oy = fy - rr * 0.30;
                stroke_circle_aa(hdc, ox, oy, rr, pw, c);
                draw_line_aa(
                    hdc,
                    ox + rr * 0.72,
                    oy + rr * 0.72,
                    fx + r * 0.78,
                    fy + r * 0.78,
                    pw,
                    c,
                );
            }
            Icon::Download | Icon::Import => {
                let d = r * 0.78;
                draw_line_aa(hdc, fx, fy - d, fx, fy + d * 0.34, pw, c);
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx - d * 0.46, y: fy - d * 0.08 },
                        PointF { x: fx, y: fy + d * 0.38 },
                        PointF { x: fx + d * 0.46, y: fy - d * 0.08 },
                    ],
                    pw,
                    c,
                );
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx - d * 0.85, y: fy + d * 0.45 },
                        PointF { x: fx - d * 0.85, y: fy + d * 0.88 },
                        PointF { x: fx + d * 0.85, y: fy + d * 0.88 },
                        PointF { x: fx + d * 0.85, y: fy + d * 0.45 },
                    ],
                    pw,
                    c,
                );
            }
            Icon::Puzzle => {
                // Crisp Chrome/Edge-style outlined jigsaw silhouette (top & right tabs, bottom notch)
                let d = r * 0.66;
                let x0 = fx - d * 0.95;
                let x1 = fx + d * 0.55;
                let y0 = fy - d * 0.48;
                let y1 = fy + d * 0.95;
                let tr = d * 0.34;
                let mx = (x0 + x1) * 0.5;
                let my = (y0 + y1) * 0.5;
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: x0, y: y1 },
                        PointF { x: x0, y: y0 },
                        PointF { x: mx - tr, y: y0 },
                    ],
                    pw,
                    c,
                );
                draw_arc_aa(hdc, mx, y0 - tr * 0.25, tr * 1.02, 165.0, 210.0, pw, c);
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: mx + tr, y: y0 },
                        PointF { x: x1, y: y0 },
                        PointF { x: x1, y: my - tr },
                    ],
                    pw,
                    c,
                );
                draw_arc_aa(hdc, x1 + tr * 0.25, my, tr * 1.02, -105.0, 210.0, pw, c);
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: x1, y: my + tr },
                        PointF { x: x1, y: y1 },
                        PointF { x: mx + tr, y: y1 },
                    ],
                    pw,
                    c,
                );
                draw_arc_aa(hdc, mx, y1, tr * 0.95, 180.0, 180.0, pw, c);
                draw_line_aa(hdc, mx - tr, y1, x0, y1, pw, c);
            }
            Icon::Gear => {
                let ri = (r * 0.44).max(2.5);
                let ro = r * 0.84;
                stroke_circle_aa(hdc, fx, fy, ri, pw, c);
                for k in 0..8 {
                    let a = (k as f32) * std::f32::consts::FRAC_PI_4;
                    draw_line_aa(
                        hdc,
                        fx + (ri + 1.5) * a.cos(),
                        fy + (ri + 1.5) * a.sin(),
                        fx + ro * a.cos(),
                        fy + ro * a.sin(),
                        pw,
                        c,
                    );
                }
            }
            Icon::Sun => {
                let ri = (r * 0.44).max(2.5);
                let ro = r * 0.86;
                fill_circle_aa(hdc, fx, fy, ri * 0.86, c);
                for k in 0..8 {
                    let a = (k as f32) * std::f32::consts::FRAC_PI_4;
                    draw_line_aa(
                        hdc,
                        fx + (ri + 2.1) * a.cos(),
                        fy + (ri + 2.1) * a.sin(),
                        fx + ro * a.cos(),
                        fy + ro * a.sin(),
                        pw,
                        c,
                    );
                }
            }
            Icon::Moon | Icon::SleepMoon => {
                let rr = r * 0.74;
                draw_arc_aa(hdc, fx, fy, rr, 35.0, 235.0, pw, c);
                draw_arc_aa(
                    hdc,
                    fx + rr * 0.34,
                    fy - rr * 0.24,
                    rr * 0.64,
                    65.0,
                    180.0,
                    pw * 0.9,
                    c,
                );
                if matches!(icon, Icon::SleepMoon) {
                    draw_polyline_aa(
                        hdc,
                        &[
                            PointF { x: fx + rr * 0.2, y: fy - rr * 0.75 },
                            PointF { x: fx + rr * 0.85, y: fy - rr * 0.75 },
                            PointF { x: fx + rr * 0.2, y: fy - rr * 0.2 },
                            PointF { x: fx + rr * 0.85, y: fy - rr * 0.2 },
                        ],
                        pw * 0.85,
                        c,
                    );
                }
            }
            Icon::DotsVertical => {
                let dr = (sz as f32 * 0.115).clamp(1.4, 2.5);
                let sp = r * 0.56;
                for dy in [-sp, 0.0, sp] {
                    fill_circle_aa(hdc, fx, fy + dy, dr, c);
                }
            }
            Icon::MusicNote => {
                let d = r * 0.76;
                fill_circle_aa(hdc, fx - d * 0.45, fy + d * 0.45, d * 0.32, c);
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx - d * 0.18, y: fy + d * 0.45 },
                        PointF { x: fx - d * 0.18, y: fy - d * 0.72 },
                        PointF { x: fx + d * 0.72, y: fy - d * 0.52 },
                        PointF { x: fx + d * 0.72, y: fy + d * 0.25 },
                    ],
                    pw,
                    c,
                );
            }
            Icon::VolumeOn => {
                let d = r * 0.74;
                let pts = [
                    PointF { x: fx - d * 0.85, y: fy - d * 0.34 },
                    PointF { x: fx - d * 0.32, y: fy - d * 0.34 },
                    PointF { x: fx + d * 0.15, y: fy - d * 0.82 },
                    PointF { x: fx + d * 0.15, y: fy + d * 0.82 },
                    PointF { x: fx - d * 0.32, y: fy + d * 0.34 },
                    PointF { x: fx - d * 0.85, y: fy + d * 0.34 },
                ];
                fill_poly_aa(hdc, &pts, c);
                draw_arc_aa(hdc, fx + d * 0.12, fy, d * 0.52, -45.0, 90.0, pw, c);
                draw_arc_aa(hdc, fx + d * 0.12, fy, d * 0.85, -45.0, 90.0, pw, c);
            }
            Icon::Bookmark => {
                let bw = r * 0.60;
                let bh = r * 0.80;
                let pts = [
                    PointF { x: fx - bw, y: fy - bh },
                    PointF { x: fx + bw, y: fy - bh },
                    PointF { x: fx + bw, y: fy + bh },
                    PointF { x: fx, y: fy + bh * 0.35 },
                    PointF { x: fx - bw, y: fy + bh },
                ];
                draw_poly_aa(hdc, &pts, pw, c);
            }
            Icon::HistoryClock => {
                let rr = r * 0.78;
                stroke_circle_aa(hdc, fx, fy, rr, pw, c);
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx, y: fy - rr * 0.56 },
                        PointF { x: fx, y: fy },
                        PointF { x: fx + rr * 0.48, y: fy + rr * 0.22 },
                    ],
                    pw,
                    c,
                );
            }
            Icon::Check => {
                let d = r * 0.70;
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx - d * 0.85, y: fy + d * 0.05 },
                        PointF { x: fx - d * 0.20, y: fy + d * 0.70 },
                        PointF { x: fx + d * 0.90, y: fy - d * 0.62 },
                    ],
                    pw * 1.15,
                    c,
                );
            }
            Icon::User => {
                let hr = r * 0.34;
                stroke_circle_aa(hdc, fx, fy - r * 0.32, hr, pw, c);
                draw_arc_aa(hdc, fx, fy + r * 0.82, r * 0.70, 195.0, 150.0, pw, c);
            }
            Icon::Code => {
                let d = r * 0.76;
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx - d * 0.24, y: fy - d * 0.52 },
                        PointF { x: fx - d * 0.88, y: fy },
                        PointF { x: fx - d * 0.24, y: fy + d * 0.52 },
                    ],
                    pw,
                    c,
                );
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx + d * 0.24, y: fy - d * 0.52 },
                        PointF { x: fx + d * 0.88, y: fy },
                        PointF { x: fx + d * 0.24, y: fy + d * 0.52 },
                    ],
                    pw,
                    c,
                );
            }
            Icon::ChevronRight => {
                let d = r * 0.56;
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx - d * 0.45, y: fy - d },
                        PointF { x: fx + d * 0.55, y: fy },
                        PointF { x: fx - d * 0.45, y: fy + d },
                    ],
                    pw,
                    c,
                );
            }
            Icon::ChevronUp => {
                let d = r * 0.56;
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx - d, y: fy + d * 0.45 },
                        PointF { x: fx, y: fy - d * 0.55 },
                        PointF { x: fx + d, y: fy + d * 0.45 },
                    ],
                    pw,
                    c,
                );
            }
            Icon::ChevronDown => {
                let d = r * 0.56;
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx - d, y: fy - d * 0.45 },
                        PointF { x: fx, y: fy + d * 0.55 },
                        PointF { x: fx + d, y: fy - d * 0.45 },
                    ],
                    pw,
                    c,
                );
            }
            Icon::Play => {
                let d = r * 0.76;
                let pts = [
                    PointF { x: fx - d * 0.45, y: fy - d * 0.85 },
                    PointF { x: fx + d * 0.88, y: fy },
                    PointF { x: fx - d * 0.45, y: fy + d * 0.85 },
                ];
                fill_poly_aa(hdc, &pts, c);
            }
            Icon::Compress => {
                let d = r * 0.76;
                draw_line_aa(hdc, fx, fy - d, fx, fy - d * 0.22, pw, c);
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx - d * 0.45, y: fy - d * 0.55 },
                        PointF { x: fx, y: fy - d * 0.22 },
                        PointF { x: fx + d * 0.45, y: fy - d * 0.55 },
                    ],
                    pw,
                    c,
                );
                draw_line_aa(hdc, fx, fy + d, fx, fy + d * 0.22, pw, c);
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx - d * 0.45, y: fy + d * 0.55 },
                        PointF { x: fx, y: fy + d * 0.22 },
                        PointF { x: fx + d * 0.45, y: fy + d * 0.55 },
                    ],
                    pw,
                    c,
                );
            }
            Icon::Store => {
                let bw = r * 0.70;
                let bh = r * 0.66;
                let pts = [
                    PointF { x: fx - bw, y: fy - bh * 0.4 },
                    PointF { x: fx + bw, y: fy - bh * 0.4 },
                    PointF { x: fx + bw * 1.12, y: fy + bh * 0.95 },
                    PointF { x: fx - bw * 1.12, y: fy + bh * 0.95 },
                ];
                draw_poly_aa(hdc, &pts, pw, c);
                draw_arc_aa(hdc, fx, fy - bh * 0.4, bw * 0.48, 180.0, 180.0, pw, c);
            }
            Icon::Bug => {
                let rr = r * 0.52;
                stroke_circle_aa(hdc, fx, fy + r * 0.14, rr, pw, c);
                draw_arc_aa(hdc, fx, fy - r * 0.40, rr * 0.58, 180.0, 180.0, pw, c);
                for dy in [-0.10f32, 0.24, 0.56] {
                    draw_line_aa(hdc, fx - rr * 1.45, fy + r * dy, fx - rr, fy + r * dy, pw * 0.9, c);
                    draw_line_aa(hdc, fx + rr, fy + r * dy, fx + rr * 1.45, fy + r * dy, pw * 0.9, c);
                }
            }
            Icon::Palette => {
                let rr = r * 0.78;
                stroke_circle_aa(hdc, fx, fy, rr, pw, c);
                fill_circle_aa(hdc, fx - rr * 0.36, fy - rr * 0.22, rr * 0.19, c);
                fill_circle_aa(hdc, fx + rr * 0.10, fy - rr * 0.42, rr * 0.19, c);
                fill_circle_aa(hdc, fx + rr * 0.44, fy - rr * 0.08, rr * 0.19, c);
            }
            Icon::Pin => {
                let d = r * 0.78;
                draw_line_aa(hdc, fx - d * 0.55, fy - d * 0.72, fx + d * 0.55, fy - d * 0.72, pw, c);
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx - d * 0.32, y: fy - d * 0.72 },
                        PointF { x: fx - d * 0.52, y: fy + d * 0.10 },
                        PointF { x: fx + d * 0.52, y: fy + d * 0.10 },
                        PointF { x: fx + d * 0.32, y: fy - d * 0.72 },
                    ],
                    pw,
                    c,
                );
                draw_line_aa(hdc, fx, fy + d * 0.10, fx, fy + d * 0.90, pw, c);
            }
            Icon::VolumeOff => {
                let d = r * 0.74;
                let pts = [
                    PointF { x: fx - d * 0.88, y: fy - d * 0.34 },
                    PointF { x: fx - d * 0.36, y: fy - d * 0.34 },
                    PointF { x: fx + d * 0.10, y: fy - d * 0.80 },
                    PointF { x: fx + d * 0.10, y: fy + d * 0.80 },
                    PointF { x: fx - d * 0.36, y: fy + d * 0.34 },
                    PointF { x: fx - d * 0.88, y: fy + d * 0.34 },
                ];
                fill_poly_aa(hdc, &pts, c);
                draw_line_aa(hdc, fx + d * 0.38, fy - d * 0.36, fx + d * 0.92, fy + d * 0.36, pw, c);
                draw_line_aa(hdc, fx + d * 0.92, fy - d * 0.36, fx + d * 0.38, fy + d * 0.36, pw, c);
            }
            Icon::ShieldCheck => {
                let d = r * 0.82;
                let pts = [
                    PointF { x: fx, y: fy - d },
                    PointF { x: fx + d * 0.86, y: fy - d * 0.58 },
                    PointF { x: fx + d * 0.78, y: fy + d * 0.24 },
                    PointF { x: fx, y: fy + d },
                    PointF { x: fx - d * 0.78, y: fy + d * 0.24 },
                    PointF { x: fx - d * 0.86, y: fy - d * 0.58 },
                ];
                draw_poly_aa(hdc, &pts, pw, c);
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx - d * 0.36, y: fy + d * 0.04 },
                        PointF { x: fx - d * 0.08, y: fy + d * 0.34 },
                        PointF { x: fx + d * 0.42, y: fy - d * 0.26 },
                    ],
                    pw,
                    c,
                );
            }
            Icon::ShieldAlert => {
                let d = r * 0.82;
                let pts = [
                    PointF { x: fx, y: fy - d },
                    PointF { x: fx + d * 0.86, y: fy - d * 0.58 },
                    PointF { x: fx + d * 0.78, y: fy + d * 0.24 },
                    PointF { x: fx, y: fy + d },
                    PointF { x: fx - d * 0.78, y: fy + d * 0.24 },
                    PointF { x: fx - d * 0.86, y: fy - d * 0.58 },
                ];
                draw_poly_aa(hdc, &pts, pw, c);
                draw_line_aa(hdc, fx, fy - d * 0.38, fx, fy + d * 0.14, pw, c);
                fill_circle_aa(hdc, fx, fy + d * 0.44, (pw * 0.58).max(1.0), c);
            }
            Icon::Command => {
                let d = r * 0.34;
                let rr = r * 0.28;
                let rc = RECT {
                    left: (fx - d).round() as i32,
                    top: (fy - d).round() as i32,
                    right: (fx + d).round() as i32,
                    bottom: (fy + d).round() as i32,
                };
                round_rect_aa(hdc, &rc, 0, c, pw * 0.9, 1.5);
                for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                    stroke_circle_aa(hdc, fx + sx * (d + rr * 0.85), fy + sy * (d + rr * 0.85), rr, pw * 0.9, c);
                }
            }
            Icon::BookOpen => {
                let d = r * 0.84;
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx, y: fy - d * 0.48 },
                        PointF { x: fx - d * 0.86, y: fy - d * 0.68 },
                        PointF { x: fx - d * 0.86, y: fy + d * 0.52 },
                        PointF { x: fx, y: fy + d * 0.72 },
                        PointF { x: fx + d * 0.86, y: fy + d * 0.52 },
                        PointF { x: fx + d * 0.86, y: fy - d * 0.68 },
                        PointF { x: fx, y: fy - d * 0.48 },
                    ],
                    pw,
                    c,
                );
                draw_line_aa(hdc, fx, fy - d * 0.48, fx, fy + d * 0.72, pw, c);
            }
            Icon::Save => {
                let d = r * 0.76;
                let body = RECT {
                    left: (fx - d).round() as i32,
                    top: (fy - d).round() as i32,
                    right: (fx + d).round() as i32,
                    bottom: (fy + d).round() as i32,
                };
                round_rect_aa(hdc, &body, 0, c, pw, 2.5);
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx - d * 0.48, y: fy - d },
                        PointF { x: fx - d * 0.48, y: fy - d * 0.28 },
                        PointF { x: fx + d * 0.48, y: fy - d * 0.28 },
                        PointF { x: fx + d * 0.48, y: fy - d },
                    ],
                    pw * 0.9,
                    c,
                );
                let inner = RECT {
                    left: (fx - d * 0.44).round() as i32,
                    top: (fy + d * 0.16).round() as i32,
                    right: (fx + d * 0.44).round() as i32,
                    bottom: (fy + d).round() as i32,
                };
                round_rect_aa(hdc, &inner, 0, c, pw * 0.85, 1.5);
            }
            Icon::Copy => {
                let d = r * 0.50;
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx - d * 0.45, y: fy - d * 1.15 },
                        PointF { x: fx + d * 1.12, y: fy - d * 1.15 },
                        PointF { x: fx + d * 1.12, y: fy + d * 0.45 },
                    ],
                    pw * 0.9,
                    c,
                );
                let front = RECT {
                    left: (fx - d * 1.08).round() as i32,
                    top: (fy - d * 0.52).round() as i32,
                    right: (fx + d * 0.58).round() as i32,
                    bottom: (fy + d * 1.15).round() as i32,
                };
                round_rect_aa(hdc, &front, 0, c, pw, 2.0);
            }
            Icon::Trash => {
                let d = r * 0.78;
                draw_line_aa(hdc, fx - d * 0.86, fy - d * 0.52, fx + d * 0.86, fy - d * 0.52, pw, c);
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx - d * 0.34, y: fy - d * 0.52 },
                        PointF { x: fx - d * 0.34, y: fy - d * 0.88 },
                        PointF { x: fx + d * 0.34, y: fy - d * 0.88 },
                        PointF { x: fx + d * 0.34, y: fy - d * 0.52 },
                    ],
                    pw * 0.9,
                    c,
                );
                draw_polyline_aa(
                    hdc,
                    &[
                        PointF { x: fx - d * 0.62, y: fy - d * 0.52 },
                        PointF { x: fx - d * 0.48, y: fy + d * 0.86 },
                        PointF { x: fx + d * 0.48, y: fy + d * 0.86 },
                        PointF { x: fx + d * 0.62, y: fy - d * 0.52 },
                    ],
                    pw,
                    c,
                );
            }
        }
    }
}
