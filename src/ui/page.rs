//! Page area renderer: document layout, New Tab (Speed Dial), search results, and scrollbar.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::{
    CreatePen, DeleteObject, HDC, LineTo, MoveToEx, PS_SOLID, SelectObject, TextOutW,
};

use crate::app::state::{State, Tab};
use crate::html::{ControlKind, Kind};
use crate::theme::{blend, rgb};
use crate::{cache, image, security};

use super::hit::HoverTarget;
use super::icons::{Icon, draw_icon, paint_brand_icon};
use super::{
    DOC_TOP_PAD, Fonts, HrBox, ImageBox, LineStyle, PAD, RenderedLine, SCROLLBAR_W, SPEED_DIAL,
    TableRowBox, TextRun, VERTICALS, contains_ascii_ci, draw_wrapped, favicon_color, fill_rect,
    fill_round, fill_round_border, fill_round_shadow, fmt_suffix_u64, fmt_u64, hline, line_height,
    sc, search_left_x, source_name, text_at, text_width, vertical_w, with_wide,
};

thread_local! {
    static WORD_WIDTHS: RefCell<HashMap<(usize, u64), i32>> = RefCell::new(HashMap::with_capacity(256));
}

fn rel_luminance(clr: u32) -> f32 {
    let ch = |v: u8| {
        let s = v as f32 / 255.0;
        if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * ch((clr & 0xff) as u8)
        + 0.7152 * ch(((clr >> 8) & 0xff) as u8)
        + 0.0722 * ch(((clr >> 16) & 0xff) as u8)
}

fn contrast_ratio(a: u32, b: u32) -> f32 {
    let (hi, lo) = {
        let la = rel_luminance(a);
        let lb = rel_luminance(b);
        if la >= lb { (la, lb) } else { (lb, la) }
    };
    (hi + 0.05) / (lo + 0.05)
}

/// Ensures inline CSS text colors remain readable against dark or light backgrounds (WCAG >= 3.2).
fn ensure_contrast(fg: u32, bg: u32, fallback: u32) -> u32 {
    if contrast_ratio(fg, bg) >= 3.2 { fg } else { fallback }
}

/// Clamps extreme light/dark inline block backgrounds so they never wash out theme text.
fn safe_inline_bg(bg: u32, main_bg: u32, surface: u32, dark: bool) -> u32 {
    let l = rel_luminance(bg);
    if dark && l > 0.45 {
        blend(surface, bg, 0.18)
    } else if !dark && l < 0.18 {
        blend(surface, bg, 0.15)
    } else if contrast_ratio(bg, main_bg) < 1.05 {
        surface
    } else {
        bg
    }
}

#[inline]
fn word_key(font: usize, word: &str) -> (usize, u64) {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in word.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    (font, h)
}

pub fn layout_active_tab(s: &mut State, hdc: HDC, win_w: i32) {
    let zoom = s.zoom;
    let dpi = s.dpi;
    s.ensure_fonts();
    let fptr = s.fonts_ref() as *const Fonts;
    let tab = &mut s.tabs[s.active];
    unsafe { layout_tab(tab, hdc, &*fptr, win_w, zoom, dpi) };
}

unsafe fn layout_tab(tab: &mut Tab, hdc: HDC, fonts: &Fonts, win_w: i32, zoom: i32, dpi: i32) {
    tab.lines.clear();
    tab.image_boxes.clear();
    tab.table_rows.clear();
    tab.form_boxes.clear();
    tab.hr_boxes.clear();

    let usable_w = (win_w - SCROLLBAR_W - PAD * 4).max(240);
    let col_w = usable_w.min(sc(920, dpi));
    let left_x = ((win_w - SCROLLBAR_W - col_w) / 2).max(PAD * 2);
    let lh = line_height(zoom, dpi);
    let mut y = 8;
    let base_url = tab.final_url.clone();
    WORD_WIDTHS.with(|cell| {
        let mut word_widths = cell.borrow_mut();
        word_widths.clear();

    for (bi, block) in tab.doc.blocks.iter().enumerate() {
        match &block.kind {
            Kind::HorizontalRule => {
                y += 10;
                tab.hr_boxes.push(HrBox { x: left_x, y, w: col_w });
                y += 12;
            }
            Kind::Image { src, alt, width, height, link } => {
                let Some(full_src) = security::safe_href(src, &base_url) else {
                    continue;
                };
                let (iw, ih) = if let Some(dec) = tab.images.get(&full_src) {
                    let max_w = (col_w - 8).min(680);
                    let mut dw = dec.width * zoom / 100;
                    let mut dh = dec.height * zoom / 100;
                    if dw > max_w {
                        dh = (dh as i64 * max_w as i64 / dw as i64).max(24) as i32;
                        dw = max_w;
                    }
                    (dw.max(24), dh.max(24))
                } else {
                    let pw = width.map(|v| (v as i32).clamp(80, 420)).unwrap_or(240);
                    let ph = height.map(|v| (v as i32).clamp(32, 160)).unwrap_or(44);
                    (pw.min(col_w), ph)
                };
                y += 6;
                tab.image_boxes.push(ImageBox {
                    src: full_src,
                    alt: alt.clone(),
                    link: link.clone(),
                    x: left_x,
                    y,
                    w: iw,
                    h: ih,
                });
                y += ih + 10;
            }
            Kind::TableRow { cells, is_header } => {
                let n = cells.len().max(1);
                let weights: Vec<i32> = cells
                    .iter()
                    .map(|c| (c.text.chars().count() as i32).clamp(6, 48))
                    .collect();
                let w_sum: i32 = weights.iter().sum::<i32>().max(1);
                let min_cw = sc(56, dpi).min((col_w / n as i32).max(24));
                let mut col_ws: Vec<i32> = weights
                    .iter()
                    .map(|wt| ((col_w as i64 * *wt as i64 / w_sum as i64) as i32).max(min_cw))
                    .collect();
                let cur_sum: i32 = col_ws.iter().sum();
                if cur_sum > col_w && n > 0 {
                    let excess = cur_sum - col_w;
                    let max_idx = col_ws
                        .iter()
                        .enumerate()
                        .max_by_key(|(_, v)| *v)
                        .map(|(i, _)| i)
                        .unwrap_or(0);
                    col_ws[max_idx] = (col_ws[max_idx] - excess).max(min_cw);
                }
                let mut max_lines = 1i32;
                let mut laid = Vec::with_capacity(n);
                let mut cx = left_x;
                for (ci, c) in cells.iter().enumerate() {
                    let w_here = if ci + 1 == n {
                        (left_x + col_w - cx).max(32)
                    } else {
                        col_ws[ci]
                    };
                    let inner = (w_here - 16).max(24);
                    let approx_chars_per_line = (inner / sc(7, dpi).max(4)).max(4);
                    let est_lines = ((c.text.chars().count() as i32 + approx_chars_per_line - 1)
                        / approx_chars_per_line)
                        .clamp(1, 5);
                    max_lines = max_lines.max(est_lines);
                    laid.push((cx, w_here, c.text.clone(), c.link.clone(), c.is_header));
                    cx += w_here;
                }
                let row_h = (max_lines * lh + 10).max(26);
                tab.table_rows.push(TableRowBox {
                    cells: laid,
                    x: left_x,
                    y,
                    w: col_w,
                    h: row_h,
                    is_header: *is_header,
                });
                y += row_h;
            }
            Kind::FormControl { form_id, kind, value, placeholder, .. } => {
                y += 6;
                let (fw, fh, shown) = match kind {
                    ControlKind::Submit => (
                        150.min(col_w),
                        34,
                        if value.is_empty() {
                            "Submit".to_string()
                        } else {
                            value.clone()
                        },
                    ),
                    _ => (
                        380.min(col_w),
                        32,
                        if placeholder.is_empty() {
                            "Type here…".to_string()
                        } else {
                            placeholder.clone()
                        },
                    ),
                };
                tab.form_boxes.push(super::FormBox {
                    block_idx: bi,
                    form_id: *form_id,
                    kind: *kind,
                    placeholder: shown,
                    x: left_x,
                    y,
                    w: fw,
                    h: fh,
                });
                y += fh + 8;
            }
            _ => {
                let (style, extra_indent, pad_x, row_h, top_gap, bot_gap) = match &block.kind {
                    Kind::Heading(1) => (LineStyle::Heading(1), 0, 0, (lh * 17 / 10).max(28), 14, 10),
                    Kind::Heading(2) => (LineStyle::Heading(2), 0, 0, (lh * 14 / 10).max(24), 12, 8),
                    Kind::Heading(l) => (LineStyle::Heading(*l), 0, 0, (lh * 12 / 10).max(22), 8, 6),
                    Kind::List { depth, .. } => (LineStyle::Normal, (*depth as i32) * 18, 0, lh + 2, 2, 3),
                    Kind::Blockquote => (LineStyle::Blockquote, 14, 12, lh + 3, 6, 8),
                    Kind::CodeBlock => (LineStyle::Code, 6, 10, lh, 6, 8),
                    Kind::NavBar => (LineStyle::Nav, 0, 10, lh + 4, 4, 10),
                    _ => (LineStyle::Normal, 0, 0, lh + 3, 2, 8),
                };
                y += top_gap;

                let box_x = left_x + extra_indent;
                let box_w = (col_w - extra_indent).max(120);
                let text_x = box_x + pad_x;
                let max_x = box_x + box_w - pad_x;

                if style == LineStyle::Code {
                    unsafe { SelectObject(hdc, fonts.code as *mut c_void) };
                    let char_w = unsafe { text_width(hdc, "M") }.max(6);
                    let max_chars = ((max_x - text_x) / char_w).clamp(40, 240) as usize;
                    let mut cur_runs: Vec<TextRun> = Vec::new();
                    let mut cur_plain = String::new();
                    let mut cx = text_x;
                    let mut flush = |runs: &mut Vec<TextRun>, plain: &mut String, y_ref: &mut i32, cx_ref: &mut i32| {
                        if !runs.is_empty() {
                            tab.lines.push(RenderedLine {
                                runs: std::mem::take(runs),
                                plain: std::mem::take(plain),
                                y: *y_ref,
                                h: row_h,
                                style,
                                bg: block.bg,
                                box_x,
                                box_w,
                            });
                            *y_ref += row_h;
                            *cx_ref = text_x;
                        }
                    };
                    for sp in &block.spans {
                        let parts: Vec<&str> = sp.text.split('\n').collect();
                        for (pi, part) in parts.iter().enumerate() {
                            if pi > 0 {
                                flush(&mut cur_runs, &mut cur_plain, &mut y, &mut cx);
                            }
                            let mut rem = *part;
                            while !rem.is_empty() {
                                let avail_chars = (((max_x - cx) / char_w).max(8) as usize).min(max_chars);
                                let mut take = 0usize;
                                let mut end_byte = rem.len();
                                for (idx, _) in rem.char_indices() {
                                    if take >= avail_chars {
                                        end_byte = idx;
                                        break;
                                    }
                                    take += 1;
                                }
                                let seg = &rem[..end_byte];
                                let rw = unsafe { text_width(hdc, seg) };
                                cur_runs.push(TextRun {
                                    x: cx,
                                    w: rw,
                                    text: seg.to_string(),
                                    link: sp.link.clone(),
                                    bold: sp.bold,
                                    italic: sp.italic,
                                    code: true,
                                    underline: sp.underline,
                                    color: sp.color,
                                });
                                cur_plain.push_str(seg);
                                cx += rw;
                                rem = &rem[end_byte..];
                                if !rem.is_empty() {
                                    flush(&mut cur_runs, &mut cur_plain, &mut y, &mut cx);
                                }
                            }
                        }
                    }
                    flush(&mut cur_runs, &mut cur_plain, &mut y, &mut cx);
                    y += bot_gap;
                    continue;
                }

                let mut cur_runs: Vec<TextRun> = Vec::new();
                let mut cur_plain = String::new();
                let mut cx = text_x;

                if let Kind::List { ordered, .. } = &block.kind {
                    let marker = match ordered {
                        Some(n) => format!("{n}. "),
                        None => "• ".to_string(),
                    };
                    unsafe { SelectObject(hdc, fonts.bold as *mut c_void) };
                    let mw = unsafe { text_width(hdc, &marker) };
                    cur_runs.push(TextRun {
                        x: cx,
                        w: mw,
                        text: marker.clone(),
                        link: None,
                        bold: true,
                        italic: false,
                        code: false,
                        underline: false,
                        color: None,
                    });
                    cur_plain.push_str(&marker);
                    cx += mw;
                }

                for sp in &block.spans {
                    let sample_run = TextRun {
                        x: 0,
                        w: 0,
                        text: String::new(),
                        link: sp.link.clone(),
                        bold: sp.bold,
                        italic: sp.italic,
                        code: sp.code,
                        underline: sp.underline,
                        color: sp.color,
                    };
                    let fnt = fonts.for_run(style, &sample_run, false);
                    unsafe { SelectObject(hdc, fnt as *mut c_void) };
                    let space_w = unsafe { text_width(hdc, " ") }.max(4);

                    for word in sp.text.split_whitespace() {
                        let ww = if word.len() <= 24 {
                            let k = word_key(fnt as usize, word);
                            if let Some(&cached) = word_widths.get(&k) {
                                cached
                            } else {
                                let m = unsafe { text_width(hdc, word) };
                                if word_widths.len() < 2048 {
                                    word_widths.insert(k, m);
                                }
                                m
                            }
                        } else {
                            unsafe { text_width(hdc, word) }
                        };
                        let need_space = !cur_runs.is_empty() && !cur_plain.ends_with(' ');
                        let add_x = if need_space { space_w } else { 0 };
                        if cx + add_x + ww > max_x && !cur_runs.is_empty() {
                            tab.lines.push(RenderedLine {
                                runs: std::mem::take(&mut cur_runs),
                                plain: std::mem::take(&mut cur_plain),
                                y,
                                h: row_h,
                                style,
                                bg: block.bg,
                                box_x,
                                box_w,
                            });
                            y += row_h;
                            cx = text_x;
                        } else if need_space {
                            cx += space_w;
                            cur_plain.push(' ');
                        }
                        let can_merge = cur_runs.last().is_some_and(|last| {
                            last.link == sp.link
                                && last.bold == sp.bold
                                && last.italic == sp.italic
                                && last.code == sp.code
                                && last.color == sp.color
                                && (last.x + last.w + space_w + 2 >= cx)
                        });
                        if can_merge {
                            let last = cur_runs.last_mut().unwrap();
                            if !last.text.ends_with(' ') {
                                last.text.push(' ');
                            }
                            last.text.push_str(word);
                            last.w = (cx + ww) - last.x;
                        } else {
                            cur_runs.push(TextRun {
                                x: cx,
                                w: ww,
                                text: word.to_string(),
                                link: sp.link.clone(),
                                bold: sp.bold,
                                italic: sp.italic,
                                code: sp.code,
                                underline: sp.underline,
                                color: sp.color,
                            });
                        }
                        cur_plain.push_str(word);
                        cx += ww;
                    }
                }
                if !cur_runs.is_empty() {
                    tab.lines.push(RenderedLine {
                        runs: cur_runs,
                        plain: cur_plain,
                        y,
                        h: row_h,
                        style,
                        bg: block.bg,
                        box_x,
                        box_w,
                    });
                    y += row_h;
                }
                y += bot_gap;
            }
        }
    }

    tab.content_height = y + 48;
    tab.layout_done = true;
    });
}

pub unsafe fn paint_newtab(s: &mut State, hdc: HDC, w: i32, h: i32) {
    let th = s.theme;
    let dpi = s.dpi;
    let top = s.top_h();
    let cx = w / 2;
    let top_y = ((h - top) / 14).clamp(sc(12, dpi), sc(46, dpi)) + top;
    s.ensure_fonts();
    let fptr = s.fonts_ref() as *const Fonts;

    unsafe {
        let fonts = &*fptr;
        let emb_r = super::golden(sc(80, dpi)) / 2;
        paint_brand_icon(
            hdc,
            cx,
            top_y + emb_r,
            emb_r,
            th.accent_idx,
            th.accent,
            th.accent_deep,
        );
        SelectObject(hdc, fonts.h1 as *mut c_void);
        text_at(
            hdc,
            cx - sc(220, dpi),
            top_y + emb_r * 2 + sc(6, dpi),
            sc(440, dpi),
            sc(32, dpi),
            "Lumen",
            th.text,
            true,
        );
        SelectObject(hdc, fonts.ui_small as *mut c_void);
        text_at(
            hdc,
            cx - sc(360, dpi),
            top_y + emb_r * 2 + sc(40, dpi),
            sc(720, dpi),
            sc(18, dpi),
            "Apple-Smooth Hybrid Browser  ·  Smart Low-RAM Engine  ·  Extensions",
            th.dim,
            true,
        );

        // Live quick status chip (TaskMgr PrivWS RAM · Site Isolation · Trackers Blocked)
        let mut r_buf = [0u8; 32];
        let mut b_buf = [0u8; 24];
        let ram_part = if s.ram_ws_mb >= 0.05 {
            fmt_suffix_u64(&mut r_buf, s.ram_ws_mb.round() as u64, b" MB")
        } else {
            "— MB"
        };
        let chip_txt = format!(
            "{}  ·  Site Isolation  ·  {} trackers blocked{}",
            ram_part,
            fmt_u64(&mut b_buf, s.wv.adblock_count()),
            if s.private_mode { "  ·  Private" } else { "" },
        );
        let chip_w = (text_width(hdc, &chip_txt) + sc(34, dpi)).min(w - sc(48, dpi));
        let chip_h = sc(22, dpi);
        let chip_y = top_y + emb_r * 2 + sc(62, dpi);
        let chip_r = RECT {
            left: cx - chip_w / 2,
            top: chip_y,
            right: cx + chip_w / 2,
            bottom: chip_y + chip_h,
        };
        fill_round_border(hdc, &chip_r, th.surface, th.border, 1, 11);
        draw_icon(hdc, Icon::ShieldCheck, chip_r.left + sc(13, dpi), chip_y + chip_h / 2, sc(12, dpi), th.green);
        text_at(hdc, chip_r.left + sc(22, dpi), chip_y, chip_w - sc(28, dpi), chip_h, &chip_txt, th.dim, true);

        let sw = (w - sc(160, dpi)).clamp(sc(320, dpi), sc(600, dpi));
        let sx = cx - sw / 2;
        let sy = chip_y + chip_h + sc(12, dpi);
        let sh = sc(44, dpi);
        let sr = RECT { left: sx, top: sy, right: sx + sw, bottom: sy + sh };
        let sh_hov = s.hover_alpha(&HoverTarget::NewTabSearch);
        let sync_focus = if s.url_focus && !s.palette_open { s.anim.focus_t } else { 0.0 };
        let glow_t = sh_hov.max(sync_focus * 0.85);
        if sync_focus > 0.05 {
            let glow = RECT { left: sr.left - 3, top: sr.top - 3, right: sr.right + 3, bottom: sr.bottom + 3 };
            super::gfx::round_rect_aa(hdc, &glow, 0, super::gfx::argb((sync_focus * 56.0) as u8, th.accent), 2.5, 24.0);
        }
        fill_round_border(
            hdc,
            &sr,
            blend(th.surface, th.surface_hi, glow_t * 0.7),
            blend(th.border, th.accent, glow_t * 0.9),
            if sync_focus > 0.5 { 2 } else { 1 },
            22,
        );
        draw_icon(hdc, Icon::Search, sx + sc(24, dpi), sy + sh / 2, super::golden(sc(28, dpi)), th.accent);
        let eng = crate::store::SEARCH_ENGINES
            .get(s.settings.search_engine)
            .unwrap_or(&crate::store::SEARCH_ENGINES[0])
            .0;
        SelectObject(hdc, fonts.ui as *mut c_void);
        text_at(
            hdc,
            sx + sc(44, dpi),
            sy + sc(10, dpi),
            sw - sc(64, dpi),
            sc(24, dpi),
            &format!("Search ({eng}) or enter URL…"),
            th.dim,
            false,
        );
        s.newtab_search_rect = Some((sr.left, sr.top, sr.right, sr.bottom));

        let engine_pills: [(usize, &str); 7] = [
            (0, "DuckDuckGo Lite"),
            (1, "Google"),
            (2, "Bing"),
            (4, "Brave"),
            (5, "Startpage"),
            (6, "Yahoo"),
            (7, "Wikipedia"),
        ];
        SelectObject(hdc, fonts.ui_small as *mut c_void);
        let ep_h = sc(26, dpi);
        let ep_gap = sc(8, dpi);
        let ep_y = sy + sh + sc(12, dpi);
        let mut ep_widths = Vec::with_capacity(engine_pills.len());
        let mut ep_total = 0i32;
        for (_, label) in &engine_pills {
            let pw = (text_width(hdc, label) + sc(22, dpi)).max(sc(58, dpi));
            ep_total += pw;
            ep_widths.push(pw);
        }
        ep_total += ep_gap * (engine_pills.len() as i32 - 1);
        let mut ex = cx - ep_total / 2;
        for (i, (eng_idx, label)) in engine_pills.iter().enumerate() {
            let pw = ep_widths[i];
            let er = RECT { left: ex, top: ep_y, right: ex + pw, bottom: ep_y + ep_h };
            let active_eng = s.settings.search_engine == *eng_idx;
            let p_idx = s.newtab_pill_rects.len();
            let hov = s.hover_alpha(&HoverTarget::NewTabPill(p_idx));
            let bg = if active_eng {
                blend(th.surface, th.accent, 0.22)
            } else {
                blend(th.surface, th.hover_bg, hov)
            };
            let bd = if active_eng {
                th.accent
            } else {
                blend(th.border, th.border_focus, hov)
            };
            fill_round_border(hdc, &er, bg, bd, 1, 13);
            let tc = if active_eng || hov > 0.3 { th.accent } else { th.dim };
            text_at(hdc, er.left + sc(6, dpi), er.top, pw - sc(12, dpi), ep_h, label, tc, true);
            s.newtab_pill_rects.push((
                er.left,
                er.top,
                er.right,
                er.bottom,
                format!("action:engine:{eng_idx}"),
            ));
            ex += pw + ep_gap;
        }

        // Apple Safari-inspired 4x2 Speed Dial Grid (centered icon + clean label + elevation shadow)
        let card_w = sc(166, dpi);
        let card_h = sc(96, dpi);
        let gap = sc(14, dpi);
        let cols = if w >= sc(780, dpi) { 4 } else { 2 };
        let grid_w = card_w * cols + gap * (cols - 1);
        let gx0 = cx - grid_w / 2;
        let gy0 = ep_y + ep_h + sc(18, dpi);

        for (i, (title, sub, url, _is_pro)) in SPEED_DIAL.iter().enumerate() {
            let col = (i as i32) % cols;
            let row = (i as i32) / cols;
            let x = gx0 + col * (card_w + gap);
            let y = gy0 + row * (card_h + gap);
            let hov = s.hover_alpha(&HoverTarget::SpeedDial(i));
            let lift = (hov * sc(2, dpi) as f32).round() as i32;
            let cr = RECT { left: x, top: y - lift, right: x + card_w, bottom: y + card_h - lift };
            let bg = blend(th.surface, th.surface_hi, hov);
            let bd = blend(th.border, th.accent, hov * 0.75);
            if hov > 0.08 {
                fill_round_shadow(hdc, &cr, bg, bd, 14);
            } else {
                fill_round_border(hdc, &cr, bg, bd, 1, 14);
            }

            let ic = favicon_color(title);
            if hov > 0.04 {
                fill_round(
                    hdc,
                    &RECT {
                        left: cr.left + sc(28, dpi),
                        top: cr.top + 1,
                        right: cr.right - sc(28, dpi),
                        bottom: cr.top + 3,
                    },
                    blend(bg, ic, hov * 0.85),
                    1,
                );
            }
            let c_ico = super::golden(sc(58, dpi));
            let icon_x = x + (card_w - c_ico) / 2;
            let icon_y = cr.top + sc(10, dpi);
            fill_round(
                hdc,
                &RECT { left: icon_x, top: icon_y, right: icon_x + c_ico, bottom: icon_y + c_ico },
                blend(th.field_bg, ic, 0.24 + hov * 0.16),
                12,
            );
            let sd_icon = match i {
                0 => Icon::Play,
                1 => Icon::MusicNote,
                2 => Icon::Globe,
                3 => Icon::Search,
                4 => Icon::Code,
                5 => Icon::Bolt,
                6 => Icon::Bookmark,
                _ => Icon::Import,
            };
            draw_icon(
                hdc,
                sd_icon,
                icon_x + c_ico / 2,
                icon_y + c_ico / 2,
                super::golden(c_ico),
                ic,
            );
            SelectObject(hdc, fonts.ui_bold as *mut c_void);
            text_at(
                hdc,
                x + sc(8, dpi),
                icon_y + c_ico + sc(5, dpi),
                card_w - sc(16, dpi),
                sc(20, dpi),
                title,
                th.text,
                true,
            );
            SelectObject(hdc, fonts.ui_small as *mut c_void);
            text_at(
                hdc,
                x + sc(8, dpi),
                icon_y + c_ico + sc(23, dpi),
                card_w - sc(16, dpi),
                sc(16, dpi),
                sub,
                th.dim,
                true,
            );

            s.speed_dial_rects
                .push((cr.left, cr.top, cr.right, cr.bottom, (*url).to_string()));
        }

        let pills = [
            (Icon::HistoryClock, "History", "lumen://history"),
            (Icon::Bookmark, "Bookmarks", "lumen://bookmarks"),
            (Icon::BookOpen, "Reading List", "lumen://reading"),
            (Icon::Puzzle, "Extensions", "lumen://extensions"),
            (Icon::ShieldCheck, "Security", "lumen://security"),
            (Icon::Gear, "Settings", "lumen://settings"),
            (Icon::Bug, "Report Bug", "lumen://ticket"),
        ];
        let pgap = sc(8, dpi);
        let max_row_w = (w - sc(32, dpi)).max(sc(300, dpi));
        let pw = ((max_row_w - pgap * (pills.len() as i32 - 1)) / pills.len() as i32)
            .clamp(sc(86, dpi), sc(122, dpi));
        let py = gy0 + (if cols == 2 { 4 } else { 2 }) * (card_h + gap) + sc(14, dpi);
        let total_pw = pw * pills.len() as i32 + pgap * (pills.len() as i32 - 1);
        let px0 = cx - total_pw / 2;
        SelectObject(hdc, fonts.ui_small as *mut c_void);
        if py + sc(32, dpi) < h - sc(34, dpi) {
            for (i, (icon, label, url)) in pills.iter().enumerate() {
                let x = px0 + i as i32 * (pw + pgap);
                let ph = sc(30, dpi);
                let pr = RECT { left: x, top: py, right: x + pw, bottom: py + ph };
                let p_idx = s.newtab_pill_rects.len();
                let hov = s.hover_alpha(&HoverTarget::NewTabPill(p_idx));
                fill_round_border(
                    hdc,
                    &pr,
                    blend(th.surface, th.hover_bg, hov),
                    blend(th.border, th.border_focus, hov),
                    1,
                    15,
                );
                draw_icon(hdc, *icon, pr.left + sc(16, dpi), pr.top + ph / 2, super::golden(sc(24, dpi)), th.accent);
                text_at(hdc, pr.left + sc(26, dpi), pr.top, pw - sc(30, dpi), ph, label, th.accent, true);
                s.newtab_pill_rects
                    .push((pr.left, pr.top, pr.right, pr.bottom, (*url).to_string()));
            }
        }

        let (pc, pb, ic, ib) = cache::stats();
        let footer = format!(
            "Cache: {pc} pages ({} KB), {ic} images ({} KB)  ·  Adblock: {} blocked  ·  Detected browsers: {}  ·  F12: DevTools",
            pb / 1024,
            ib / 1024,
            s.wv.adblock_count(),
            s.import_browsers_count
        );
        text_at(hdc, PAD * 2, h - 32, w - PAD * 4, 20, &footer, th.dim, true);
    }
}

pub unsafe fn paint_search_results(s: &mut State, hdc: HDC, w: i32, h: i32) {
    let th = s.theme;
    let dpi = s.dpi;
    let top = s.top_h();
    let x = search_left_x(w, dpi);
    let tw = (w - x - SCROLLBAR_W - PAD * 3).min(sc(740, dpi)).max(240);
    let yv = top + 26 - s.tabs[s.active].scroll;
    s.ensure_fonts();
    let fptr = s.fonts_ref() as *const Fonts;
    let t = &s.tabs[s.active];

    unsafe {
        let fonts = &*fptr;
        SelectObject(hdc, fonts.ui as *mut c_void);
        let mut cur = x;
        for (i, label) in VERTICALS.iter().enumerate() {
            let vw = vertical_w(label);
            let clr = if i == s.vertical { th.text } else { th.dim };
            text_at(hdc, cur, yv, vw, 20, label, clr, false);
            if i == s.vertical {
                fill_rect(
                    hdc,
                    &RECT { left: cur, top: yv + 20, right: cur + vw - 10, bottom: yv + 22 },
                    th.accent,
                );
            }
            cur += vw;
        }
        hline(hdc, 0, yv + 24, w - SCROLLBAR_W, th.border);

        let mut y = yv + 34;
        for hit in &t.doc.results {
            if y > h + 32 {
                break;
            }
            let y0 = y;
            let src = source_name(&hit.display);
            let host = hit.display.split('/').next().unwrap_or("");
            let hov = matches!(&s.hover, HoverTarget::Link(u) if u == &hit.url);

            let ir = RECT { left: x, top: y0, right: x + 26, bottom: y0 + 26 };
            fill_round(hdc, &ir, favicon_color(host), 13);
            let mut init_buf = [0u8; 4];
            let initial = match src.chars().next() {
                Some(ch) => ch.encode_utf8(&mut init_buf),
                None => "W",
            };
            SelectObject(hdc, fonts.ui_bold as *mut c_void);
            text_at(hdc, x, y0 + 1, 26, 24, initial, rgb(18, 20, 24), true);

            let tx = x + 36;
            SelectObject(hdc, fonts.ui_bold as *mut c_void);
            let sh1 = draw_wrapped(hdc, &src, tx, y0, tw - 36, th.text);
            SelectObject(hdc, fonts.ui_small as *mut c_void);
            let uh = draw_wrapped(hdc, &hit.display, tx, y0 + sh1 + 2, tw - 36, th.dim);
            y = y0 + (sh1 + uh).max(26) + 8;

            SelectObject(hdc, fonts.h3 as *mut c_void);
            let th_h = draw_wrapped(hdc, &hit.title, x, y, tw, th.accent);
            y += th_h + 4;

            SelectObject(hdc, fonts.normal as *mut c_void);
            let sh = draw_wrapped(hdc, &hit.snippet, x, y, tw, th.text);
            y += sh + 16;

            if hov {
                fill_round_border(
                    hdc,
                    &RECT { left: x - 10, top: y0 - 6, right: x + tw + 10, bottom: y - 10 },
                    0,
                    th.border,
                    1,
                    10,
                );
            }

            s.hit_regions.push((x, y0, x + tw, y - 10, hit.url.clone()));
            if y < h {
                hline(hdc, x, y - 8, x + tw, th.border);
            }
        }
    }
}

pub unsafe fn paint_document(s: &State, hdc: HDC, h: i32) {
    let th = s.theme;
    let top = s.top_h();
    let fonts = s.fonts_ref();
    let t = &s.tabs[s.active];
    let scroll = t.scroll;
    let base_y = top + DOC_TOP_PAD;
    let q = s.find_query.to_ascii_lowercase();
    let hov_link = match &s.hover {
        HoverTarget::Link(hu) => Some(hu.as_str()),
        _ => None,
    };
    let (sel_lo, sel_hi) = match (s.sel_start_line, s.sel_end_line) {
        (Some(a), Some(b)) => (Some(a.min(b)), Some(a.max(b))),
        _ => (None, None),
    };

    unsafe {
        for hr in &t.hr_boxes {
            let y = base_y + hr.y - scroll;
            if y >= top + 16 && y <= h {
                hline(hdc, hr.x, y, hr.x + hr.w, th.border);
            }
        }

        for ib in &t.image_boxes {
            let y = base_y + ib.y - scroll;
            if y + ib.h < top + 16 || y > h {
                continue;
            }
            if let Some(dec) = t.images.get(&ib.src) {
                image::draw_bitmap(hdc, dec, ib.x, y, ib.w, ib.h);
                let pen = CreatePen(PS_SOLID, 1, th.border);
                let op = SelectObject(hdc, pen as *mut c_void);
                MoveToEx(hdc, ib.x, y, std::ptr::null_mut());
                LineTo(hdc, ib.x + ib.w, y);
                LineTo(hdc, ib.x + ib.w, y + ib.h);
                LineTo(hdc, ib.x, y + ib.h);
                LineTo(hdc, ib.x, y);
                SelectObject(hdc, op);
                DeleteObject(pen as *mut c_void);
            } else {
                let r = RECT { left: ib.x, top: y, right: ib.x + ib.w, bottom: y + ib.h };
                fill_round_border(hdc, &r, th.surface, th.border, 1, 8);
                SelectObject(hdc, fonts.ui_small as *mut c_void);
                let lbl = if ib.alt.is_empty() {
                    "Loading image…"
                } else {
                    ib.alt.as_str()
                };
                text_at(hdc, ib.x + 10, y, ib.w - 20, ib.h, lbl, th.dim, true);
            }
        }

        for tr in &t.table_rows {
            let y = base_y + tr.y - scroll;
            if y + tr.h < top + 16 || y > h {
                continue;
            }
            let bg = if tr.is_header { th.surface } else { th.main_bg };
            fill_rect(hdc, &RECT { left: tr.x, top: y, right: tr.x + tr.w, bottom: y + tr.h }, bg);
            hline(hdc, tr.x, y + tr.h - 1, tr.x + tr.w, th.border);
            for (cx, cw, txt, link, is_hdr) in &tr.cells {
                SelectObject(hdc, if *is_hdr { fonts.bold } else { fonts.normal } as *mut c_void);
                let clr = if link.is_some() { th.accent } else { th.text };
                let _ = draw_wrapped(hdc, txt, *cx + 8, y + 5, (*cw - 14).max(16), clr);
                fill_rect(hdc, &RECT { left: *cx, top: y, right: *cx + 1, bottom: y + tr.h }, th.border);
            }
        }

        for fb in &t.form_boxes {
            let y = base_y + fb.y - scroll;
            if y + fb.h < top + 16 || y > h {
                continue;
            }
            let r = RECT { left: fb.x, top: y, right: fb.x + fb.w, bottom: y + fb.h };
            match fb.kind {
                ControlKind::Submit => {
                    let hov = s.hover == HoverTarget::Form(fb.block_idx);
                    let fill = if hov { blend(th.accent, th.text, 0.15) } else { th.accent };
                    fill_round(hdc, &r, fill, 8);
                    SelectObject(hdc, fonts.ui_bold as *mut c_void);
                    text_at(hdc, fb.x, y, fb.w, fb.h, &fb.placeholder, rgb(18, 20, 24), true);
                }
                ControlKind::TextInput | ControlKind::Password => {
                    let focused = s.focused_form == Some(fb.block_idx);
                    fill_round_border(
                        hdc,
                        &r,
                        if focused { th.field_focus } else { th.field_bg },
                        if focused { th.border_focus } else { th.border },
                        if focused { 2 } else { 1 },
                        8,
                    );
                    let val = t.form_values.get(&fb.block_idx).map(|v| v.as_str()).unwrap_or("");
                    const DOTS: &str = "••••••••••••••••••••••••••••••••••••••••••••••••";
                    let dots_dyn: String;
                    let shown = if val.is_empty() {
                        fb.placeholder.as_str()
                    } else if fb.kind == ControlKind::Password {
                        let cnt = val.chars().count();
                        if cnt <= 48 {
                            &DOTS[..cnt * 3]
                        } else {
                            dots_dyn = "•".repeat(cnt);
                            dots_dyn.as_str()
                        }
                    } else {
                        val
                    };
                    SelectObject(hdc, fonts.ui as *mut c_void);
                    text_at(
                        hdc,
                        fb.x + 10,
                        y,
                        fb.w - 20,
                        fb.h,
                        shown,
                        if val.is_empty() { th.dim } else { th.text },
                        false,
                    );
                    if focused && s.blink_on {
                        let tw_v = if val.is_empty() { 0 } else { text_width(hdc, shown) };
                        let cx = (fb.x + 10 + tw_v).min(fb.x + fb.w - 8);
                        fill_rect(
                            hdc,
                            &RECT { left: cx, top: y + 6, right: cx + 2, bottom: y + fb.h - 6 },
                            th.text,
                        );
                    }
                }
            }
        }

        for (li, line) in t.lines.iter().enumerate() {
            let y = base_y + line.y - scroll;
            if y + line.h < top + 16 || y > h {
                continue;
            }
            match line.style {
                LineStyle::Code => {
                    fill_rect(
                        hdc,
                        &RECT { left: line.box_x, top: y, right: line.box_x + line.box_w, bottom: y + line.h },
                        th.code_bg,
                    );
                }
                LineStyle::Blockquote => {
                    fill_rect(
                        hdc,
                        &RECT { left: line.box_x, top: y, right: line.box_x + line.box_w, bottom: y + line.h },
                        th.surface,
                    );
                    fill_rect(
                        hdc,
                        &RECT { left: line.box_x, top: y, right: line.box_x + 4, bottom: y + line.h },
                        th.accent,
                    );
                }
                LineStyle::Nav => {
                    fill_round(
                        hdc,
                        &RECT { left: line.box_x, top: y - 1, right: line.box_x + line.box_w, bottom: y + line.h },
                        th.surface,
                        6,
                    );
                }
                _ => {
                    if let Some(bg) = line.bg {
                        let safe_bg = safe_inline_bg(bg, th.main_bg, th.surface, th.dark);
                        fill_rect(
                            hdc,
                            &RECT { left: line.box_x, top: y, right: line.box_x + line.box_w, bottom: y + line.h },
                            safe_bg,
                        );
                    }
                }
            }

            if let (Some(lo), Some(hi)) = (sel_lo, sel_hi) {
                if li >= lo && li <= hi {
                    fill_rect(
                        hdc,
                        &RECT { left: line.box_x, top: y, right: line.box_x + line.box_w, bottom: y + line.h },
                        th.select_bg,
                    );
                }
            }

            let find_hit = !q.is_empty() && contains_ascii_ci(&line.plain, &q);
            if find_hit {
                fill_rect(
                    hdc,
                    &RECT { left: line.box_x - 2, top: y, right: line.box_x + line.box_w, bottom: y + line.h },
                    th.find_bg,
                );
            }

            for run in &line.runs {
                let hovered = match (hov_link, run.link.as_deref()) {
                    (Some(hu), Some(l)) => {
                        if hu == l {
                            true
                        } else if l.starts_with("action:") || l.starts_with("lumen://") {
                            false
                        } else {
                            crate::net::resolve(&t.final_url, l) == hu
                        }
                    }
                    _ => false,
                };
                let fnt = fonts.for_run(line.style, run, hovered);
                SelectObject(hdc, fnt as *mut c_void);

                if run.code && line.style != LineStyle::Code {
                    fill_round(
                        hdc,
                        &RECT { left: run.x - 2, top: y + 1, right: run.x + run.w + 2, bottom: y + line.h - 2 },
                        th.code_bg,
                        3,
                    );
                }

                let row_bg = match line.style {
                    LineStyle::Code => th.code_bg,
                    LineStyle::Blockquote | LineStyle::Nav => th.surface,
                    _ => line
                        .bg
                        .map(|b| safe_inline_bg(b, th.main_bg, th.surface, th.dark))
                        .unwrap_or(th.main_bg),
                };
                let clr = if find_hit {
                    th.gold
                } else if run.link.is_some() {
                    ensure_contrast(th.accent, row_bg, th.text)
                } else if let Some(c) = run.color {
                    ensure_contrast(c, row_bg, th.text)
                } else if matches!(line.style, LineStyle::Heading(_)) {
                    ensure_contrast(th.heading, row_bg, th.text)
                } else {
                    th.text
                };

                windows_sys::Win32::Graphics::Gdi::SetTextColor(hdc, clr);
                with_wide(&run.text, |wtxt| {
                    TextOutW(hdc, run.x, y + 1, wtxt.as_ptr(), wtxt.len() as i32 - 1);
                });
                super::gfx::mark_gdi_dirty();
            }

            if matches!(line.style, LineStyle::Heading(1 | 2)) {
                hline(hdc, line.box_x, y + line.h - 1, line.box_x + line.box_w, th.border);
            }
        }
    }
}

pub unsafe fn paint_scrollbar(s: &State, hdc: HDC, w: i32, h: i32) {
    let top = s.top_h();
    let t = &s.tabs[s.active];
    let view_h = (h - top).max(1);
    let total_h = if !t.doc.results.is_empty() {
        (t.doc.results.len() as i32 * 140).max(view_h)
    } else {
        t.content_height.max(view_h)
    };
    if total_h <= view_h {
        return;
    }
    let th = s.theme;
    let sx = w - SCROLLBAR_W;
    unsafe {
        fill_rect(hdc, &RECT { left: sx, top, right: w, bottom: h }, th.scroll_track);
        let thumb_h = ((view_h as i64 * view_h as i64) / total_h as i64).clamp(28, view_h as i64) as i32;
        let max_scroll = (total_h - view_h).max(1);
        let thumb_y = top + ((t.scroll as i64 * (view_h - thumb_h) as i64) / max_scroll as i64) as i32;
        let clr = if s.dragging_scroll || s.hover == HoverTarget::Scrollbar {
            th.accent
        } else {
            th.scroll_thumb
        };
        fill_round(
            hdc,
            &RECT { left: sx + 2, top: thumb_y + 2, right: w - 2, bottom: thumb_y + thumb_h - 2 },
            clr,
            3,
        );
    }
}

/// Security interstitial page (`lumen://warning`) for TLS errors, phishing, homographs, and blocked sites.
pub unsafe fn paint_warning(s: &mut State, hdc: HDC, w: i32, h: i32) {
    let th = s.theme;
    let dpi = s.dpi;
    let top = s.top_h();
    s.ensure_fonts();
    let fptr = s.fonts_ref() as *const Fonts;
    let tab = &s.tabs[s.active];
    let reason = tab
        .security_warning
        .as_deref()
        .unwrap_or_else(|| {
            if tab.status.starts_with("BLOCKED") {
                tab.status.as_str()
            } else {
                "This connection or website was blocked by Lumen's safety shield."
            }
        });
    let card_w = sc(560, dpi).min((w - sc(48, dpi)).max(sc(320, dpi)));
    let card_h = sc(290, dpi);
    let cx = (w - card_w) / 2;
    let cy = top + ((h - top - card_h) / 2).max(sc(28, dpi));

    unsafe {
        let fonts = &*fptr;
        let card = RECT { left: cx, top: cy, right: cx + card_w, bottom: cy + card_h };
        fill_round_shadow(hdc, &card, th.surface, blend(th.border, th.danger, 0.55), 16);
        fill_round(
            hdc,
            &RECT { left: cx + sc(24, dpi), top: cy + 1, right: cx + card_w - sc(24, dpi), bottom: cy + 4 },
            th.danger,
            2,
        );
        draw_icon(hdc, Icon::ShieldAlert, cx + sc(48, dpi), cy + sc(54, dpi), sc(42, dpi), th.danger);
        SelectObject(hdc, fonts.h1 as *mut c_void);
        text_at(hdc, cx + sc(84, dpi), cy + sc(32, dpi), card_w - sc(108, dpi), sc(36, dpi), "Site Blocked for Safety", th.text, false);
        SelectObject(hdc, fonts.ui as *mut c_void);
        let _ = draw_wrapped(hdc, reason, cx + sc(34, dpi), cy + sc(94, dpi), card_w - sc(68, dpi), th.danger);
        SelectObject(hdc, fonts.ui_small as *mut c_void);
        let _ = draw_wrapped(
            hdc,
            "Lumen refused to load untrusted certificates, deceptive look-alike domains, unsafe URI schemes, or flagged phishing/malware targets. You can safely return to the previous page or open a clean New Tab.",
            cx + sc(34, dpi),
            cy + sc(150, dpi),
            card_w - sc(68, dpi),
            th.dim,
        );

        let btn_h = sc(38, dpi);
        let by = cy + card_h - sc(64, dpi);
        let b1 = RECT { left: cx + sc(34, dpi), top: by, right: cx + sc(214, dpi), bottom: by + btn_h };
        let b2 = RECT { left: b1.right + sc(12, dpi), top: by, right: b1.right + sc(192, dpi), bottom: by + btn_h };
        fill_round(hdc, &b1, th.green, 10);
        SelectObject(hdc, fonts.ui_bold as *mut c_void);
        text_at(hdc, b1.left, b1.top, b1.right - b1.left, btn_h, "Go Back (Safe)", rgb(16, 22, 18), true);
        fill_round_border(hdc, &b2, th.surface_hi, th.border, 1, 10);
        text_at(hdc, b2.left, b2.top, b2.right - b2.left, btn_h, "Return to New Tab", th.text, true);
        s.hit_regions.push((b1.left, b1.top, b1.right, b1.bottom, "action:warning_back".into()));
        s.hit_regions.push((b2.left, b2.top, b2.right, b2.bottom, "about:blank".into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contrast_clamping_fixes_dark_on_dark_and_light_on_light() {
        let dark_bg = rgb(20, 22, 27);
        let dark_fg = rgb(30, 32, 36);
        let white = rgb(238, 240, 245);
        assert_eq!(ensure_contrast(dark_fg, dark_bg, white), white);
        assert_eq!(ensure_contrast(white, dark_bg, dark_fg), white);

        let light_bg = rgb(250, 250, 252);
        let washed = safe_inline_bg(rgb(245, 245, 245), dark_bg, rgb(30, 33, 41), true);
        assert!(rel_luminance(washed) < 0.3);
        assert_eq!(ensure_contrast(rgb(245, 245, 245), light_bg, rgb(24, 26, 31)), rgb(24, 26, 31));
    }
}
