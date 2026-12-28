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
use super::hit::{HoverTarget, field_rect, tab_width, visible_bookmarks_count};
use super::icons::{Icon, draw_icon, draw_spinner, paint_brand_icon};
use super::{
    EngineMode, PAD, bar_h, draw_bitmap_fit, favicon_color, fill_rect, fill_round,
    fill_round_border, hline, host_of, sc, tab_h, text_at, text_width, top_h,
};

pub unsafe fn paint_chrome(s: &State, hdc: HDC, w: i32, dpi: i32) {
    let th = s.theme;
    let th_px = tab_h(dpi);
    let bh_px = bar_h(dpi);
    let top = top_h(dpi);
    let fonts = s.fonts_ref();
    let ico_sz = super::golden(sc(26, dpi));

    unsafe {
        // 1) TAB STRIP + TOP-LEFT EMBLEM + INTEGRATED WINDOW CONTROLS
        fill_rect(hdc, &RECT { left: 0, top: 0, right: w, bottom: th_px }, th.tabs_bg);
        let brand_hov = s.hover_alpha(&HoverTarget::Button(43));
        if brand_hov > 0.01 {
            fill_round(
                hdc,
                &RECT { left: 4, top: 4, right: sc(40, dpi), bottom: th_px - 4 },
                blend(th.tabs_bg, th.hover_bg, brand_hov),
                9,
            );
        }
        paint_brand_icon(
            hdc,
            sc(22, dpi),
            th_px / 2,
            super::golden(th_px) / 2,
            th.accent_idx,
            th.accent,
            th.accent_deep,
        );

        let bx0 = sc(44, dpi);
        let tw = tab_width(s.tabs.len(), w, dpi);
        for (i, t) in s.tabs.iter().enumerate() {
            let left = bx0 + i as i32 * tw;
            let active = i == s.active;
            let h_amt = s.hover_alpha(&HoverTarget::Tab(i))
                .max(s.hover_alpha(&HoverTarget::TabClose(i)));
            let bg = if active {
                th.tab_active
            } else if h_amt > 0.01 {
                blend(th.tab_inactive, th.tab_hover, h_amt)
            } else {
                th.tab_inactive
            };
            let r = RECT {
                left,
                top: if active { 4 } else { 6 },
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
                    &RECT { left: left + tw - 2, top: 9, right: left + tw - 1, bottom: th_px - 6 },
                    th.border,
                );
            }

            let host = host_of(&t.url).to_ascii_lowercase();
            let ico_x = left + sc(9, dpi);
            let ico_y = (th_px - ico_sz) / 2 + 1;
            let ico_cx = ico_x + ico_sz / 2;
            let ico_cy = ico_y + ico_sz / 2;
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
            } else if t.keep_awake {
                draw_icon(hdc, Icon::MusicNote, ico_cx, ico_cy, ico_sz, th.green);
            } else if t.playing_audio {
                draw_icon(hdc, Icon::VolumeOn, ico_cx, ico_cy, ico_sz, th.accent);
            } else if t.discarded {
                draw_icon(hdc, Icon::SleepMoon, ico_cx, ico_cy, ico_sz, th.dim);
            } else if let Some(fav) = s.favicons.get(&host) {
                draw_bitmap_fit(hdc, fav, ico_x, ico_y, ico_sz, ico_sz);
            } else {
                let fav_clr = if t.is_new_tab() || t.url.starts_with("lumen://") {
                    th.accent
                } else {
                    favicon_color(&host)
                };
                fill_round(
                    hdc,
                    &RECT { left: ico_x, top: ico_y, right: ico_x + ico_sz, bottom: ico_y + ico_sz },
                    fav_clr,
                    ico_sz / 2,
                );
            }

            let title = if t.title.is_empty() {
                if t.is_new_tab() { "New Tab".to_string() } else { host }
            } else {
                t.title.clone()
            };
            SelectObject(hdc, if active { fonts.ui_bold } else { fonts.ui } as *mut c_void);
            text_at(
                hdc,
                left + sc(32, dpi),
                2,
                (tw - sc(60, dpi)).max(20),
                th_px - 2,
                &title,
                if active { th.text } else { th.dim },
                false,
            );

            let chov = s.hover_alpha(&HoverTarget::TabClose(i));
            let cx_r = sc(26, dpi);
            if chov > 0.01 {
                fill_round(
                    hdc,
                    &RECT {
                        left: left + tw - cx_r,
                        top: 8,
                        right: left + tw - sc(6, dpi),
                        bottom: th_px - 6,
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
                super::golden(sc(19, dpi)),
                if active || chov > 0.2 { th.text } else { th.dim },
            );
        }

        // Smooth spring-gliding top accent indicator across tabs
        let ind_x = if s.anim.tab_pill_x.initialized {
            s.anim.tab_pill_x.pos.round() as i32
        } else {
            bx0 + s.active as i32 * tw
        };
        let ind_w = if s.anim.tab_pill_w.initialized {
            s.anim.tab_pill_w.pos.round() as i32
        } else {
            tw
        };
        let ind_clr = if s.tabs[s.active].engine == EngineMode::Pro {
            th.green
        } else {
            th.accent
        };
        fill_round(
            hdc,
            &RECT {
                left: ind_x + sc(10, dpi),
                top: 4,
                right: ind_x + ind_w - sc(12, dpi),
                bottom: 7,
            },
            ind_clr,
            2,
        );

        let nx = bx0 + s.tabs.len() as i32 * tw;
        let nt_hov = s.hover_alpha(&HoverTarget::NewTab);
        if nt_hov > 0.01 {
            fill_round(
                hdc,
                &RECT { left: nx + 2, top: 6, right: nx + th_px - 4, bottom: th_px - 4 },
                blend(th.tabs_bg, th.hover_bg, nt_hov),
                10,
            );
        }
        draw_icon(
            hdc,
            Icon::Plus,
            nx + (th_px - 2) / 2,
            th_px / 2 + 1,
            super::golden(sc(23, dpi)),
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

        let url = s.tabs[s.active].url.clone();
        let is_store_page = extstore::detect_store_target(&url).is_some();
        let (badge_icon, badge_clr) = if s.tabs[s.active].status.starts_with("BLOCKED") {
            (Icon::Shield, th.danger)
        } else if url.starts_with("https://") {
            (Icon::Lock, th.green)
        } else if url.starts_with("lumen://") || s.tabs[s.active].is_new_tab() {
            (Icon::Bolt, th.accent)
        } else {
            (Icon::Globe, th.dim)
        };
        draw_icon(
            hdc,
            badge_icon,
            field_x + sc(20, dpi),
            fy + fh / 2,
            super::golden(sc(24, dpi)),
            badge_clr,
        );

        SelectObject(hdc, fonts.ui as *mut c_void);
        let right_reserve_field = if is_store_page { sc(248, dpi) } else { sc(168, dpi) };
        let url_text_w = (field_w - right_reserve_field).max(40);
        if s.url_focus && s.url_selected_all && !url.is_empty() {
            let tw_url = text_width(hdc, &url).min(url_text_w);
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
        let shown_url = if url.is_empty() {
            if s.tabs[s.active].is_new_tab() {
                let eng = crate::store::SEARCH_ENGINES
                    .get(s.settings.search_engine)
                    .unwrap_or(&crate::store::SEARCH_ENGINES[0])
                    .0;
                format!("Search ({eng}) or enter URL…")
            } else {
                "Search or enter URL…".to_string()
            }
        } else {
            url.clone()
        };
        text_at(
            hdc,
            field_x + sc(38, dpi),
            fy + sc(3, dpi),
            url_text_w,
            fh - sc(6, dpi),
            &shown_url,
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
        let tab_ref = &s.tabs[s.active];
        if is_store_page {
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
        } else if url.starts_with("http") && !tab_ref.loading {
            let sp = if tab_ref.from_cache {
                "0ms".to_string()
            } else {
                format!("{}ms", tab_ref.last_fetch_ms)
            };
            text_at(
                hdc,
                field_x + field_w - sc(152, dpi),
                fy + sc(4, dpi),
                sc(48, dpi),
                fh - sc(8, dpi),
                &sp,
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
            text_at(
                hdc,
                bd.left,
                bd.top,
                bd.right - bd.left,
                bd.bottom - bd.top,
                &ext_cnt.to_string(),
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
        let p_fill = if signed {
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
            if signed { Icon::Check } else { Icon::User },
            pr.left + 4 + av_sz / 2,
            pr.top + 4 + av_sz / 2,
            super::golden(av_sz),
            rgb(26, 115, 232),
        );
        SelectObject(hdc, fonts.ui_small as *mut c_void);
        text_at(
            hdc,
            pr.left + 4 + av_sz + sc(2, dpi),
            pr.top + 4,
            pr.right - (pr.left + 4 + av_sz + sc(6, dpi)),
            av_sz,
            if signed { "Acct" } else { "Sign" },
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
            let b_host = host_of(&b.url).to_ascii_lowercase();
            let b_ico_y = bk_y + (top - bk_y - fav_sz) / 2;
            if let Some(fav) = s.favicons.get(&b_host) {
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
                    favicon_color(&b_host),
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
        let ram_lbl = if s.wv.is_booted() && s.ram_ws_mb > 0.1 {
            format!("{:.0} MB", s.ram_ws_mb)
        } else {
            format!("{:.0} MB", s.ram_ws_mb.max(6.0))
        };
        text_at(
            hdc,
            ram_rect.left + sc(22, dpi),
            ram_rect.top,
            sc(64, dpi),
            ram_rect.bottom - ram_rect.top,
            &ram_lbl,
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
        let ext_lbl = if ext_cnt > 0 {
            format!("Store ({ext_cnt})")
        } else {
            "Store".into()
        };
        text_at(
            hdc,
            store_r.left + sc(28, dpi),
            bk_y + 2,
            sc(66, dpi),
            top - bk_y - 4,
            &ext_lbl,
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
