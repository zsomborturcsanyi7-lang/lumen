//! Floating popup panels (main menu, Google profile, extensions, bookmark overflow,
//! find-in-page, omnibox suggestions, and right-click context menus) — zero emoji, smooth slide-in.

use std::ffi::c_void;
use std::time::Instant;

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::{HDC, SelectObject};

use crate::app::state::State;
use crate::theme::{blend, rgb};

use super::anim::ease_out_cubic;
use super::hit::{
    HoverTarget, ext_popup_visible_count, field_rect, palette_items, palette_rect,
    prompt_btn_rects, shield_popup_rect, visible_bookmarks_count,
};
use super::icons::{Icon, draw_icon};
use super::{
    bar_h, draw_bitmap_fit, fill_rect, fill_round, fill_round_border, fill_round_shadow,
    fmt_pair_u64, fmt_prefix_suffix_u64, hline, host_slice, sc, tab_h_for, text_at, text_width,
};

pub const SHIELD_ROW_COUNT: usize = 5;

#[derive(Clone, Debug)]
pub struct SecPrompt {
    pub kind: &'static str,
    pub title: String,
    pub detail: String,
    pub allow_label: &'static str,
    pub deny_label: &'static str,
    pub allow_action: String,
    pub deny_action: String,
    pub is_danger: bool,
}

// First 4 items preserve standard test compatibility order.
pub const MENU_ITEMS: [(Icon, &str); 16] = [
    (Icon::Plus, "New Tab   (Ctrl+T)"),
    (Icon::Reload, "Reload   (F5)"),
    (Icon::Plus, "Zoom In   (Ctrl++)"),
    (Icon::Minimize, "Zoom Out   (Ctrl+-)"),
    (Icon::HistoryClock, "Reopen Closed Tab   (Ctrl+Shift+T)"),
    (Icon::Import, "Import from Chrome / Edge"),
    (Icon::Bolt, "Switch Engine (Pro / Lite)"),
    (Icon::Puzzle, "Extensions (Chrome MV2/MV3)"),
    (Icon::Code, "Developer Tools   (F12)"),
    (Icon::Compress, "Trim Memory Now"),
    (Icon::HistoryClock, "History   (Ctrl+H)"),
    (Icon::Bookmark, "Bookmarks   (Ctrl+B)"),
    (Icon::Download, "Downloads   (Ctrl+J)"),
    (Icon::Bug, "Report Bug / Ticket"),
    (Icon::Gear, "Settings"),
    (Icon::Close, "Exit"),
];

pub const PROFILE_ITEMS: [(Icon, &str, &str); 8] = [
    (Icon::User, "Sign in with Google", "action:google_signin"),
    (Icon::Import, "Import from Chrome / Edge", "lumen://import"),
    (Icon::Play, "Open YouTube", "https://www.youtube.com/"),
    (Icon::MusicNote, "Open Spotify", "https://open.spotify.com/"),
    (Icon::Globe, "Open Twitch", "https://www.twitch.tv/"),
    (Icon::Puzzle, "Chrome Extensions", "lumen://extensions"),
    (Icon::Code, "Developer Tools (F12)", "cmd:devtools"),
    (Icon::Compress, "Trim Memory Now", "action:trim_mem"),
];

pub unsafe fn paint_overlays(s: &State, hdc: HDC, w: i32, h: i32) {
    let th = s.theme;
    let dpi = s.dpi;
    let th_px = tab_h_for(dpi, s.settings.compact_tabs);
    let bh_px = bar_h(dpi);
    let top = s.top_h();
    let fonts = s.fonts_ref();
    let ht = s.anim.hover_t;
    let pt = s.anim.popup_t;
    let dy = ((1.0 - pt) * sc(-8, dpi) as f32).round() as i32;
    let signed = s.google_session_active;
    let ext_cnt = s.wv.loaded_extensions.len().max(s.ext_cache.len());

    unsafe {
        if s.find_active {
            let fx = w - sc(332, dpi);
            let fy = top + 8;
            let fr_box = RECT {
                left: fx,
                top: fy,
                right: fx + sc(314, dpi),
                bottom: fy + sc(36, dpi),
            };
            fill_round_border(hdc, &fr_box, th.popup_bg, th.border_focus, 1, 8);
            SelectObject(hdc, fonts.ui as *mut c_void);
            let shown = if s.find_query.is_empty() {
                "Find in page…"
            } else {
                s.find_query.as_str()
            };
            text_at(
                hdc,
                fx + 10,
                fy + 6,
                sc(160, dpi),
                sc(24, dpi),
                shown,
                if s.find_query.is_empty() { th.dim } else { th.text },
                false,
            );
            if s.blink_on {
                let qw = text_width(hdc, &s.find_query).min(sc(156, dpi));
                fill_rect(
                    hdc,
                    &RECT {
                        left: fx + 10 + qw,
                        top: fy + 9,
                        right: fx + 12 + qw,
                        bottom: fy + sc(27, dpi),
                    },
                    th.text,
                );
            }
            SelectObject(hdc, fonts.ui_small as *mut c_void);
            let mut cnt_buf = [0u8; 32];
            let cnt = if s.find_matches == 0 {
                "0/0"
            } else {
                fmt_pair_u64(&mut cnt_buf, (s.find_idx + 1) as u64, b'/', s.find_matches as u64)
            };
            text_at(hdc, fx + sc(174, dpi), fy + 6, sc(52, dpi), sc(24, dpi), cnt, th.dim, true);
            draw_icon(hdc, Icon::ChevronUp, fx + sc(242, dpi), fy + sc(18, dpi), super::golden(sc(22, dpi)), th.icon);
            draw_icon(hdc, Icon::ChevronDown, fx + sc(268, dpi), fy + sc(18, dpi), super::golden(sc(22, dpi)), th.icon);
            draw_icon(hdc, Icon::Close, fx + sc(296, dpi), fy + sc(18, dpi), super::golden(sc(20, dpi)), th.icon);
        }

        let show_omni = s.url_focus
            && !s.omni_suggestions.is_empty()
            && (!s.tabs[s.active].is_new_tab() || !s.tabs[s.active].url.is_empty());
        if show_omni {
            let (field_x, field_w) = field_rect(w, dpi);
            let oy = th_px + bh_px - 4;
            let row_h = sc(30, dpi);
            let oh = s.omni_suggestions.len() as i32 * row_h + 12;
            let or = RECT {
                left: field_x,
                top: oy,
                right: field_x + field_w,
                bottom: oy + oh,
            };
            fill_round_shadow(hdc, &or, th.popup_bg, th.border, 12);
            SelectObject(hdc, fonts.ui as *mut c_void);
            for (i, item) in s.omni_suggestions.iter().enumerate() {
                let iy = oy + 6 + i as i32 * row_h;
                let selected = s.omni_sel == Some(i) || s.hover == HoverTarget::OmniItem(i);
                if selected {
                    fill_round(
                        hdc,
                        &RECT {
                            left: field_x + 6,
                            top: iy,
                            right: field_x + field_w - 6,
                            bottom: iy + row_h - 2,
                        },
                        blend(th.popup_bg, th.hover_bg, ht),
                        6,
                    );
                }
                draw_icon(
                    hdc,
                    item.icon,
                    field_x + sc(22, dpi),
                    iy + (row_h - 2) / 2,
                    super::golden(sc(26, dpi)),
                    th.accent,
                );
                text_at(
                    hdc,
                    field_x + sc(38, dpi),
                    iy,
                    field_w - sc(48, dpi),
                    row_h - 2,
                    &item.label,
                    th.text,
                    false,
                );
            }
        }

        if s.ext_popup_open {
            let px = w - sc(320, dpi);
            let py = th_px + bh_px + dy;
            let list_cnt = ext_popup_visible_count(s.ext_cache.len(), s.size.1, dpi);
            let row_h = sc(32, dpi);
            let ph = sc(64, dpi) + (list_cnt + 2) as i32 * row_h + 12;
            let pr_ext = RECT {
                left: px,
                top: py,
                right: w - 8,
                bottom: py + ph,
            };
            fill_round_shadow(hdc, &pr_ext, th.popup_bg, th.border, 14);

            draw_icon(
                hdc,
                Icon::Puzzle,
                px + sc(26, dpi),
                py + sc(28, dpi),
                super::golden(sc(34, dpi)),
                th.accent,
            );
            SelectObject(hdc, fonts.ui_bold as *mut c_void);
            text_at(
                hdc,
                px + sc(48, dpi),
                py + sc(12, dpi),
                sc(240, dpi),
                sc(20, dpi),
                "Extensions (Chrome & Firefox)",
                th.text,
                false,
            );
            SelectObject(hdc, fonts.ui_small as *mut c_void);
            let mut sub_buf = [0u8; 40];
            let sub_e = fmt_prefix_suffix_u64(&mut sub_buf, b"", ext_cnt as u64, b" active \xC2\xB7 Click to open UI");
            text_at(
                hdc,
                px + sc(48, dpi),
                py + sc(32, dpi),
                sc(240, dpi),
                sc(18, dpi),
                sub_e,
                th.dim,
                false,
            );
            hline(hdc, px + 12, py + sc(56, dpi), w - 20, th.border);

            SelectObject(hdc, fonts.ui as *mut c_void);
            for (i, entry) in s.ext_cache.iter().take(list_cnt).enumerate() {
                let iy = py + sc(64, dpi) + i as i32 * row_h;
                let ir = RECT {
                    left: px + 10,
                    top: iy,
                    right: w - 18,
                    bottom: iy + row_h - 4,
                };
                if s.hover == HoverTarget::ExtItem(i) {
                    fill_round(hdc, &ir, blend(th.popup_bg, th.hover_bg, ht), 6);
                }
                let cy = (ir.top + ir.bottom) / 2;
                draw_icon(hdc, Icon::Puzzle, ir.left + sc(13, dpi), cy, super::golden(row_h), th.accent);
                let right_pad = if entry.has_options { sc(74, dpi) } else { sc(46, dpi) };
                text_at(
                    hdc,
                    ir.left + sc(30, dpi),
                    ir.top,
                    ir.right - ir.left - right_pad,
                    row_h - 4,
                    &entry.name,
                    th.text,
                    false,
                );
                if entry.has_options {
                    draw_icon(hdc, Icon::Gear, w - sc(62, dpi), cy, super::golden(row_h), th.dim);
                }
                draw_icon(hdc, Icon::Close, w - sc(34, dpi), cy, super::golden(sc(24, dpi)), th.danger);
            }
            for (offset, (icon, lbl, clr)) in [
                (Icon::Store, "Get Extensions (Chrome / Firefox)", th.accent),
                (Icon::Import, "Import from Chrome / Edge", th.text),
            ]
            .iter()
            .enumerate()
            {
                let idx = list_cnt + offset;
                let iy = py + sc(64, dpi) + idx as i32 * row_h;
                let ir = RECT {
                    left: px + 10,
                    top: iy,
                    right: w - 18,
                    bottom: iy + row_h - 4,
                };
                if s.hover == HoverTarget::ExtItem(idx) {
                    fill_round(hdc, &ir, blend(th.popup_bg, th.hover_bg, ht), 6);
                }
                draw_icon(
                    hdc,
                    *icon,
                    ir.left + sc(13, dpi),
                    (ir.top + ir.bottom) / 2,
                    super::golden(row_h),
                    *clr,
                );
                text_at(
                    hdc,
                    ir.left + sc(30, dpi),
                    ir.top,
                    ir.right - ir.left - sc(36, dpi),
                    row_h - 4,
                    lbl,
                    *clr,
                    false,
                );
            }
        }

        if s.profile_open {
            let px = w - sc(284, dpi);
            let py = th_px + bh_px + dy;
            let row_h = sc(32, dpi);
            let ph = sc(84, dpi) + PROFILE_ITEMS.len() as i32 * row_h + 12;
            let pr = RECT {
                left: px,
                top: py,
                right: w - 8,
                bottom: py + ph,
            };
            fill_round_border(hdc, &pr, th.popup_bg, th.border, 1, 12);
            let b_sz = sc(44, dpi);
            fill_round(
                hdc,
                &RECT {
                    left: px + sc(18, dpi),
                    top: py + sc(16, dpi),
                    right: px + sc(18, dpi) + b_sz,
                    bottom: py + sc(16, dpi) + b_sz,
                },
                rgb(26, 115, 232),
                22,
            );
            draw_icon(
                hdc,
                if signed { Icon::Check } else { Icon::User },
                px + sc(18, dpi) + b_sz / 2,
                py + sc(16, dpi) + b_sz / 2,
                super::golden(b_sz) + sc(2, dpi),
                rgb(255, 255, 255),
            );
            SelectObject(hdc, fonts.ui_bold as *mut c_void);
            let has_hint = !s.settings.google_account.is_empty();
            let pname = if has_hint {
                s.settings.google_account.as_str()
            } else {
                "Google Account"
            };
            text_at(
                hdc,
                px + sc(74, dpi),
                py + sc(18, dpi),
                sc(190, dpi),
                sc(22, dpi),
                pname,
                th.text,
                false,
            );
            SelectObject(hdc, fonts.ui_small as *mut c_void);
            let psub = if signed {
                "Signed in · Active session"
            } else if has_hint {
                "Imported account · 1-click sign-in"
            } else {
                "No active Google session"
            };
            text_at(
                hdc,
                px + sc(74, dpi),
                py + sc(40, dpi),
                sc(190, dpi),
                sc(18, dpi),
                psub,
                th.dim,
                false,
            );
            hline(hdc, px + 12, py + sc(76, dpi), w - 20, th.border);

            SelectObject(hdc, fonts.ui as *mut c_void);
            for (i, (icon, label, _)) in PROFILE_ITEMS.iter().enumerate() {
                let iy = py + sc(84, dpi) + i as i32 * row_h;
                let ir = RECT {
                    left: px + 10,
                    top: iy,
                    right: w - 18,
                    bottom: iy + row_h - 4,
                };
                if i == 0 {
                    fill_round(
                        hdc,
                        &ir,
                        if s.hover == HoverTarget::ProfileItem(0) {
                            blend(rgb(26, 115, 232), rgb(56, 140, 248), ht)
                        } else {
                            rgb(26, 115, 232)
                        },
                        8,
                    );
                    SelectObject(hdc, fonts.ui_bold as *mut c_void);
                    let btn_lbl = if signed {
                        "Manage Google Account"
                    } else if has_hint {
                        "Sign in with this account"
                    } else {
                        *label
                    };
                    text_at(
                        hdc,
                        ir.left,
                        ir.top,
                        ir.right - ir.left,
                        row_h - 4,
                        btn_lbl,
                        rgb(255, 255, 255),
                        true,
                    );
                    SelectObject(hdc, fonts.ui as *mut c_void);
                } else {
                    if s.hover == HoverTarget::ProfileItem(i) {
                        fill_round(hdc, &ir, blend(th.popup_bg, th.hover_bg, ht), 6);
                    }
                    draw_icon(
                        hdc,
                        *icon,
                        ir.left + sc(14, dpi),
                        (ir.top + ir.bottom) / 2,
                        super::golden(row_h),
                        th.accent,
                    );
                    text_at(
                        hdc,
                        ir.left + sc(32, dpi),
                        ir.top,
                        ir.right - ir.left - sc(38, dpi),
                        row_h - 4,
                        label,
                        th.text,
                        false,
                    );
                }
            }
        }

        if s.bm_overflow_open {
            let vis_cnt = visible_bookmarks_count(&s.bookmarks, w, dpi);
            let extra = s.bookmarks.len().saturating_sub(vis_cnt).min(14);
            let row_h = sc(30, dpi);
            let px = (w - sc(380, dpi)).clamp(8, w - sc(260, dpi));
            let py = top + dy;
            let ph = (extra + 1) as i32 * row_h + 12;
            fill_round_border(
                hdc,
                &RECT {
                    left: px,
                    top: py,
                    right: px + sc(250, dpi),
                    bottom: py + ph,
                },
                th.popup_bg,
                th.border,
                1,
                10,
            );
            SelectObject(hdc, fonts.ui as *mut c_void);
            let fav_sz = super::golden(row_h - sc(2, dpi));
            for (idx, b) in s.bookmarks.iter().skip(vis_cnt).take(14).enumerate() {
                let iy = py + 6 + idx as i32 * row_h;
                let ir = RECT {
                    left: px + 6,
                    top: iy,
                    right: px + sc(244, dpi),
                    bottom: iy + row_h - 2,
                };
                if s.hover == HoverTarget::BookmarkOverflowItem(idx) {
                    fill_round(hdc, &ir, blend(th.popup_bg, th.hover_bg, ht), 6);
                }
                let b_host = host_slice(&b.url).to_ascii_lowercase();
                if let Some(fav) = s.favicons.get(&b_host) {
                    draw_bitmap_fit(
                        hdc,
                        fav,
                        px + sc(12, dpi),
                        iy + (row_h - fav_sz) / 2,
                        fav_sz,
                        fav_sz,
                    );
                } else {
                    draw_icon(
                        hdc,
                        Icon::Bookmark,
                        px + sc(20, dpi),
                        iy + (row_h - 2) / 2,
                        fav_sz,
                        th.accent,
                    );
                }
                text_at(
                    hdc,
                    px + sc(36, dpi),
                    iy,
                    sc(202, dpi),
                    row_h - 2,
                    &b.label,
                    th.text,
                    false,
                );
            }
            let all_y = py + 6 + extra as i32 * row_h;
            if s.hover == HoverTarget::BookmarkOverflowItem(extra) {
                fill_round(
                    hdc,
                    &RECT {
                        left: px + 6,
                        top: all_y,
                        right: px + sc(244, dpi),
                        bottom: all_y + row_h - 2,
                    },
                    blend(th.popup_bg, th.hover_bg, ht),
                    6,
                );
            }
            draw_icon(
                hdc,
                Icon::StarFilled,
                px + sc(20, dpi),
                all_y + (row_h - 2) / 2,
                fav_sz,
                th.gold,
            );
            text_at(
                hdc,
                px + sc(36, dpi),
                all_y,
                sc(202, dpi),
                row_h - 2,
                "All bookmarks",
                th.accent,
                false,
            );
        }

        if s.menu_open {
            let row_h = sc(32, dpi);
            let mh = MENU_ITEMS.len() as i32 * row_h + 16;
            let mr = RECT {
                left: w - sc(260, dpi),
                top: th_px + bh_px + dy,
                right: w - 8,
                bottom: th_px + bh_px + dy + mh,
            };
            fill_round_shadow(hdc, &mr, th.popup_bg, th.border, 12);
            if s.anim.menu_row_y.initialized && matches!(s.hover, HoverTarget::MenuItem(_)) {
                let gy = (s.anim.menu_row_y.pos.round() as i32) + dy;
                if gy >= mr.top + 4 && gy + row_h - 2 <= mr.bottom {
                    fill_round(
                        hdc,
                        &RECT {
                            left: mr.left + 6,
                            top: gy,
                            right: mr.right - 6,
                            bottom: gy + row_h - 2,
                        },
                        th.hover_bg,
                        7,
                    );
                }
            }
            SelectObject(hdc, fonts.ui as *mut c_void);
            let m_ico = super::golden(sc(26, dpi));
            for (i, (icon, item)) in MENU_ITEMS.iter().enumerate() {
                let iy = mr.top + 8 + i as i32 * row_h;
                if !s.anim.menu_row_y.initialized && s.hover == HoverTarget::MenuItem(i as i32) {
                    fill_round(
                        hdc,
                        &RECT {
                            left: mr.left + 6,
                            top: iy,
                            right: mr.right - 6,
                            bottom: iy + row_h - 2,
                        },
                        blend(th.popup_bg, th.hover_bg, ht),
                        7,
                    );
                }
                let is_last = i == MENU_ITEMS.len() - 1;
                let clr = if is_last { th.danger } else { th.text };
                draw_icon(
                    hdc,
                    *icon,
                    mr.left + sc(20, dpi),
                    iy + (row_h - 2) / 2,
                    m_ico,
                    if is_last { th.danger } else { th.dim },
                );
                text_at(
                    hdc,
                    mr.left + sc(38, dpi),
                    iy,
                    mr.right - mr.left - sc(46, dpi),
                    row_h - 2,
                    item,
                    clr,
                    false,
                );
            }
        }

        if let Some(cm) = &s.context_menu {
            let cm_w = sc(244, dpi);
            let row_h = sc(32, dpi);
            let mh = cm.items.len() as i32 * row_h + 12;
            let cy0 = cm.y + dy;
            let cr = RECT {
                left: cm.x,
                top: cy0,
                right: cm.x + cm_w,
                bottom: cy0 + mh,
            };
            fill_round_shadow(hdc, &cr, th.popup_bg, th.border, 12);
            if s.anim.menu_row_y.initialized && matches!(s.hover, HoverTarget::ContextItem(_)) {
                let gy = (s.anim.menu_row_y.pos.round() as i32) + dy;
                if gy >= cr.top + 4 && gy + row_h - 2 <= cr.bottom {
                    fill_round(
                        hdc,
                        &RECT {
                            left: cm.x + 6,
                            top: gy,
                            right: cm.x + cm_w - 6,
                            bottom: gy + row_h - 2,
                        },
                        th.hover_bg,
                        7,
                    );
                }
            }
            SelectObject(hdc, fonts.ui as *mut c_void);
            for (i, (label, _)) in cm.items.iter().enumerate() {
                let iy = cy0 + 6 + i as i32 * row_h;
                if !s.anim.menu_row_y.initialized && s.hover == HoverTarget::ContextItem(i) {
                    fill_round(
                        hdc,
                        &RECT {
                            left: cm.x + 6,
                            top: iy,
                            right: cm.x + cm_w - 6,
                            bottom: iy + row_h - 2,
                        },
                        blend(th.popup_bg, th.hover_bg, ht),
                        7,
                    );
                }
                text_at(hdc, cm.x + 14, iy, cm_w - 28, row_h - 2, label, th.text, false);
            }
        }

        if s.shield_popup_open {
            paint_shield_popup(s, hdc, w, dpi, th_px, bh_px);
        }

        if s.palette_open {
            paint_command_palette(s, hdc, w, h, dpi);
        }

        if let Some(ref hu) = s.hover_url {
            SelectObject(hdc, fonts.ui_small as *mut c_void);
            let bw = (text_width(hdc, hu) + 24).min(w / 2).max(120);
            let br = RECT {
                left: 6,
                top: h - 26,
                right: 6 + bw,
                bottom: h - 4,
            };
            fill_round_border(hdc, &br, th.popup_bg, th.border, 1, 6);
            text_at(hdc, 14, h - 25, bw - 16, 20, hu, th.dim, false);
        }

        paint_security_prompt(s, hdc, w, dpi);
        super::chrome::paint_fullscreen_banner(s, hdc, w, dpi);
        paint_toast(s, hdc, w, h, dpi);
    }
}

/// Floating host-owned prompt bar for permissions, external URI schemes, and risky downloads.
pub unsafe fn paint_security_prompt(s: &State, hdc: HDC, w: i32, dpi: i32) {
    let Some(ref p) = s.sec_prompt else {
        return;
    };
    let th = s.theme;
    let fonts = s.fonts_ref();
    let top = s.top_h();
    let btns = prompt_btn_rects(w, top, dpi);
    let bw = sc(560, dpi).min((w - sc(32, dpi)).max(sc(300, dpi)));
    let bx = (w - bw) / 2;
    let by = top + sc(8, dpi);
    let bh = sc(44, dpi);
    let accent = if p.is_danger { th.danger } else { th.gold };
    let text_right = if !p.allow_label.is_empty() { btns[1].0 - sc(10, dpi) } else { btns[0].0 - sc(10, dpi) };

    unsafe {
        fill_round_shadow(
            hdc,
            &RECT { left: bx, top: by, right: bx + bw, bottom: by + bh },
            th.popup_bg,
            blend(th.border, accent, 0.55),
            12,
        );
        let icon = match p.kind {
            "download" => Icon::Download,
            "permission" => Icon::Lock,
            _ => Icon::ShieldAlert,
        };
        draw_icon(hdc, icon, bx + sc(22, dpi), by + bh / 2, sc(18, dpi), accent);
        SelectObject(hdc, fonts.ui_bold as *mut c_void);
        text_at(hdc, bx + sc(38, dpi), by + sc(4, dpi), (text_right - bx - sc(38, dpi)).max(60), sc(18, dpi), &p.title, th.text, false);
        SelectObject(hdc, fonts.ui_small as *mut c_void);
        text_at(hdc, bx + sc(38, dpi), by + sc(22, dpi), (text_right - bx - sc(38, dpi)).max(60), sc(16, dpi), &p.detail, th.dim, false);

        let deny_hov = s.hover_alpha(&HoverTarget::PromptBtn(0));
        let dr = RECT { left: btns[0].0, top: btns[0].1, right: btns[0].2, bottom: btns[0].3 };
        fill_round(hdc, &dr, blend(accent, th.text, deny_hov * 0.14), 8);
        SelectObject(hdc, fonts.ui_bold as *mut c_void);
        text_at(hdc, dr.left, dr.top, dr.right - dr.left, dr.bottom - dr.top, p.deny_label, rgb(16, 18, 22), true);

        if !p.allow_label.is_empty() {
            let ahov = s.hover_alpha(&HoverTarget::PromptBtn(1));
            let ar = RECT { left: btns[1].0, top: btns[1].1, right: btns[1].2, bottom: btns[1].3 };
            fill_round_border(hdc, &ar, blend(th.surface_hi, th.hover_bg, ahov), th.border, 1, 8);
            SelectObject(hdc, fonts.ui as *mut c_void);
            text_at(hdc, ar.left, ar.top, ar.right - ar.left, ar.bottom - ar.top, p.allow_label, th.text, true);
        }
    }
}

pub unsafe fn paint_shield_popup(s: &State, hdc: HDC, w: i32, dpi: i32, th_px: i32, bh_px: i32) {
    let th = s.theme;
    let fonts = s.fonts_ref();
    let ht = s.anim.hover_t;
    let dy = ((1.0 - s.anim.shield_t) * sc(-8, dpi) as f32).round() as i32;
    let (field_x, _) = field_rect(w, dpi);
    let (px, py0, px1, py1) = shield_popup_rect(w, th_px, bh_px, dpi, field_x);
    let py = py0 + dy;
    let pw = px1 - px;
    let pr = RECT { left: px, top: py, right: px1, bottom: py1 + dy };

    let tab = &s.tabs[s.active];
    let host = if tab.is_new_tab() {
        "New Tab"
    } else if tab.url.starts_with("lumen://") {
        "Lumen Internal"
    } else {
        host_slice(&tab.url)
    };
    let is_http_web = tab.url.starts_with("http");
    let (sh_icon, sh_clr, sh_label) =
        if tab.status.starts_with("BLOCKED") || tab.security_warning.is_some() {
            (Icon::ShieldAlert, th.danger, "Security Warning / Blocked")
        } else if tab.shield_paused {
            (Icon::ShieldAlert, th.gold, "Shield Paused on Site")
        } else if tab.url.starts_with("http://") {
            (Icon::ShieldAlert, th.gold, "Unencrypted HTTP")
        } else if s.private_mode || tab.private {
            (Icon::ShieldCheck, rgb(192, 132, 252), "Private & Isolated")
        } else {
            (Icon::ShieldCheck, th.green, "Protected & Isolated")
        };

    unsafe {
        fill_round_shadow(hdc, &pr, th.popup_bg, th.border, 14);
        draw_icon(hdc, sh_icon, px + sc(26, dpi), py + sc(28, dpi), super::golden(sc(34, dpi)), sh_clr);
        SelectObject(hdc, fonts.ui_bold as *mut c_void);
        text_at(hdc, px + sc(48, dpi), py + sc(12, dpi), pw - sc(62, dpi), sc(20, dpi), host, th.text, false);
        SelectObject(hdc, fonts.ui_small as *mut c_void);
        text_at(hdc, px + sc(48, dpi), py + sc(31, dpi), pw - sc(62, dpi), sc(18, dpi), sh_label, sh_clr, false);

        // Compact status badges row (TLS / Site Isolation / blocked stats)
        let badges_y = py + sc(56, dpi);
        let badge_h = sc(22, dpi);
        let tls_lbl = if tab.url.starts_with("https://") {
            "TLS 1.2/1.3"
        } else if tab.url.starts_with("http://") {
            "HTTP Only"
        } else {
            "Local Page"
        };
        let mut bx = px + sc(14, dpi);
        let mut stats_buf = [0u8; 40];
        let blocked_txt = fmt_prefix_suffix_u64(&mut stats_buf, b"Blocked: ", s.wv.adblock_count(), b"");
        for (lbl, clr, icon_opt) in [
            (
                tls_lbl,
                if tab.url.starts_with("https://") { th.green } else { th.dim },
                if tab.url.starts_with("https://") { Some(Icon::Lock) } else { None },
            ),
            ("Site Isolation", th.accent, None),
            (blocked_txt, th.text, None),
        ] {
            let icon_pad = if icon_opt.is_some() { sc(14, dpi) } else { 0 };
            let bw = (text_width(hdc, lbl) + sc(16, dpi) + icon_pad).min(pw - sc(24, dpi));
            if bx + bw > px1 - sc(10, dpi) {
                break;
            }
            let br = RECT { left: bx, top: badges_y, right: bx + bw, bottom: badges_y + badge_h };
            fill_round(hdc, &br, th.surface_hi, 7);
            if let Some(ic) = icon_opt {
                draw_icon(hdc, ic, br.left + sc(10, dpi), br.top + badge_h / 2, sc(11, dpi), clr);
            }
            text_at(hdc, br.left + icon_pad, br.top, bw - icon_pad, badge_h, lbl, clr, true);
            bx += bw + sc(6, dpi);
        }

        hline(hdc, px + 12, py + sc(90, dpi), px1 - 12, th.border);

        let rows: [(Icon, &str, &str, u32); SHIELD_ROW_COUNT] = [
            (
                if tab.shield_paused { Icon::ShieldCheck } else { Icon::ShieldAlert },
                if !is_http_web {
                    "Shield Active on Web Pages"
                } else if tab.shield_paused {
                    "Resume Shield on This Site"
                } else {
                    "Pause Shield on This Site"
                },
                if tab.shield_paused { "Paused" } else if is_http_web { "On" } else { "Auto" },
                if tab.shield_paused { th.gold } else { th.green },
            ),
            (
                Icon::Bolt,
                "Strip Tracking Parameters",
                if s.settings.strip_tracking { "On" } else { "Off" },
                if s.settings.strip_tracking { th.green } else { th.dim },
            ),
            (
                Icon::ShieldAlert,
                "Homograph Phishing Guard",
                if s.settings.homograph_guard { "On" } else { "Off" },
                if s.settings.homograph_guard { th.green } else { th.dim },
            ),
            (Icon::ShieldCheck, "Security Dashboard", "Open", th.accent),
            (Icon::Trash, "Clear Cookies & Cache", "Run", th.danger),
        ];

        let row_h = sc(32, dpi);
        SelectObject(hdc, fonts.ui as *mut c_void);
        for (i, (ico, lbl, state_lbl, sclr)) in rows.iter().enumerate() {
            let iy = py + sc(104, dpi) + i as i32 * row_h;
            let ir = RECT { left: px + 10, top: iy, right: px1 - 10, bottom: iy + row_h - 4 };
            if s.hover == HoverTarget::ShieldItem(i) {
                fill_round(hdc, &ir, blend(th.popup_bg, th.hover_bg, ht), 7);
            }
            let cy = (ir.top + ir.bottom) / 2;
            draw_icon(hdc, *ico, ir.left + sc(13, dpi), cy, super::golden(row_h), *sclr);
            text_at(hdc, ir.left + sc(30, dpi), ir.top, ir.right - ir.left - sc(86, dpi), row_h - 4, lbl, th.text, false);
            SelectObject(hdc, fonts.ui_small as *mut c_void);
            text_at(hdc, ir.right - sc(54, dpi), ir.top, sc(48, dpi), row_h - 4, state_lbl, *sclr, true);
            SelectObject(hdc, fonts.ui as *mut c_void);
        }
    }
}

pub unsafe fn paint_command_palette(s: &State, hdc: HDC, w: i32, h: i32, dpi: i32) {
    let th = s.theme;
    let fonts = s.fonts_ref();
    let items = palette_items(s);
    let dy = ((1.0 - s.anim.palette_t) * sc(-12, dpi) as f32).round() as i32;
    let (px, py0, px1, py1) = palette_rect(w, h, dpi, items.len());
    let py = py0 + dy;
    let pw = px1 - px;
    let pr = RECT { left: px, top: py, right: px1, bottom: py1 + dy };

    unsafe {
        // Double ambient shadow for frosted floating depth without costly full-screen pixel blend
        let outer = RECT { left: pr.left - 2, top: pr.top - 2, right: pr.right + 2, bottom: pr.bottom + 4 };
        super::gfx::drop_shadow_aa(hdc, &outer, 16.0);
        fill_round_shadow(hdc, &pr, th.popup_bg, blend(th.border, th.accent, 0.35), 16);

        // Input row
        draw_icon(hdc, Icon::Command, px + sc(24, dpi), py + sc(26, dpi), super::golden(sc(28, dpi)), th.accent);
        SelectObject(hdc, fonts.h3 as *mut c_void);
        let q = s.palette_query.as_str();
        let shown = if q.is_empty() {
            "Type a command, page, or bookmark…"
        } else {
            q
        };
        text_at(
            hdc,
            px + sc(44, dpi),
            py + sc(10, dpi),
            pw - sc(112, dpi),
            sc(32, dpi),
            shown,
            if q.is_empty() { th.dim } else { th.text },
            false,
        );
        if s.blink_on {
            let qw = if q.is_empty() { 0 } else { text_width(hdc, q).min(pw - sc(116, dpi)) };
            fill_rect(
                hdc,
                &RECT {
                    left: px + sc(44, dpi) + qw + 1,
                    top: py + sc(15, dpi),
                    right: px + sc(46, dpi) + qw + 1,
                    bottom: py + sc(37, dpi),
                },
                th.accent,
            );
        }
        // ESC keycap pill
        let esc_r = RECT { left: px1 - sc(54, dpi), top: py + sc(15, dpi), right: px1 - sc(16, dpi), bottom: py + sc(37, dpi) };
        fill_round_border(hdc, &esc_r, th.surface_hi, th.border, 1, 6);
        SelectObject(hdc, fonts.ui_small as *mut c_void);
        text_at(hdc, esc_r.left, esc_r.top, esc_r.right - esc_r.left, esc_r.bottom - esc_r.top, "ESC", th.dim, true);
        hline(hdc, px + 14, py + sc(48, dpi), px1 - 14, th.border);

        let row_h = sc(34, dpi);
        let list_y = py + sc(52, dpi);
        if items.is_empty() {
            SelectObject(hdc, fonts.ui as *mut c_void);
            text_at(hdc, px + 16, list_y, pw - 32, row_h, "No matching commands or bookmarks", th.dim, true);
            return;
        }
        for (i, item) in items.iter().enumerate() {
            let iy = list_y + i as i32 * row_h;
            let ir = RECT { left: px + 10, top: iy + 2, right: px1 - 10, bottom: iy + row_h - 2 };
            let sel = s.palette_sel == i || s.hover == HoverTarget::PaletteItem(i);
            if sel {
                fill_round_border(
                    hdc,
                    &ir,
                    blend(th.popup_bg, th.accent, 0.20),
                    blend(th.border, th.accent, 0.45),
                    1,
                    8,
                );
            }
            let cy = (ir.top + ir.bottom) / 2;
            draw_icon(hdc, item.icon, ir.left + sc(16, dpi), cy, super::golden(sc(26, dpi)), if sel { th.accent } else { th.icon });
            SelectObject(hdc, if sel { fonts.ui_bold } else { fonts.ui } as *mut c_void);
            let hint_reserve = if item.hint.is_empty() { sc(46, dpi) } else { sc(142, dpi) };
            text_at(hdc, ir.left + sc(36, dpi), ir.top, ir.right - ir.left - hint_reserve, ir.bottom - ir.top, &item.label, th.text, false);
            if !item.hint.is_empty() {
                SelectObject(hdc, fonts.ui_small as *mut c_void);
                let hw = (text_width(hdc, item.hint) + sc(14, dpi)).min(sc(104, dpi));
                let hr = RECT { left: ir.right - hw - sc(6, dpi), top: ir.top + sc(4, dpi), right: ir.right - sc(6, dpi), bottom: ir.bottom - sc(4, dpi) };
                fill_round(hdc, &hr, th.surface_hi, 5);
                text_at(hdc, hr.left, hr.top, hw, hr.bottom - hr.top, item.hint, if sel { th.accent } else { th.dim }, true);
            }
        }
    }
}

pub unsafe fn paint_toast(s: &State, hdc: HDC, w: i32, h: i32, dpi: i32) {
    if s.toast_msg.is_empty() {
        return;
    }
    let Some(until) = s.toast_until else {
        return;
    };
    let now = Instant::now();
    if now >= until {
        return;
    }
    let remain = until.duration_since(now).as_secs_f32();
    let fade_out = if remain < 0.25 { remain / 0.25 } else { 1.0 };
    let t_in = ease_out_cubic(s.anim.toast_t);
    let offset = ((1.0 - t_in * fade_out) * sc(16, dpi) as f32).round() as i32;

    let th = s.theme;
    let fonts = s.fonts_ref();
    unsafe {
        SelectObject(hdc, fonts.ui_bold as *mut c_void);
        let tw = (text_width(hdc, &s.toast_msg) + sc(56, dpi))
            .clamp(sc(160, dpi), (w - sc(36, dpi)).max(sc(160, dpi)));
        let th_h = sc(34, dpi);
        let tx = (w - tw) / 2;
        let ty = h - sc(48, dpi) + offset;
        let tr = RECT { left: tx, top: ty, right: tx + tw, bottom: ty + th_h };
        let accent = if s.toast_is_err { th.danger } else { th.green };
        fill_round_shadow(hdc, &tr, th.popup_bg, blend(th.border, accent, 0.55), 17);
        draw_icon(
            hdc,
            if s.toast_is_err { Icon::ShieldAlert } else { Icon::Check },
            tx + sc(20, dpi),
            ty + th_h / 2,
            super::golden(sc(26, dpi)),
            accent,
        );
        text_at(hdc, tx + sc(34, dpi), ty, tw - sc(46, dpi), th_h, &s.toast_msg, th.text, false);
    }
}
