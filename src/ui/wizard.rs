//! Apple-style interactive First-Run Onboarding Wizard (`lumen://welcome`)
//! and Anti-Bot / Anti-Spam Bug Ticket Composer (`lumen://ticket`).

use std::ffi::c_void;

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::{HDC, SelectObject};

use crate::app::state::State;
use crate::store::SEARCH_ENGINES;
use crate::theme::{ACCENT_COUNT, ACCENT_NAMES_EN, accent_pair, blend, rgb};
use crate::ticket::{CATEGORIES_EN, SUPPORT_EMAIL};

use super::gfx::{argb, fill_circle_aa, stroke_circle_aa};
use super::hit::HoverTarget;
use super::icons::{Icon, draw_icon, paint_brand_icon};
use super::{Fonts, draw_wrapped, fill_rect, fill_round, fill_round_border, fill_round_shadow, golden, sc, text_at, text_width};

pub unsafe fn paint_onboarding(s: &mut State, hdc: HDC, w: i32, h: i32) {
    s.onboard_regions.clear();
    let th = s.theme;
    let dpi = s.dpi;
    let top = s.top_h();
    let step = s.onboard_step.min(2);
    let slide_dx = s.anim.onboard_slide.pos.round() as i32;
    s.ensure_fonts();
    let fptr = s.fonts_ref() as *const Fonts;

    let card_w = (w - sc(80, dpi)).clamp(sc(420, dpi), sc(760, dpi));
    let card_h = (h - top - sc(64, dpi)).clamp(sc(420, dpi), sc(560, dpi));
    let cx = w / 2 + slide_dx;
    let card_x = cx - card_w / 2;
    let card_y = top + ((h - top - card_h) / 2).max(sc(20, dpi));

    unsafe {
        let fonts = &*fptr;
        let card_r = RECT {
            left: card_x,
            top: card_y,
            right: card_x + card_w,
            bottom: card_y + card_h,
        };
        fill_round_shadow(hdc, &card_r, th.surface, th.border, 18);

        // Top step indicator pills
        let steps = ["1. Appearance", "2. Search Engine", "3. Import Data"];
        let pill_w = sc(126, dpi);
        let pill_h = sc(28, dpi);
        let gap = sc(10, dpi);
        let px0 = cx - (pill_w * 3 + gap * 2) / 2;
        let py0 = card_y + sc(22, dpi);
        SelectObject(hdc, fonts.ui_small as *mut c_void);
        for (i, lbl) in steps.iter().enumerate() {
            let x = px0 + i as i32 * (pill_w + gap);
            let r = RECT { left: x, top: py0, right: x + pill_w, bottom: py0 + pill_h };
            let active = step == i;
            let done = i < step;
            let idx = s.onboard_regions.len();
            let hov = s.hover_alpha(&HoverTarget::OnboardItem(idx));
            let bg = if active {
                blend(th.surface_hi, th.accent, 0.24)
            } else if hov > 0.01 {
                blend(th.surface_hi, th.hover_bg, hov)
            } else {
                th.field_bg
            };
            let bd = if active { th.accent } else if done { th.green } else { th.border };
            fill_round_border(hdc, &r, bg, bd, 1, 14);
            let tc = if active { th.accent } else if done { th.green } else { th.dim };
            text_at(hdc, r.left + 6, r.top, pill_w - 12, pill_h, lbl, tc, true);
            s.onboard_regions.push((r.left, r.top, r.right, r.bottom, format!("onboard:step:{i}")));
        }

        let emb_r = golden(sc(72, dpi)) / 2;
        paint_brand_icon(hdc, cx, py0 + pill_h + sc(34, dpi), emb_r, th.accent_idx, th.accent, th.accent_deep);

        match step {
            0 => {
                SelectObject(hdc, fonts.h1 as *mut c_void);
                text_at(
                    hdc,
                    card_x + sc(24, dpi),
                    py0 + pill_h + sc(62, dpi),
                    card_w - sc(48, dpi),
                    sc(34, dpi),
                    "Make Lumen Yours",
                    th.text,
                    true,
                );
                SelectObject(hdc, fonts.ui as *mut c_void);
                text_at(
                    hdc,
                    card_x + sc(24, dpi),
                    py0 + pill_h + sc(96, dpi),
                    card_w - sc(48, dpi),
                    sc(22, dpi),
                    "Choose dark or light appearance and your favorite accent color.",
                    th.dim,
                    true,
                );

                // Dark vs Light preview cards
                let m_w = sc(210, dpi);
                let m_h = sc(108, dpi);
                let m_gap = sc(20, dpi);
                let mx0 = cx - (m_w * 2 + m_gap) / 2;
                let my = py0 + pill_h + sc(130, dpi);
                for (mi, (is_dark, title, sub)) in [
                    (true, "Dark Obsidian", "Easy on the eyes, deep contrast"),
                    (false, "Frosted Light", "Clean airy daylight palette"),
                ]
                .iter()
                .enumerate()
                {
                    let x = mx0 + mi as i32 * (m_w + m_gap);
                    let mr = RECT { left: x, top: my, right: x + m_w, bottom: my + m_h };
                    let selected = s.settings.dark_mode == *is_dark;
                    let idx = s.onboard_regions.len();
                    let hov = s.hover_alpha(&HoverTarget::OnboardItem(idx));
                    let fill = if *is_dark { rgb(22, 24, 30) } else { rgb(245, 247, 252) };
                    let fg = if *is_dark { rgb(238, 240, 245) } else { rgb(24, 26, 32) };
                    let dim = if *is_dark { rgb(146, 152, 166) } else { rgb(100, 106, 118) };
                    let bd = if selected {
                        th.accent
                    } else if hov > 0.01 {
                        blend(th.border, th.accent, hov * 0.7)
                    } else {
                        th.border
                    };
                    fill_round_border(hdc, &mr, fill, bd, if selected { 2 } else { 1 }, 14);
                    // Mini preview chrome strip inside mode card
                    let bar = RECT { left: x + sc(14, dpi), top: my + sc(14, dpi), right: x + m_w - sc(14, dpi), bottom: my + sc(34, dpi) };
                    fill_round(hdc, &bar, if *is_dark { rgb(36, 40, 50) } else { rgb(224, 229, 240) }, 8);
                    fill_circle_aa(hdc, (x + sc(26, dpi)) as f32, (my + sc(24, dpi)) as f32, sc(4, dpi) as f32, argb(255, th.accent));
                    SelectObject(hdc, fonts.ui_bold as *mut c_void);
                    text_at(hdc, x + sc(14, dpi), my + sc(48, dpi), m_w - sc(28, dpi), sc(22, dpi), title, fg, true);
                    SelectObject(hdc, fonts.ui_small as *mut c_void);
                    text_at(hdc, x + sc(14, dpi), my + sc(72, dpi), m_w - sc(28, dpi), sc(20, dpi), sub, dim, true);
                    s.onboard_regions.push((
                        mr.left,
                        mr.top,
                        mr.right,
                        mr.bottom,
                        if *is_dark { "onboard:theme:dark".into() } else { "onboard:theme:light".into() },
                    ));
                }

                // 5 Accent color swatches
                let sw_y = my + m_h + sc(34, dpi);
                let sw_r = sc(18, dpi);
                let sw_step = sc(84, dpi);
                let sx0 = cx - (sw_step * (ACCENT_COUNT as i32 - 1)) / 2;
                SelectObject(hdc, fonts.ui_small as *mut c_void);
                for i in 0..ACCENT_COUNT {
                    let sx = sx0 + i as i32 * sw_step;
                    let (acc, _) = accent_pair(i, s.settings.dark_mode);
                    let selected = s.settings.accent_color == i;
                    let idx = s.onboard_regions.len();
                    let hov = s.hover_alpha(&HoverTarget::OnboardItem(idx));
                    let r_hit = sw_r + sc(8, dpi);
                    if selected {
                        stroke_circle_aa(hdc, sx as f32, sw_y as f32, (sw_r + sc(5, dpi)) as f32, 2.2, argb(255, acc));
                    } else if hov > 0.01 {
                        stroke_circle_aa(hdc, sx as f32, sw_y as f32, (sw_r + sc(4, dpi)) as f32, 1.5, argb((hov * 180.0) as u8, acc));
                    }
                    fill_circle_aa(hdc, sx as f32, sw_y as f32, sw_r as f32, argb(255, acc));
                    if selected {
                        draw_icon(hdc, Icon::Check, sx, sw_y, golden(sw_r * 2), rgb(255, 255, 255));
                    }
                    text_at(
                        hdc,
                        sx - sc(38, dpi),
                        sw_y + sw_r + sc(8, dpi),
                        sc(76, dpi),
                        sc(18, dpi),
                        ACCENT_NAMES_EN[i],
                        if selected { th.text } else { th.dim },
                        true,
                    );
                    s.onboard_regions.push((
                        sx - r_hit,
                        sw_y - r_hit,
                        sx + r_hit,
                        sw_y + r_hit + sc(22, dpi),
                        format!("onboard:accent:{i}"),
                    ));
                }
            }
            1 => {
                SelectObject(hdc, fonts.h1 as *mut c_void);
                text_at(
                    hdc,
                    card_x + sc(24, dpi),
                    py0 + pill_h + sc(62, dpi),
                    card_w - sc(48, dpi),
                    sc(34, dpi),
                    "Pick Your Default Search Engine",
                    th.text,
                    true,
                );
                SelectObject(hdc, fonts.ui as *mut c_void);
                text_at(
                    hdc,
                    card_x + sc(24, dpi),
                    py0 + pill_h + sc(96, dpi),
                    card_w - sc(48, dpi),
                    sc(22, dpi),
                    "You can switch search providers anytime on the New Tab page or in Settings.",
                    th.dim,
                    true,
                );

                let bw = sc(280, dpi);
                let bh = sc(44, dpi);
                let bgap = sc(14, dpi);
                let bx0 = cx - (bw * 2 + bgap) / 2;
                let by0 = py0 + pill_h + sc(136, dpi);
                for (i, (name, _)) in SEARCH_ENGINES.iter().enumerate() {
                    let col = (i as i32) % 2;
                    let row = (i as i32) / 2;
                    let x = bx0 + col * (bw + bgap);
                    let y = by0 + row * (bh + sc(10, dpi));
                    let r = RECT { left: x, top: y, right: x + bw, bottom: y + bh };
                    let sel = s.settings.search_engine == i;
                    let idx = s.onboard_regions.len();
                    let hov = s.hover_alpha(&HoverTarget::OnboardItem(idx));
                    let bg = if sel {
                        blend(th.surface, th.accent, 0.20)
                    } else if hov > 0.01 {
                        blend(th.field_bg, th.hover_bg, hov)
                    } else {
                        th.field_bg
                    };
                    let bd = if sel { th.accent } else if hov > 0.01 { blend(th.border, th.accent, hov * 0.6) } else { th.border };
                    fill_round_border(hdc, &r, bg, bd, if sel { 2 } else { 1 }, 12);
                    draw_icon(hdc, Icon::Search, x + sc(22, dpi), y + bh / 2, golden(sc(26, dpi)), if sel { th.accent } else { th.dim });
                    SelectObject(hdc, if sel { fonts.ui_bold } else { fonts.ui } as *mut c_void);
                    text_at(hdc, x + sc(40, dpi), y, bw - sc(70, dpi), bh, name, th.text, false);
                    if sel {
                        draw_icon(hdc, Icon::Check, x + bw - sc(20, dpi), y + bh / 2, golden(sc(24, dpi)), th.accent);
                    }
                    s.onboard_regions.push((r.left, r.top, r.right, r.bottom, format!("onboard:engine:{i}")));
                }
            }
            _ => {
                SelectObject(hdc, fonts.h1 as *mut c_void);
                text_at(
                    hdc,
                    card_x + sc(24, dpi),
                    py0 + pill_h + sc(62, dpi),
                    card_w - sc(48, dpi),
                    sc(34, dpi),
                    "Import From Your Other Browsers?",
                    th.text,
                    true,
                );
                SelectObject(hdc, fonts.ui as *mut c_void);
                text_at(
                    hdc,
                    card_x + sc(24, dpi),
                    py0 + pill_h + sc(96, dpi),
                    card_w - sc(48, dpi),
                    sc(22, dpi),
                    "Bring bookmarks, history & extensions from Chrome or Edge locally, or start fresh.",
                    th.dim,
                    true,
                );

                let list_w = sc(560, dpi);
                let lx = cx - list_w / 2;
                let mut ly = py0 + pill_h + sc(138, dpi);
                if s.detected_browsers.is_empty() {
                    let nr = RECT { left: lx, top: ly, right: lx + list_w, bottom: ly + sc(64, dpi) };
                    fill_round_border(hdc, &nr, th.field_bg, th.border, 1, 12);
                    text_at(hdc, nr.left + 16, nr.top, list_w - 32, sc(64, dpi), "No Chrome or Edge profiles detected — ready to start clean!", th.dim, true);
                } else {
                    for (bi, b) in s.detected_browsers.iter().take(3).enumerate() {
                        let row_h = sc(56, dpi);
                        let rr = RECT { left: lx, top: ly, right: lx + list_w, bottom: ly + row_h };
                        let idx = s.onboard_regions.len();
                        let hov = s.hover_alpha(&HoverTarget::OnboardItem(idx));
                        let bg = if hov > 0.01 { blend(th.field_bg, th.hover_bg, hov) } else { th.field_bg };
                        fill_round_border(hdc, &rr, bg, if hov > 0.01 { blend(th.border, th.accent, hov) } else { th.border }, 1, 12);
                        draw_icon(hdc, Icon::Import, lx + sc(26, dpi), ly + row_h / 2, golden(sc(30, dpi)), th.accent);
                        SelectObject(hdc, fonts.ui_bold as *mut c_void);
                        text_at(hdc, lx + sc(48, dpi), ly + sc(8, dpi), list_w - sc(200, dpi), sc(20, dpi), &b.name, th.text, false);
                        SelectObject(hdc, fonts.ui_small as *mut c_void);
                        let info = format!("{} bookmarks · history: {} · {} extensions", b.bookmarks_count, if b.has_history { "yes" } else { "no" }, b.extensions_count);
                        text_at(hdc, lx + sc(48, dpi), ly + sc(28, dpi), list_w - sc(200, dpi), sc(18, dpi), &info, th.dim, false);
                        let btn_r = RECT { left: lx + list_w - sc(136, dpi), top: ly + sc(12, dpi), right: lx + list_w - sc(12, dpi), bottom: ly + row_h - sc(12, dpi) };
                        fill_round(hdc, &btn_r, th.accent, 10);
                        SelectObject(hdc, fonts.ui_bold as *mut c_void);
                        text_at(hdc, btn_r.left, btn_r.top, btn_r.right - btn_r.left, btn_r.bottom - btn_r.top, "Import All", rgb(255, 255, 255), true);
                        s.onboard_regions.push((rr.left, rr.top, rr.right, rr.bottom, format!("onboard:import:{bi}")));
                        ly += row_h + sc(10, dpi);
                    }
                }
                if !s.import_summary.is_empty() {
                    SelectObject(hdc, fonts.ui_small as *mut c_void);
                    text_at(hdc, lx, ly + sc(4, dpi), list_w, sc(22, dpi), &s.import_summary, th.green, true);
                }
            }
        }

        // Bottom footer action buttons
        let foot_y = card_y + card_h - sc(58, dpi);
        let btn_h = sc(38, dpi);
        if step > 0 {
            let back_r = RECT {
                left: card_x + sc(28, dpi),
                top: foot_y,
                right: card_x + sc(132, dpi),
                bottom: foot_y + btn_h,
            };
            let idx = s.onboard_regions.len();
            let hov = s.hover_alpha(&HoverTarget::OnboardItem(idx));
            fill_round_border(hdc, &back_r, blend(th.field_bg, th.hover_bg, hov), th.border, 1, 12);
            SelectObject(hdc, fonts.ui as *mut c_void);
            text_at(hdc, back_r.left, back_r.top, back_r.right - back_r.left, btn_h, "Back", th.text, true);
            s.onboard_regions.push((back_r.left, back_r.top, back_r.right, back_r.bottom, format!("onboard:step:{}", step - 1)));
        }

        let skip_r = RECT {
            left: card_x + card_w - sc(270, dpi),
            top: foot_y,
            right: card_x + card_w - sc(170, dpi),
            bottom: foot_y + btn_h,
        };
        let s_idx = s.onboard_regions.len();
        let s_hov = s.hover_alpha(&HoverTarget::OnboardItem(s_idx));
        fill_round(hdc, &skip_r, blend(th.surface, th.hover_bg, s_hov), 12);
        SelectObject(hdc, fonts.ui as *mut c_void);
        text_at(hdc, skip_r.left, skip_r.top, skip_r.right - skip_r.left, btn_h, "Skip", th.dim, true);
        s.onboard_regions.push((skip_r.left, skip_r.top, skip_r.right, skip_r.bottom, "onboard:finish".into()));

        let next_r = RECT {
            left: card_x + card_w - sc(158, dpi),
            top: foot_y,
            right: card_x + card_w - sc(28, dpi),
            bottom: foot_y + btn_h,
        };
        let n_idx = s.onboard_regions.len();
        let n_hov = s.hover_alpha(&HoverTarget::OnboardItem(n_idx));
        let next_lbl = if step < 2 { "Continue" } else { "Get Started" };
        let next_act = if step < 2 {
            format!("onboard:step:{}", step + 1)
        } else {
            "onboard:finish".to_string()
        };
        fill_round(hdc, &next_r, blend(th.accent, th.accent_deep, n_hov * 0.35), 12);
        SelectObject(hdc, fonts.ui_bold as *mut c_void);
        text_at(hdc, next_r.left, next_r.top, next_r.right - next_r.left, btn_h, next_lbl, rgb(255, 255, 255), true);
        s.onboard_regions.push((next_r.left, next_r.top, next_r.right, next_r.bottom, next_act));
    }
}

pub unsafe fn paint_ticket(s: &mut State, hdc: HDC, w: i32, _h: i32) {
    s.ticket_regions.clear();
    let th = s.theme;
    let dpi = s.dpi;
    let top = s.top_h();
    let scroll = s.tabs[s.active].scroll;
    s.ensure_fonts();
    let fptr = s.fonts_ref() as *const Fonts;

    let card_w = (w - sc(80, dpi)).clamp(sc(420, dpi), sc(760, dpi));
    let card_x = (w - card_w) / 2;
    let card_y = top + sc(22, dpi) - scroll;
    let card_h = sc(590, dpi);

    unsafe {
        let fonts = &*fptr;
        let card_r = RECT { left: card_x, top: card_y, right: card_x + card_w, bottom: card_y + card_h };
        fill_round_shadow(hdc, &card_r, th.surface, th.border, 16);

        let pad = sc(28, dpi);
        let iw = card_w - pad * 2;
        let x0 = card_x + pad;
        let mut y = card_y + sc(22, dpi);

        draw_icon(hdc, Icon::Bug, x0 + sc(14, dpi), y + sc(14, dpi), golden(sc(32, dpi)), th.accent);
        SelectObject(hdc, fonts.h2 as *mut c_void);
        text_at(hdc, x0 + sc(38, dpi), y, iw - sc(38, dpi), sc(28, dpi), "Report an Issue / Feedback", th.text, false);
        y += sc(30, dpi);
        SelectObject(hdc, fonts.ui_small as *mut c_void);
        let note = format!(
            "Protected by built-in anti-bot & spam filters  ·  Target support email: {SUPPORT_EMAIL}"
        );
        text_at(hdc, x0, y, iw, sc(18, dpi), &note, th.dim, false);
        y += sc(28, dpi);

        // Category chips
        SelectObject(hdc, fonts.ui_small as *mut c_void);
        let mut cx = x0;
        let ch = sc(26, dpi);
        for (i, cat) in CATEGORIES_EN.iter().enumerate() {
            let cw = text_width(hdc, cat) + sc(20, dpi);
            if cx + cw > x0 + iw {
                cx = x0;
                y += ch + sc(6, dpi);
            }
            let r = RECT { left: cx, top: y, right: cx + cw, bottom: y + ch };
            let sel = s.ticket.category == i;
            let idx = s.ticket_regions.len();
            let hov = s.hover_alpha(&HoverTarget::TicketItem(idx));
            let bg = if sel {
                blend(th.surface, th.accent, 0.24)
            } else {
                blend(th.field_bg, th.hover_bg, hov)
            };
            fill_round_border(hdc, &r, bg, if sel { th.accent } else { th.border }, 1, 13);
            text_at(hdc, r.left + 4, r.top, cw - 8, ch, cat, if sel { th.accent } else { th.dim }, true);
            s.ticket_regions.push((r.left, r.top, r.right, r.bottom, format!("ticket:cat:{i}")));
            cx += cw + sc(8, dpi);
        }
        y += ch + sc(18, dpi);

        // Helper closure-style paint for input boxes
        let fields: [(usize, &str, &str, &str, i32); 4] = [
            (0, "Summary Title *", &s.ticket.title, "Short title (at least 4 characters)", sc(36, dpi)),
            (1, "Description / Steps to Reproduce *", &s.ticket.description, "What happened? Which website or action triggered it?", sc(108, dpi)),
            (2, "Your Email (optional)", &s.ticket.from_email, "optional@domain.com", sc(36, dpi)),
            (
                3,
                "Anti-Bot Check *",
                &s.ticket.math_answer,
                "Type the sum",
                sc(36, dpi),
            ),
        ];

        for (fid, label, val, ph, fh) in fields {
            let lbl_text = if fid == 3 {
                format!("Security Check: What is {} + {} ? *", s.ticket.math_a, s.ticket.math_b)
            } else {
                label.to_string()
            };
            SelectObject(hdc, fonts.ui_bold as *mut c_void);
            text_at(hdc, x0, y, iw, sc(18, dpi), &lbl_text, th.text, false);
            y += sc(20, dpi);

            let box_w = if fid == 3 { sc(220, dpi) } else { iw };
            let r = RECT { left: x0, top: y, right: x0 + box_w, bottom: y + fh };
            let focused = s.ticket.active_field == fid;
            let idx = s.ticket_regions.len();
            let hov = s.hover_alpha(&HoverTarget::TicketItem(idx));
            let bg = if focused { th.field_focus } else { blend(th.field_bg, th.hover_bg, hov * 0.4) };
            let bd = if focused { th.border_focus } else { th.border };
            fill_round_border(hdc, &r, bg, bd, if focused { 2 } else { 1 }, 10);

            SelectObject(hdc, fonts.ui as *mut c_void);
            let shown = if val.is_empty() { ph } else { val };
            let tclr = if val.is_empty() { th.dim } else { th.text };
            if fid == 1 {
                let _ = draw_wrapped(hdc, shown, x0 + sc(12, dpi), y + sc(8, dpi), box_w - sc(24, dpi), tclr);
            } else {
                text_at(hdc, x0 + sc(12, dpi), y, box_w - sc(24, dpi), fh, shown, tclr, false);
                if focused && s.blink_on {
                    let tw = text_width(hdc, val).min(box_w - sc(28, dpi));
                    fill_rect(
                        hdc,
                        &RECT { left: x0 + sc(12, dpi) + tw + 1, top: y + sc(8, dpi), right: x0 + sc(14, dpi) + tw + 1, bottom: y + fh - sc(8, dpi) },
                        th.accent,
                    );
                }
            }
            s.ticket_regions.push((r.left, r.top, r.right, r.bottom, format!("ticket:field:{fid}")));
            y += fh + sc(12, dpi);
        }

        // Diagnostics checkbox toggle
        let diag_r = RECT { left: x0, top: y, right: x0 + iw, bottom: y + sc(26, dpi) };
        let d_idx = s.ticket_regions.len();
        let d_hov = s.hover_alpha(&HoverTarget::TicketItem(d_idx));
        if d_hov > 0.01 {
            fill_round(hdc, &diag_r, blend(th.surface, th.hover_bg, d_hov), 8);
        }
        let chk_r = RECT { left: x0 + 4, top: y + sc(4, dpi), right: x0 + sc(22, dpi), bottom: y + sc(22, dpi) };
        fill_round_border(
            hdc,
            &chk_r,
            if s.ticket.include_diag { th.accent } else { th.field_bg },
            if s.ticket.include_diag { th.accent } else { th.border },
            1,
            5,
        );
        if s.ticket.include_diag {
            draw_icon(hdc, Icon::Check, (chk_r.left + chk_r.right) / 2, (chk_r.top + chk_r.bottom) / 2, golden(sc(26, dpi)), rgb(255, 255, 255));
        }
        SelectObject(hdc, fonts.ui_small as *mut c_void);
        text_at(
            hdc,
            x0 + sc(30, dpi),
            y,
            iw - sc(32, dpi),
            sc(26, dpi),
            "Attach safe diagnostics (Lumen v0.1.0, RAM stats, DPI, active engine — zero URLs/history)",
            th.dim,
            false,
        );
        s.ticket_regions.push((diag_r.left, diag_r.top, diag_r.right, diag_r.bottom, "ticket:toggle_diag".into()));
        y += sc(34, dpi);

        // Submit + optional Mailto / Copy buttons
        let sub_r = RECT { left: x0, top: y, right: x0 + sc(210, dpi), bottom: y + sc(38, dpi) };
        let sub_idx = s.ticket_regions.len();
        let sub_hov = s.hover_alpha(&HoverTarget::TicketItem(sub_idx));
        fill_round(hdc, &sub_r, blend(th.accent, th.accent_deep, sub_hov * 0.35), 11);
        SelectObject(hdc, fonts.ui_bold as *mut c_void);
        text_at(hdc, sub_r.left, sub_r.top, sub_r.right - sub_r.left, sc(38, dpi), "Verify & Save Ticket", rgb(255, 255, 255), true);
        s.ticket_regions.push((sub_r.left, sub_r.top, sub_r.right, sub_r.bottom, "ticket:submit".into()));

        if s.ticket.last_mailto.is_some() {
            let mail_r = RECT { left: sub_r.right + sc(12, dpi), top: y, right: sub_r.right + sc(198, dpi), bottom: y + sc(38, dpi) };
            let m_idx = s.ticket_regions.len();
            let m_hov = s.hover_alpha(&HoverTarget::TicketItem(m_idx));
            fill_round_border(hdc, &mail_r, blend(th.field_bg, th.hover_bg, m_hov), th.accent, 1, 11);
            text_at(hdc, mail_r.left, mail_r.top, mail_r.right - mail_r.left, sc(38, dpi), "Open in Mail App", th.accent, true);
            s.ticket_regions.push((mail_r.left, mail_r.top, mail_r.right, mail_r.bottom, "ticket:mailto".into()));

            let cp_r = RECT { left: mail_r.right + sc(10, dpi), top: y, right: mail_r.right + sc(140, dpi), bottom: y + sc(38, dpi) };
            let c_idx = s.ticket_regions.len();
            let c_hov = s.hover_alpha(&HoverTarget::TicketItem(c_idx));
            fill_round_border(hdc, &cp_r, blend(th.field_bg, th.hover_bg, c_hov), th.border, 1, 11);
            text_at(hdc, cp_r.left, cp_r.top, cp_r.right - cp_r.left, sc(38, dpi), "Copy Report", th.text, true);
            s.ticket_regions.push((cp_r.left, cp_r.top, cp_r.right, cp_r.bottom, "ticket:copy".into()));
        }
        y += sc(46, dpi);

        if !s.ticket.status_msg.is_empty() {
            SelectObject(hdc, fonts.ui_small as *mut c_void);
            let sclr = if s.ticket.status_ok { th.green } else { th.danger };
            let _ = draw_wrapped(hdc, &s.ticket.status_msg, x0, y, iw, sclr);
        }
    }
    s.tabs[s.active].content_height = card_h + sc(64, dpi);
}
