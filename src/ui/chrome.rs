//! Top browser chrome renderer: Edge-style tab strip, pill address bar, action pills, and bookmarks bar.
//! Pure crisp Win32 GDI vector icons and animated loading spinner (zero emoji).

use std::ffi::c_void;

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::{HDC, SelectObject};
use windows_sys::Win32::UI::WindowsAndMessaging::IsZoomed;

use crate::app::state::State;
use crate::extstore;
use crate::theme::{blend, rgb};

use super::gfx::{self, argb};
use super::hit::{
    HoverTarget, field_rect, new_tab_btn_x, shield_badge_rect, tab_mute_rect, tab_span,
    visible_bookmarks_count,
};
use super::icons::{Icon, draw_icon, draw_spinner, draw_status_dot, paint_brand_icon};
use super::{
    EngineMode, PAD, bar_h, draw_bitmap_fit, favicon_color, fill_rect, fill_round,
    fill_round_border, fmt_prefix_suffix_u64, fmt_suffix_u64, fmt_u64, hline, host_slice, sc,
    tab_h_for, text_at, text_width,
};

fn format_search_placeholder<'a>(buf: &'a mut [u8; 64], engine: &str) -> &'a str {
    let pre = b"Search (";
    let post = b") or enter URL\xE2\x80\xA6";
    let short = engine.split(" (").next().unwrap_or(engine);
    let max_e = buf.len().saturating_sub(pre.len() + post.len());
    let mut el = short.len().min(max_e);
    while el > 0 && !short.is_char_boundary(el) {
        el -= 1;
    }
    buf[..pre.len()].copy_from_slice(pre);
    buf[pre.len()..pre.len() + el].copy_from_slice(&short.as_bytes()[..el]);
    buf[pre.len() + el..pre.len() + el + post.len()].copy_from_slice(post);
    std::str::from_utf8(&buf[..pre.len() + el + post.len()]).unwrap_or("Search or enter URL…")
}

fn lower_host_stack<'a>(buf: &'a mut [u8; 128], host: &str) -> Option<&'a str> {
    let b = host.as_bytes();
    if b.is_empty() || b.len() > buf.len() || !host.is_ascii() {
        return None;
    }
    for (i, &ch) in b.iter().enumerate() {
        buf[i] = ch.to_ascii_lowercase();
    }
    std::str::from_utf8(&buf[..b.len()]).ok()
}

pub unsafe fn paint_chrome(s: &State, hdc: HDC, w: i32, dpi: i32) {
    let th = s.theme;
    let th_px = tab_h_for(dpi, s.settings.compact_tabs);
    let bh_px = bar_h(dpi);
    let top = s.top_h();
    let fonts = s.fonts_ref();
    let ico_sz = super::golden(sc(if s.settings.compact_tabs { 22 } else { 26 }, dpi));

    unsafe {
        // 1) TAB STRIP + TOP-LEFT EMBLEM + INTEGRATED WINDOW CONTROLS
        let is_priv = s.private_mode || s.tabs[s.active].private;
        let strip_bg = if is_priv {
            blend(th.tabs_bg, rgb(120, 68, 210), 0.16)
        } else {
            th.tabs_bg
        };
        fill_rect(hdc, &RECT { left: 0, top: 0, right: w, bottom: th_px }, strip_bg);
        let brand_hov = s.hover_alpha(&HoverTarget::Button(43));
        if brand_hov > 0.01 {
            fill_round(
                hdc,
                &RECT { left: 4, top: 3, right: sc(40, dpi), bottom: th_px - 3 },
                blend(strip_bg, th.hover_bg, brand_hov),
                9,
            );
        }
        paint_brand_icon(
            hdc,
            sc(22, dpi),
            th_px / 2,
            super::golden(th_px) / 2,
            th.accent_idx,
            if is_priv { rgb(168, 85, 247) } else { th.accent },
            if is_priv { rgb(107, 33, 168) } else { th.accent_deep },
        );
        if is_priv {
            draw_status_dot(
                hdc,
                sc(32, dpi) as f32,
                (th_px / 2 + sc(7, dpi)) as f32,
                3.2,
                rgb(192, 132, 252),
                strip_bg,
            );
        }

        for (i, t) in s.tabs.iter().enumerate() {
            let (left, tw) = tab_span(&s.tabs, i, w, dpi);
            let active = i == s.active;
            let h_amt = s
                .hover_alpha(&HoverTarget::Tab(i))
                .max(s.hover_alpha(&HoverTarget::TabClose(i)))
                .max(s.hover_alpha(&HoverTarget::TabMute(i)));
            let bg = if active {
                th.tab_active
            } else if h_amt > 0.01 {
                blend(th.tab_inactive, th.tab_hover, h_amt)
            } else {
                th.tab_inactive
            };
            let r = RECT {
                left,
                top: if active { 3 } else { 5 },
                right: left + tw - 2,
                bottom: th_px + if active { 4 } else { 0 },
            };
            fill_round(hdc, &r, bg, 10);
            if active {
                fill_rect(
                    hdc,
                    &RECT { left, top: th_px - 6, right: left + tw - 2, bottom: th_px },
                    th.tab_active,
                );
            } else if i + 1 < s.tabs.len() && i + 1 != s.active {
                fill_rect(
                    hdc,
                    &RECT { left: left + tw - 2, top: 8, right: left + tw - 1, bottom: th_px - 5 },
                    th.border,
                );
            }

            let host = host_slice(&t.url);
            let mut hbuf = [0u8; 128];
            let fav_opt = if s.favicons.is_empty() {
                None
            } else if let Some(hl) = lower_host_stack(&mut hbuf, host) {
                s.favicons.get(hl)
            } else {
                None
            };

            if t.pinned {
                // Sleek compact icon-only pinned tab with subtle top accent dot & no close button
                let ico_cx = left + (tw - 2) / 2;
                let ico_cy = th_px / 2 + 1;
                let ico_x = ico_cx - ico_sz / 2;
                let ico_y = ico_cy - ico_sz / 2;
                if t.loading {
                    draw_spinner(
                        hdc,
                        ico_cx,
                        ico_cy,
                        ico_sz,
                        s.anim.spinner_deg,
                        s.anim.spinner_phase,
                        th.accent,
                    );
                } else if let Some(fav) = fav_opt {
                    draw_bitmap_fit(hdc, fav, ico_x, ico_y, ico_sz, ico_sz);
                } else {
                    draw_icon(hdc, Icon::Pin, ico_cx, ico_cy, ico_sz - 1, if active { th.accent } else { th.icon });
                }
                if t.playing_audio || t.muted {
                    draw_status_dot(
                        hdc,
                        (left + tw - sc(9, dpi)) as f32,
                        (th_px - sc(8, dpi)) as f32,
                        sc(3, dpi) as f32,
                        if t.muted { th.gold } else { th.green },
                        bg,
                    );
                } else {
                    gfx::fill_circle_aa(
                        hdc,
                        ico_cx as f32,
                        sc(7, dpi) as f32,
                        1.8,
                        argb(if active { 255 } else { 150 }, th.accent),
                    );
                }
                continue;
            }

            let ico_x = left + sc(9, dpi);
            let ico_y = (th_px - ico_sz) / 2 + 1;
            let ico_cx = ico_x + ico_sz / 2;
            let ico_cy = ico_y + ico_sz / 2;
            let show_audio_pill = t.playing_audio || t.muted || t.keep_awake;
            let wide_tab = tw >= sc(102, dpi);

            if t.loading {
                draw_spinner(
                    hdc,
                    ico_cx,
                    ico_cy,
                    ico_sz,
                    s.anim.spinner_deg,
                    s.anim.spinner_phase,
                    th.accent,
                );
            } else if show_audio_pill && !wide_tab {
                let m_clr = if t.muted { th.gold } else if t.keep_awake { th.green } else { th.accent };
                let m_ico = if t.muted { Icon::VolumeOff } else if t.keep_awake { Icon::MusicNote } else { Icon::VolumeOn };
                draw_icon(hdc, m_ico, ico_cx, ico_cy, ico_sz, m_clr);
            } else if t.discarded {
                draw_icon(hdc, Icon::SleepMoon, ico_cx, ico_cy, ico_sz, th.dim);
            } else if let Some(fav) = fav_opt {
                draw_bitmap_fit(hdc, fav, ico_x, ico_y, ico_sz, ico_sz);
            } else {
                let fav_clr = if t.is_new_tab() || t.url.starts_with("lumen://") {
                    th.accent
                } else {
                    favicon_color(host)
                };
                fill_round(
                    hdc,
                    &RECT { left: ico_x, top: ico_y, right: ico_x + ico_sz, bottom: ico_y + ico_sz },
                    fav_clr,
                    ico_sz / 2,
                );
            }

            let title = if !t.title.is_empty() {
                t.title.as_str()
            } else if t.is_new_tab() {
                "New Tab"
            } else {
                host
            };
            let right_tab_reserve = if show_audio_pill && wide_tab {
                sc(82, dpi)
            } else {
                sc(60, dpi)
            };
            SelectObject(hdc, if active { fonts.ui_bold } else { fonts.ui } as *mut c_void);
            text_at(
                hdc,
                left + sc(32, dpi),
                2,
                (tw - right_tab_reserve).max(16),
                th_px - 2,
                title,
                if active { th.text } else { th.dim },
                false,
            );

            if show_audio_pill && wide_tab {
                if let Some((mx0, my0, mx1, my1)) = tab_mute_rect(left, tw, th_px, dpi, false) {
                    let mhov = s.hover_alpha(&HoverTarget::TabMute(i));
                    if mhov > 0.01 {
                        fill_round(
                            hdc,
                            &RECT { left: mx0, top: my0, right: mx1, bottom: my1 },
                            blend(bg, th.hover_bg, mhov),
                            7,
                        );
                    }
                    let m_clr = if t.muted {
                        th.gold
                    } else if t.keep_awake {
                        th.green
                    } else {
                        th.accent
                    };
                    let m_ico = if t.muted {
                        Icon::VolumeOff
                    } else if t.keep_awake {
                        Icon::MusicNote
                    } else {
                        Icon::VolumeOn
                    };
                    draw_icon(
                        hdc,
                        m_ico,
                        (mx0 + mx1) / 2,
                        (my0 + my1) / 2,
                        super::golden(sc(20, dpi)),
                        m_clr,
                    );
                }
            }

            let chov = s.hover_alpha(&HoverTarget::TabClose(i));
            let cx_r = sc(26, dpi);
            if chov > 0.01 {
                fill_round(
                    hdc,
                    &RECT {
                        left: left + tw - cx_r,
                        top: 7,
                        right: left + tw - sc(6, dpi),
                        bottom: th_px - 5,
                    },
                    blend(bg, th.hover_bg, chov),
                    8,
                );
            }
            draw_icon(
                hdc,
                Icon::Close,
                left + tw - cx_r + sc(10, dpi),
                th_px / 2 + 1,
                super::golden(sc(18, dpi)),
                if active || chov > 0.2 { th.text } else { th.dim },
            );
        }

        // Smooth spring-gliding top accent indicator across active tab
        let (act_x, act_w) = tab_span(&s.tabs, s.active, w, dpi);
        let ind_x = if s.anim.tab_pill_x.initialized {
            s.anim.tab_pill_x.pos.round() as i32
        } else {
            act_x
        };
        let ind_w = if s.anim.tab_pill_w.initialized {
            s.anim.tab_pill_w.pos.round() as i32
        } else {
            act_w
        };
        let ind_clr = if s.tabs[s.active].engine == EngineMode::Pro {
            th.green
        } else {
            th.accent
        };
        let pad_i = if ind_w <= sc(44, dpi) { sc(7, dpi) } else { sc(10, dpi) };
        if ind_w - pad_i * 2 >= 8 {
            fill_round(
                hdc,
                &RECT {
                    left: ind_x + pad_i,
                    top: 3,
                    right: ind_x + ind_w - pad_i - 2,
                    bottom: 6,
                },
                ind_clr,
                2,
            );
        }

        let nx = new_tab_btn_x(&s.tabs, w, dpi);
        let plus_w = sc(34, dpi);
        let nt_hov = s.hover_alpha(&HoverTarget::NewTab);
        if nt_hov > 0.01 {
            fill_round(
                hdc,
                &RECT { left: nx + 2, top: 5, right: nx + plus_w - 2, bottom: th_px - 3 },
                blend(th.tabs_bg, th.hover_bg, nt_hov),
                10,
            );
        }
        draw_icon(
            hdc,
            Icon::Plus,
            nx + plus_w / 2,
            th_px / 2 + 1,
            super::golden(sc(22, dpi)),
            th.icon,
        );

        let wbtn_w = sc(46, dpi);
        let zoomed = IsZoomed(s.hwnd) != 0;
        let win_btns = [
            (40i32, w - 3 * wbtn_w, Icon::Minimize, false),
            (41i32, w - 2 * wbtn_w, if zoomed { Icon::Restore } else { Icon::Maximize }, false),
            (42i32, w - wbtn_w, Icon::Close, true),
        ];
        for (bid, bx, icon, is_close) in win_btns {
            let bhov = s.hover_alpha(&HoverTarget::Button(bid));
            if bhov > 0.01 {
                let target_bg = if is_close { rgb(196, 43, 28) } else { th.hover_bg };
                fill_rect(
                    hdc,
                    &RECT { left: bx, top: 0, right: bx + wbtn_w, bottom: th_px },
                    blend(th.tabs_bg, target_bg, bhov),
                );
            }
            let clr = if bhov > 0.25 && is_close { rgb(255, 255, 255) } else { th.icon };
            draw_icon(hdc, icon, bx + wbtn_w / 2, th_px / 2, super::golden(sc(21, dpi)), clr);
        }

        // 2) TOOLBAR + PILL ADDRESS BAR + ACTION BUTTONS
        fill_rect(
            hdc,
            &RECT { left: 0, top: th_px, right: w, bottom: th_px + bh_px },
            th.bar_bg,
        );
        let tab_can_back = s.tabs[s.active].can_back();
        let tab_can_fwd = s.tabs[s.active].can_forward();
        let tab_loading = s.tabs[s.active].loading;

        let nav_btns = [
            (sc(10, dpi), Icon::Back, tab_can_back),
            (sc(42, dpi), Icon::Forward, tab_can_fwd),
            (sc(74, dpi), if tab_loading { Icon::Stop } else { Icon::Reload }, true),
            (sc(106, dpi), Icon::Home, true),
        ];
        let nav_sz = super::golden(bh_px); // ~27px inside 44px toolbar
        let nav_y = th_px + (bh_px - nav_sz) / 2;
        let nav_ico = super::golden(nav_sz); // ~17px golden proportion inside button
        for (i, (bx, icon, enabled)) in nav_btns.iter().enumerate() {
            let nhov = if *enabled { s.hover_alpha(&HoverTarget::Button(i as i32)) } else { 0.0 };
            if nhov > 0.01 {
                fill_round(
                    hdc,
                    &RECT { left: *bx, top: nav_y, right: *bx + nav_sz, bottom: nav_y + nav_sz },
                    blend(th.bar_bg, th.hover_bg, nhov),
                    nav_sz / 2,
                );
            }
            draw_icon(
                hdc,
                *icon,
                *bx + nav_sz / 2,
                nav_y + nav_sz / 2,
                nav_ico,
                if *enabled { th.icon } else { th.icon_dim },
            );
        }

        let (field_x, field_w) = field_rect(w, dpi);
        let fy = th_px + sc(6, dpi);
        let fh = sc(32, dpi);
        let fr = RECT {
            left: field_x,
            top: fy,
            right: field_x + field_w,
            bottom: fy + fh,
        };
        let ft = s.anim.focus_t;
        if ft > 0.02 {
            let glow = RECT {
                left: fr.left - 3,
                top: fr.top - 3,
                right: fr.right + 3,
                bottom: fr.bottom + 3,
            };
            gfx::round_rect_aa(
                hdc,
                &glow,
                0,
                argb((ft * 68.0).round() as u8, th.accent),
                2.5,
                19.0,
            );
        }
        let f_bg = blend(th.field_bg, th.field_focus, ft);
        let f_bd = blend(th.border, th.border_focus, ft);
        fill_round_border(hdc, &fr, f_bg, f_bd, if ft > 0.5 { 2 } else { 1 }, 17);

        let tab_ref = &s.tabs[s.active];
        let url = tab_ref.url.as_str();
        let is_store_page = extstore::detect_store_target(url).is_some();
        let (sb0, sb1, sb2, sb3) = shield_badge_rect(field_x, fy, fh, dpi);
        let shield_hov = if s.shield_popup_open {
            1.0
        } else {
            s.hover_alpha(&HoverTarget::Button(23))
        };
        if shield_hov > 0.01 {
            fill_round(
                hdc,
                &RECT { left: sb0, top: sb1, right: sb2, bottom: sb3 },
                blend(f_bg, th.hover_bg, shield_hov),
                13,
            );
        }
        let (badge_icon, badge_clr, dot_clr) =
            if tab_ref.status.starts_with("BLOCKED") || tab_ref.security_warning.is_some() {
                (Icon::ShieldAlert, th.danger, Some(th.danger))
            } else if tab_ref.shield_paused || url.starts_with("http://") {
                (Icon::ShieldAlert, th.gold, Some(th.gold))
            } else if url.starts_with("https://") {
                (Icon::ShieldCheck, th.green, Some(th.green))
            } else if url.starts_with("lumen://") || tab_ref.is_new_tab() {
                (Icon::ShieldCheck, th.accent, None)
            } else {
                (Icon::Shield, th.dim, None)
            };
        let scx = (sb0 + sb2) / 2;
        let scy = (sb1 + sb3) / 2;
        draw_icon(
            hdc,
            badge_icon,
            scx,
            scy,
            super::golden(sc(25, dpi)),
            badge_clr,
        );
        if let Some(dc) = dot_clr {
            draw_status_dot(
                hdc,
                (scx + sc(6, dpi)) as f32,
                (scy + sc(5, dpi)) as f32,
                2.8,
                dc,
                f_bg,
            );
        }

        SelectObject(hdc, fonts.ui as *mut c_void);
        let right_reserve_field = if is_store_page && field_w >= sc(280, dpi) {
            sc(248, dpi)
        } else if field_w >= sc(280, dpi) {
            sc(168, dpi)
        } else {
            sc(110, dpi)
        };
        let url_text_w = (field_w - right_reserve_field).max(32);
        if s.url_focus && s.url_selected_all && !url.is_empty() {
            let tw_url = text_width(hdc, url).min(url_text_w);
            fill_rect(
                hdc,
                &RECT {
                    left: field_x + sc(38, dpi),
                    top: fy + sc(5, dpi),
                    right: field_x + sc(38, dpi) + tw_url + 4,
                    bottom: fy + fh - sc(5, dpi),
                },
                th.select_bg,
            );
        }
        let mut ph_buf = [0u8; 64];
        let shown_url = if url.is_empty() {
            if tab_ref.is_new_tab() {
                let eng = crate::store::SEARCH_ENGINES
                    .get(s.settings.search_engine)
                    .unwrap_or(&crate::store::SEARCH_ENGINES[0])
                    .0;
                format_search_placeholder(&mut ph_buf, eng)
            } else {
                "Search or enter URL…"
            }
        } else {
            url
        };
        text_at(
            hdc,
            field_x + sc(38, dpi),
            fy + sc(3, dpi),
            url_text_w,
            fh - sc(6, dpi),
            shown_url,
            if url.is_empty() { th.dim } else { th.text },
            false,
        );

        if s.url_focus {
            let mut cp = s.caret_pos.min(url.len());
            while cp > 0 && !url.is_char_boundary(cp) {
                cp -= 1;
            }
            let pre_w = if cp > 0 { text_width(hdc, &url[..cp]) } else { 0 };
            let cx = (field_x + sc(38, dpi) + pre_w).min(field_x + sc(38, dpi) + url_text_w);
            let clr = if s.blink_on {
                blend(f_bg, th.text, 0.72)
            } else {
                blend(f_bg, th.text, 0.12)
            };
            fill_rect(
                hdc,
                &RECT { left: cx, top: fy + sc(6, dpi), right: cx + 2, bottom: fy + fh - sc(6, dpi) },
                clr,
            );
        }

        SelectObject(hdc, fonts.ui_small as *mut c_void);
        if is_store_page && field_w >= sc(280, dpi) {
            let ir = RECT {
                left: field_x + field_w - sc(196, dpi),
                top: fy + sc(4, dpi),
                right: field_x + field_w - sc(104, dpi),
                bottom: fy + fh - sc(4, dpi),
            };
            let base_g = rgb(30, 145, 72);
            let b_hov = s.hover_alpha(&HoverTarget::Button(22));
            let clr_g = blend(base_g, th.green, b_hov);
            fill_round(hdc, &ir, clr_g, 10);
            draw_icon(
                hdc,
                Icon::Download,
                ir.left + sc(15, dpi),
                (ir.top + ir.bottom) / 2,
                sc(13, dpi),
                rgb(255, 255, 255),
            );
            text_at(
                hdc,
                ir.left + sc(24, dpi),
                ir.top,
                ir.right - ir.left - sc(28, dpi),
                ir.bottom - ir.top,
                "Install",
                rgb(255, 255, 255),
                true,
            );
        } else if url.starts_with("http") && !tab_ref.loading && field_w >= sc(280, dpi) {
            let mut ms_buf = [0u8; 32];
            let sp = if tab_ref.from_cache {
                "0ms"
            } else {
                fmt_suffix_u64(&mut ms_buf, tab_ref.last_fetch_ms, b"ms")
            };
            text_at(
                hdc,
                field_x + field_w - sc(152, dpi),
                fy + sc(4, dpi),
                sc(48, dpi),
                fh - sc(8, dpi),
                sp,
                if tab_ref.from_cache { th.green } else { th.dim },
                true,
            );
        }
        if url.starts_with("http") {
            let is_pro = s.tabs[s.active].engine == EngineMode::Pro;
            let mr = RECT {
                left: field_x + field_w - sc(100, dpi),
                top: fy + sc(5, dpi),
                right: field_x + field_w - sc(36, dpi),
                bottom: fy + fh - sc(5, dpi),
            };
            let mr_hov = s.hover_alpha(&HoverTarget::Button(21));
            fill_round(
                hdc,
                &mr,
                blend(th.surface, th.hover_bg, mr_hov),
                10,
            );
            let lclr = if is_pro { th.green } else { th.accent };
            draw_icon(
                hdc,
                if is_pro { Icon::Globe } else { Icon::Bolt },
                mr.left + sc(14, dpi),
                (mr.top + mr.bottom) / 2,
                sc(13, dpi),
                lclr,
            );
            text_at(
                hdc,
                mr.left + sc(22, dpi),
                mr.top,
                mr.right - mr.left - sc(24, dpi),
                mr.bottom - mr.top,
                if is_pro { "Pro" } else { "Lite" },
                lclr,
                true,
            );
        }

        let is_bm = s.bookmarks.iter().any(|b| b.url == url);
        let star_hov = s.hover_alpha(&HoverTarget::Button(20));
        if star_hov > 0.01 {
            fill_round(
                hdc,
                &RECT {
                    left: field_x + field_w - sc(32, dpi),
                    top: fy + sc(4, dpi),
                    right: field_x + field_w - sc(6, dpi),
                    bottom: fy + fh - sc(4, dpi),
                },
                blend(f_bg, th.hover_bg, star_hov),
                12,
            );
        }
        draw_icon(
            hdc,
            if is_bm { Icon::StarFilled } else { Icon::StarOutline },
            field_x + field_w - sc(19, dpi),
            fy + fh / 2,
            super::golden(sc(26, dpi)),
            if is_bm { th.gold } else { th.icon },
        );

        // Right-side toolbar actions (golden-ratio icons inside 28x28 hit targets)
        let active_ka = s.tabs[s.active].keep_awake;
        let ka_rect = RECT {
            left: w - sc(218, dpi),
            top: nav_y,
            right: w - sc(190, dpi),
            bottom: nav_y + nav_sz,
        };
        let ka_hov = s.hover_alpha(&HoverTarget::Button(15));
        if active_ka {
            fill_round(hdc, &ka_rect, th.green, nav_sz / 2);
        } else if ka_hov > 0.01 {
            fill_round(hdc, &ka_rect, blend(th.bar_bg, th.hover_bg, ka_hov), nav_sz / 2);
        }
        draw_icon(
            hdc,
            Icon::MusicNote,
            (ka_rect.left + ka_rect.right) / 2,
            (ka_rect.top + ka_rect.bottom) / 2,
            nav_ico,
            if active_ka { rgb(255, 255, 255) } else { th.icon },
        );

        let ext_rect = RECT {
            left: w - sc(184, dpi),
            top: nav_y,
            right: w - sc(154, dpi),
            bottom: nav_y + nav_sz,
        };
        let ext_hov = if s.ext_popup_open { 1.0 } else { s.hover_alpha(&HoverTarget::Button(16)) };
        if ext_hov > 0.01 {
            fill_round(hdc, &ext_rect, blend(th.bar_bg, th.hover_bg, ext_hov), nav_sz / 2);
        }
        let ext_cnt = s.wv.loaded_extensions.len().max(s.ext_cache.len());
        draw_icon(
            hdc,
            Icon::Puzzle,
            (ext_rect.left + ext_rect.right) / 2 - sc(1, dpi),
            (ext_rect.top + ext_rect.bottom) / 2 + sc(1, dpi),
            nav_ico,
            if ext_cnt > 0 { th.accent } else { th.icon },
        );
        if ext_cnt > 0 {
            let bd = RECT {
                left: ext_rect.right - sc(13, dpi),
                top: ext_rect.top - 2,
                right: ext_rect.right + 3,
                bottom: ext_rect.top + sc(13, dpi),
            };
            fill_round(hdc, &bd, th.accent, 7);
            SelectObject(hdc, fonts.ui_small as *mut c_void);
            let mut ext_num_buf = [0u8; 24];
            text_at(
                hdc,
                bd.left,
                bd.top,
                bd.right - bd.left,
                bd.bottom - bd.top,
                fmt_u64(&mut ext_num_buf, ext_cnt as u64),
                rgb(18, 20, 24),
                true,
            );
        }

        let th_btn = RECT {
            left: w - sc(150, dpi),
            top: nav_y,
            right: w - sc(122, dpi),
            bottom: nav_y + nav_sz,
        };
        let th_hov = s.hover_alpha(&HoverTarget::Button(12));
        if th_hov > 0.01 {
            fill_round(hdc, &th_btn, blend(th.bar_bg, th.hover_bg, th_hov), nav_sz / 2);
        }
        draw_icon(
            hdc,
            if th.dark { Icon::Sun } else { Icon::Moon },
            (th_btn.left + th_btn.right) / 2,
            (th_btn.top + th_btn.bottom) / 2,
            nav_ico,
            th.icon,
        );

        let menu_btn = RECT {
            left: w - sc(118, dpi),
            top: nav_y,
            right: w - sc(90, dpi),
            bottom: nav_y + nav_sz,
        };
        let m_hov = if s.menu_open { 1.0 } else { s.hover_alpha(&HoverTarget::Button(13)) };
        if m_hov > 0.01 {
            fill_round(hdc, &menu_btn, blend(th.bar_bg, th.hover_bg, m_hov), nav_sz / 2);
        }
        draw_icon(
            hdc,
            Icon::DotsVertical,
            (menu_btn.left + menu_btn.right) / 2,
            (menu_btn.top + menu_btn.bottom) / 2,
            nav_ico,
            th.icon,
        );

        let pr = RECT {
            left: w - sc(84, dpi),
            top: th_px + sc(7, dpi),
            right: w - sc(8, dpi),
            bottom: th_px + sc(37, dpi),
        };
        let signed = s.google_session_active;
        let pr_hov = if s.profile_open { 1.0 } else { s.hover_alpha(&HoverTarget::Button(14)) };
        let p_fill = if is_priv {
            blend(rgb(107, 33, 168), rgb(147, 51, 234), pr_hov)
        } else if signed {
            blend(th.accent, th.accent_deep, pr_hov * 0.3)
        } else {
            blend(th.accent_deep, th.accent, pr_hov)
        };
        fill_round(hdc, &pr, p_fill, 15);
        let av_sz = sc(22, dpi);
        fill_round(
            hdc,
            &RECT {
                left: pr.left + 4,
                top: pr.top + 4,
                right: pr.left + 4 + av_sz,
                bottom: pr.top + 4 + av_sz,
            },
            rgb(255, 255, 255),
            av_sz / 2,
        );
        draw_icon(
            hdc,
            if is_priv {
                Icon::ShieldCheck
            } else if signed {
                Icon::Check
            } else {
                Icon::User
            },
            pr.left + 4 + av_sz / 2,
            pr.top + 4 + av_sz / 2,
            super::golden(av_sz),
            if is_priv { rgb(107, 33, 168) } else { rgb(26, 115, 232) },
        );
        SelectObject(hdc, fonts.ui_small as *mut c_void);
        text_at(
            hdc,
            pr.left + 4 + av_sz + sc(2, dpi),
            pr.top + 4,
            pr.right - (pr.left + 4 + av_sz + sc(6, dpi)),
            av_sz,
            if is_priv { "Priv" } else if signed { "Acct" } else { "Sign" },
            rgb(255, 255, 255),
            true,
        );

        // Subtle 2px top loading progress bar
        if tab_loading && s.tabs[s.active].load_started.elapsed().as_millis() < 3500 {
            let ms = s.tabs[s.active].load_started.elapsed().as_millis() as f64;
            let frac = (1.0 - (-ms / 900.0).exp()) * 0.88;
            let prog = (w as f64 * frac) as i32;
            fill_rect(
                hdc,
                &RECT {
                    left: 0,
                    top: th_px + bh_px - 2,
                    right: prog.max(w / 14).min(w),
                    bottom: th_px + bh_px,
                },
                th.accent,
            );
        }

        // 3) BOOKMARKS BAR + OVERFLOW + RAM + IMPORT + STORE + PREFS
        let bk_y = th_px + bh_px;
        fill_rect(hdc, &RECT { left: 0, top: bk_y, right: w, bottom: top }, th.book_bg);
        SelectObject(hdc, fonts.ui_small as *mut c_void);
        let mut bx = PAD;
        let right_reserve = sc(408, dpi);
        let fav_sz = super::golden(top - bk_y - sc(4, dpi));
        let bk_ico_sz = super::golden(sc(22, dpi));
        for (i, b) in s.bookmarks.iter().enumerate() {
            let tw_b = sc((b.label.chars().count() as i32 * 7 + 34).min(172), dpi);
            if bx + tw_b > w - right_reserve {
                break;
            }
            let bm_hov = s.hover_alpha(&HoverTarget::Bookmark(i));
            if bm_hov > 0.01 {
                fill_round(
                    hdc,
                    &RECT { left: bx, top: bk_y + 3, right: bx + tw_b, bottom: top - 3 },
                    blend(th.book_bg, th.hover_bg, bm_hov),
                    7,
                );
            }
            let b_host = host_slice(&b.url);
            let mut bh_buf = [0u8; 128];
            let b_ico_y = bk_y + (top - bk_y - fav_sz) / 2;
            let b_fav = if s.favicons.is_empty() {
                None
            } else if let Some(hl) = lower_host_stack(&mut bh_buf, b_host) {
                s.favicons.get(hl)
            } else {
                None
            };
            if let Some(fav) = b_fav {
                draw_bitmap_fit(hdc, fav, bx + sc(5, dpi), b_ico_y, fav_sz, fav_sz);
            } else {
                fill_round(
                    hdc,
                    &RECT {
                        left: bx + sc(6, dpi),
                        top: b_ico_y + 2,
                        right: bx + sc(6, dpi) + sc(13, dpi),
                        bottom: b_ico_y + sc(15, dpi),
                    },
                    favicon_color(b_host),
                    5,
                );
            }
            text_at(
                hdc,
                bx + sc(26, dpi),
                bk_y + 2,
                tw_b - sc(30, dpi),
                top - bk_y - 4,
                &b.label,
                th.text,
                false,
            );
            bx += tw_b + 6;
        }

        let vis_bm_cnt = visible_bookmarks_count(&s.bookmarks, w, dpi);
        if vis_bm_cnt < s.bookmarks.len() {
            let ov_r = RECT {
                left: w - sc(402, dpi),
                top: bk_y + 3,
                right: w - sc(370, dpi),
                bottom: top - 3,
            };
            let ov_hov = if s.bm_overflow_open {
                1.0
            } else {
                s.hover_alpha(&HoverTarget::Button(34))
            };
            fill_round(
                hdc,
                &ov_r,
                blend(th.bar_bg, th.hover_bg, ov_hov),
                7,
            );
            draw_icon(
                hdc,
                Icon::ChevronRight,
                (ov_r.left + ov_r.right) / 2,
                (ov_r.top + ov_r.bottom) / 2,
                bk_ico_sz,
                th.text,
            );
        }

        // RAM pill
        let ram_rect = RECT {
            left: w - sc(364, dpi),
            top: bk_y + 3,
            right: w - sc(274, dpi),
            bottom: top - 3,
        };
        let ram_clr = if s.wv.is_booted() { th.gold } else { th.green };
        let ram_hov = s.hover_alpha(&HoverTarget::Button(30));
        fill_round(
            hdc,
            &ram_rect,
            blend(th.surface, th.hover_bg, ram_hov),
            9,
        );
        draw_icon(
            hdc,
            Icon::Bolt,
            ram_rect.left + sc(14, dpi),
            (ram_rect.top + ram_rect.bottom) / 2,
            bk_ico_sz,
            ram_clr,
        );
        let mut ram_buf = [0u8; 32];
        let ram_lbl = if s.ram_ws_mb >= 0.05 {
            fmt_suffix_u64(&mut ram_buf, s.ram_ws_mb.round() as u64, b" MB")
        } else {
            "— MB"
        };
        text_at(
            hdc,
            ram_rect.left + sc(22, dpi),
            ram_rect.top,
            sc(64, dpi),
            ram_rect.bottom - ram_rect.top,
            ram_lbl,
            ram_clr,
            true,
        );

        // Import
        let imp_r = RECT {
            left: w - sc(268, dpi),
            top: bk_y + 3,
            right: w - sc(190, dpi),
            bottom: top - 3,
        };
        let imp_hov = s.hover_alpha(&HoverTarget::Button(31));
        if imp_hov > 0.01 {
            fill_round(hdc, &imp_r, blend(th.book_bg, th.hover_bg, imp_hov), 7);
        }
        draw_icon(
            hdc,
            Icon::Import,
            imp_r.left + sc(14, dpi),
            (imp_r.top + imp_r.bottom) / 2,
            bk_ico_sz,
            th.accent,
        );
        text_at(
            hdc,
            imp_r.left + sc(26, dpi),
            bk_y + 2,
            sc(48, dpi),
            top - bk_y - 4,
            "Import",
            th.accent,
            false,
        );

        // Store
        let store_r = RECT {
            left: w - sc(184, dpi),
            top: bk_y + 3,
            right: w - sc(86, dpi),
            bottom: top - 3,
        };
        let store_hov = s.hover_alpha(&HoverTarget::Button(32));
        if store_hov > 0.01 {
            fill_round(hdc, &store_r, blend(th.book_bg, th.hover_bg, store_hov), 7);
        }
        draw_icon(
            hdc,
            Icon::Puzzle,
            store_r.left + sc(15, dpi),
            (store_r.top + store_r.bottom) / 2,
            bk_ico_sz,
            th.accent,
        );
        let mut store_buf = [0u8; 40];
        let ext_lbl = if ext_cnt > 0 {
            fmt_prefix_suffix_u64(&mut store_buf, b"Store (", ext_cnt as u64, b")")
        } else {
            "Store"
        };
        text_at(
            hdc,
            store_r.left + sc(28, dpi),
            bk_y + 2,
            sc(66, dpi),
            top - bk_y - 4,
            ext_lbl,
            th.text,
            false,
        );

        // Settings
        let set_r = RECT {
            left: w - sc(80, dpi),
            top: bk_y + 3,
            right: w - sc(8, dpi),
            bottom: top - 3,
        };
        let set_hov = s.hover_alpha(&HoverTarget::Button(33));
        if set_hov > 0.01 {
            fill_round(hdc, &set_r, blend(th.book_bg, th.hover_bg, set_hov), 7);
        }
        draw_icon(
            hdc,
            Icon::Gear,
            set_r.left + sc(14, dpi),
            (set_r.top + set_r.bottom) / 2,
            bk_ico_sz,
            th.dim,
        );
        text_at(
            hdc,
            set_r.left + sc(26, dpi),
            bk_y + 2,
            sc(44, dpi),
            top - bk_y - 4,
            "Prefs",
            th.dim,
            false,
        );
        hline(hdc, 0, top - 1, w, th.border);
    }
}

/// Persistent high-contrast anti-spoof origin banner while a page is in fullscreen mode.
pub unsafe fn paint_fullscreen_banner(s: &State, hdc: HDC, w: i32, dpi: i32) {
    let Some(ref origin) = s.fullscreen_origin else {
        return;
    };
    let th = s.theme;
    let fonts = s.fonts_ref();
    let msg = format!("{origin}  —  Press Esc to exit fullscreen");
    unsafe {
        SelectObject(hdc, fonts.ui_bold as *mut c_void);
        let bw = (text_width(hdc, &msg) + sc(48, dpi))
            .clamp(sc(240, dpi), (w - sc(32, dpi)).max(sc(240, dpi)));
        let bh = sc(32, dpi);
        let bx = (w - bw) / 2;
        let by = s.top_h() + sc(10, dpi);
        let br = RECT { left: bx, top: by, right: bx + bw, bottom: by + bh };
        super::fill_round_shadow(hdc, &br, rgb(22, 24, 30), th.accent, 16);
        draw_icon(hdc, Icon::Lock, bx + sc(18, dpi), by + bh / 2, sc(13, dpi), th.green);
        text_at(hdc, bx + sc(30, dpi), by, bw - sc(40, dpi), bh, &msg, rgb(245, 247, 252), false);
    }
}
