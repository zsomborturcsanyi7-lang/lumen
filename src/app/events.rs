//! Win32 window message handler (`wnd_proc`) and input event processing.

use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{HDC, InvalidateRect};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowRect, IDC_ARROW, IDC_HAND, IDC_IBEAM, IsIconic, IsZoomed,
    LoadCursorW, PostQuitMessage, SWP_NOACTIVATE, SWP_NOZORDER, SetCursor, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_CHAR, WM_CLOSE, WM_CREATE, WM_DESTROY,
    WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONDOWN, WM_SETCURSOR, WM_SIZE, WM_TIMER,
};

use crate::html::ControlKind;
use crate::theme::to_argb;
use crate::ui::hit::{
    ContextMenu, ContextTarget, HoverTarget, ext_popup_visible_count, field_rect, hit_test,
    palette_items, tab_span, visible_bookmarks_count,
};
use crate::ui::popups::{MENU_ITEMS, PROFILE_ITEMS};
use crate::ui::{
    EngineMode, PAD, PAGE_TOP_PAD, SCROLLBAR_W, SPEED_DIAL, TIMER_ID, VERTICALS, bar_h, host_of,
    paint_buffered, paint_rect_buffered, sc, search_left_x, tab_h_for, vertical_w,
};
use crate::webview::WvEvent;
use crate::{clipboard, extstore, image, memopt, net, store};

use super::nav::{
    apply_page_response, build_omnibox, clamp_char_boundary, close_tab, count_find,
    execute_menu_item, go_history, handle_action, handle_onboard_click, handle_shortcut,
    handle_ticket_click, jump_to_find, navigate, navigate_full, new_tab, new_tab_with_url,
    open_background_pro_tab, open_devtools_for_active, push_toast, refresh_internal_if_needed,
    reload_tab, reopen_closed_tab, selected_text, spawn_store_install, spawn_store_url,
    submit_form, sync_tab_pill_anim, toggle_active_engine,
};
use super::state::{ExtJobResult, State};

fn ensure_high_fps(hwnd: HWND, s: &mut State) {
    if s.is_minimized {
        return;
    }
    if !s.anim.high_fps {
        s.anim.high_fps = true;
        s.anim.last_frame = Instant::now();
        crate::ui::anim::set_timer_res_1ms(true);
        unsafe { SetTimer(hwnd, TIMER_ID, 15, None) };
    }
}

fn step_animations(hwnd: HWND, s: &mut State) -> bool {
    if s.is_minimized {
        return false;
    }
    let row_y = hovered_popup_row_y(s);
    let (anim_ui, dt) = s.anim.tick(
        s.tabs[s.active].loading,
        s.any_floating_popup(),
        s.url_focus,
        row_y,
    );
    let anim_ov = s.anim.tick_overlays(s.palette_open, s.shield_popup_open, s.toast_active(), dt);
    let anim_scroll = if s.tabs[s.active].engine == EngineMode::Lite {
        let t = &mut s.tabs[s.active];
        crate::ui::anim::AnimState::step_scroll(
            t.scroll_target,
            &mut t.scroll_f,
            &mut t.scroll,
            dt,
        )
    } else {
        false
    };
    let still = anim_ui
        || anim_ov
        || anim_scroll
        || s.anim.is_busy(
            s.tabs[s.active].loading,
            s.any_floating_popup(),
            s.url_focus,
            s.toast_active(),
        );
    if still && !s.anim.high_fps {
        ensure_high_fps(hwnd, s);
    } else if !still && s.anim.high_fps {
        s.anim.high_fps = false;
        crate::ui::anim::set_timer_res_1ms(false);
        unsafe { SetTimer(hwnd, TIMER_ID, 500, None) };
    }
    anim_ui || anim_ov || anim_scroll
}

fn hovered_popup_row_y(s: &State) -> Option<f32> {
    let dpi = s.dpi;
    let th_px = tab_h_for(dpi, s.settings.compact_tabs);
    let bh_px = bar_h(dpi);
    match s.hover {
        HoverTarget::MenuItem(i) if s.menu_open => {
            let row_h = sc(32, dpi);
            Some((th_px + bh_px + 8 + i * row_h) as f32)
        }
        HoverTarget::ContextItem(i) => {
            if let Some(cm) = &s.context_menu {
                let row_h = sc(32, dpi);
                Some((cm.y + 6 + i as i32 * row_h) as f32)
            } else {
                None
            }
        }
        _ => None,
    }
}

unsafe fn state_ptr(hwnd: HWND) -> *mut State {
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State }
}

pub unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        0x0083 => {
            if wparam != 0 {
                unsafe {
                    if IsZoomed(hwnd) != 0 {
                        let rc = &mut *(lparam as *mut RECT);
                        let frame = GetSystemMetrics(32) + GetSystemMetrics(92);
                        rc.left += frame;
                        rc.top += frame;
                        rc.right -= frame;
                        rc.bottom -= frame;
                    }
                }
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        0x0084 => on_nchittest(hwnd, lparam),
        0x02E0 => {
            let p = unsafe { state_ptr(hwnd) };
            if !p.is_null() {
                let s = unsafe { &mut *p };
                let new_dpi = ((wparam as u32) & 0xffff) as i32;
                if (72..=384).contains(&new_dpi) {
                    s.dpi = new_dpi;
                }
                let rc = unsafe { &*(lparam as *const RECT) };
                unsafe {
                    SetWindowPos(
                        hwnd,
                        std::ptr::null_mut(),
                        rc.left,
                        rc.top,
                        rc.right - rc.left,
                        rc.bottom - rc.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                for t in &mut s.tabs {
                    t.layout_done = false;
                }
                let b = s.wv_bounds();
                s.wv.set_bounds(b);
                unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
            }
            0
        }
        WM_CREATE => {
            let cs = unsafe { &*(lparam as *const CREATESTRUCTW) };
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
                SetTimer(hwnd, TIMER_ID, 500, None);
            }
            if std::env::var("LUMEN_OFFSCREEN").is_ok() {
                unsafe {
                    SetWindowPos(
                        hwnd,
                        std::ptr::null_mut(),
                        -32000,
                        -32000,
                        0,
                        0,
                        0x0001 | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    ShowWindow(hwnd, 4);
                }
            } else if std::env::var("LUMEN_QUIET").is_ok() {
                unsafe { ShowWindow(hwnd, 7) };
            }
            0
        }
        WM_DESTROY => {
            crate::ui::anim::set_timer_res_1ms(false);
            let p = unsafe { state_ptr(hwnd) };
            if !p.is_null() {
                let s = unsafe { &mut *p };
                s.backbuffer = None;
                s.wv.close_ext_ui();
                s.wv.close_standby();
            }
            unsafe { PostQuitMessage(0) };
            0
        }
        WM_CLOSE => {
            let p = unsafe { state_ptr(hwnd) };
            if !p.is_null() {
                unsafe { (*p).save_session_if_enabled() };
            }
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_SIZE => {
            let p = unsafe { state_ptr(hwnd) };
            if !p.is_null() {
                let s = unsafe { &mut *p };
                let ww = (lparam as i32) & 0xffff;
                let hh = ((lparam >> 16) as i32) & 0xffff;
                if wparam == 1 || ww == 0 || hh == 0 || unsafe { IsIconic(hwnd) } != 0 {
                    s.is_minimized = true;
                    s.backbuffer = None;
                    if s.anim.high_fps {
                        s.anim.high_fps = false;
                        crate::ui::anim::set_timer_res_1ms(false);
                    }
                    unsafe { SetTimer(hwnd, TIMER_ID, 1000, None) };
                } else if ww >= 320 && hh >= 240 {
                    let was_min = s.is_minimized;
                    s.is_minimized = false;
                    if was_min && !s.anim.high_fps {
                        unsafe { SetTimer(hwnd, TIMER_ID, 500, None) };
                    }
                    s.size = (ww, hh);
                    let b = s.wv_bounds();
                    s.wv.set_bounds(b);
                    for t in &mut s.tabs {
                        t.layout_done = false;
                    }
                    unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
                }
            }
            0
        }
        0x0318 => {
            let p = unsafe { state_ptr(hwnd) };
            if !p.is_null() && wparam != 0 {
                let s = unsafe { &mut *p };
                unsafe { paint_buffered(s, wparam as HDC) };
                return 1;
            }
            0
        }
        WM_SETCURSOR => on_setcursor(hwnd, msg, wparam, lparam),
        WM_MOUSEMOVE => {
            let p = unsafe { state_ptr(hwnd) };
            if !p.is_null() {
                on_mouse_move(unsafe { &mut *p }, hwnd, lparam);
            }
            0
        }
        WM_LBUTTONUP => {
            let p = unsafe { state_ptr(hwnd) };
            if !p.is_null() {
                let s = unsafe { &mut *p };
                s.dragging_scroll = false;
                s.selecting = false;
            }
            0
        }
        WM_MBUTTONDOWN => {
            let p = unsafe { state_ptr(hwnd) };
            if !p.is_null() {
                let s = unsafe { &mut *p };
                let x = (lparam as i16) as i32;
                let y = ((lparam >> 16) as i16) as i32;
                match hit_test(s, x, y) {
                    HoverTarget::Tab(i) | HoverTarget::TabClose(i) => close_tab(s, i),
                    HoverTarget::Link(u) => {
                        let from_internal = s.tabs[s.active].url.starts_with("lumen://")
                            || s.tabs[s.active].is_new_tab();
                        let low = u.trim_start().to_ascii_lowercase();
                        if from_internal
                            || !(low.starts_with("action:") || low.starts_with("lumen:"))
                        {
                            new_tab_with_url(s, &u, false);
                        }
                    }
                    HoverTarget::Bookmark(i) => {
                        if let Some(b) = s.bookmarks.get(i).cloned() {
                            new_tab_with_url(s, &b.url, false);
                        }
                    }
                    _ => {}
                }
            }
            0
        }
        WM_RBUTTONDOWN => {
            let p = unsafe { state_ptr(hwnd) };
            if !p.is_null() {
                on_rbutton_down(unsafe { &mut *p }, hwnd, lparam);
            }
            0
        }
        WM_CHAR => {
            let p = unsafe { state_ptr(hwnd) };
            if !p.is_null() {
                on_char(unsafe { &mut *p }, hwnd, wparam);
            }
            0
        }
        WM_KEYDOWN => {
            let p = unsafe { state_ptr(hwnd) };
            if !p.is_null() {
                on_key_down(unsafe { &mut *p }, hwnd, wparam);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let p = unsafe { state_ptr(hwnd) };
            if !p.is_null() {
                return on_lbutton_down(unsafe { &mut *p }, hwnd, lparam);
            }
            0
        }
        WM_MOUSEWHEEL => {
            let p = unsafe { state_ptr(hwnd) };
            if !p.is_null() {
                let s = unsafe { &mut *p };
                if s.tabs[s.active].engine == EngineMode::Lite {
                    let delta = ((wparam >> 16) as i16) as i32;
                    let ctrl = (unsafe { GetKeyState(0x11) } as u16 & 0x8000) != 0;
                    if ctrl {
                        s.zoom = (s.zoom + if delta > 0 { 10 } else { -10 }).clamp(50, 200);
                        for t in &mut s.tabs {
                            t.layout_done = false;
                        }
                    } else {
                        let top = s.top_h();
                        let t = &mut s.tabs[s.active];
                        let view_h = (s.size.1 - top).max(100);
                        let max_s = (t.content_height - view_h).max(0);
                        let bound = if !t.doc.results.is_empty() {
                            (t.doc.results.len() as i32 * 140).max(max_s)
                        } else {
                            max_s
                        };
                        t.scroll_target = (t.scroll_target - delta / 2).clamp(0, bound);
                        let _ = crate::ui::anim::AnimState::step_scroll(
                            t.scroll_target,
                            &mut t.scroll_f,
                            &mut t.scroll,
                            0.016,
                        );
                        ensure_high_fps(hwnd, s);
                    }
                    unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
                }
            }
            0
        }
        WM_TIMER => {
            let p = unsafe { state_ptr(hwnd) };
            if !p.is_null() {
                on_timer(unsafe { &mut *p }, hwnd);
            }
            0
        }
        WM_PAINT => {
            let p = unsafe { state_ptr(hwnd) };
            if p.is_null() {
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            let s = unsafe { &mut *p };
            if s.is_minimized {
                unsafe {
                    let mut ps: windows_sys::Win32::Graphics::Gdi::PAINTSTRUCT = std::mem::zeroed();
                    let _ = windows_sys::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
                    windows_sys::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
                }
                return 0;
            }
            // Advance animations on paint if >= 10ms elapsed so rapid input never starves 60 FPS motion
            if s.anim.last_frame.elapsed().as_millis() >= 10
                && (s.anim.high_fps
                    || s.tabs[s.active].loading
                    || s.tabs[s.active].scroll != s.tabs[s.active].scroll_target)
            {
                let _ = step_animations(hwnd, s);
            }
            unsafe {
                let mut ps: windows_sys::Win32::Graphics::Gdi::PAINTSTRUCT = std::mem::zeroed();
                let hdc = windows_sys::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
                let partial = ps.rcPaint.right > ps.rcPaint.left
                    && ps.rcPaint.bottom > ps.rcPaint.top
                    && (ps.rcPaint.left > 0
                        || ps.rcPaint.top > 0
                        || ps.rcPaint.right < s.size.0
                        || ps.rcPaint.bottom < s.size.1);
                if partial && s.backbuffer.is_some() {
                    paint_rect_buffered(s, hdc, ps.rcPaint);
                } else {
                    paint_buffered(s, hdc);
                }
                windows_sys::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
            }
            0
        }
        m if m == net::WM_APP_WAKE => {
            let p = unsafe { state_ptr(hwnd) };
            if !p.is_null() {
                let s = unsafe { &mut *p };
                if drain_async_channels(s, hwnd) {
                    unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
                }
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn on_nchittest(hwnd: HWND, lparam: LPARAM) -> LRESULT {
    let p = unsafe { state_ptr(hwnd) };
    if p.is_null() {
        return unsafe { DefWindowProcW(hwnd, 0x0084, 0, lparam) };
    }
    let s = unsafe { &*p };
    let sx = (lparam as i16) as i32;
    let sy = ((lparam >> 16) as i16) as i32;
    let mut wr: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetWindowRect(hwnd, &mut wr) };
    let rx = sx - wr.left;
    let ry = sy - wr.top;
    let ww = wr.right - wr.left;
    let wh = wr.bottom - wr.top;
    let dpi = s.dpi;
    let b = sc(6, dpi);
    if unsafe { IsZoomed(hwnd) } == 0 {
        let left = rx < b;
        let right = rx >= ww - b;
        let top = ry < b;
        let bot = ry >= wh - b;
        if top && left { return 13; }
        if top && right { return 14; }
        if bot && left { return 16; }
        if bot && right { return 17; }
        if left { return 10; }
        if right { return 11; }
        if top { return 12; }
        if bot { return 15; }
    }
    let th_px = tab_h_for(dpi, s.settings.compact_tabs);
    if ry >= 0 && ry < th_px {
        let last_end = if !s.tabs.is_empty() {
            let (lx, lw) = tab_span(&s.tabs, s.tabs.len() - 1, s.size.0, dpi);
            lx + lw + th_px
        } else {
            sc(44, dpi) + th_px
        };
        if rx >= sc(42, dpi) && rx >= last_end && rx < s.size.0 - sc(138, dpi) {
            return 2;
        }
    }
    1
}

fn on_setcursor(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let p = unsafe { state_ptr(hwnd) };
    if !p.is_null() && ((lparam as u32) & 0xffff) == 1 {
        let s = unsafe { &*p };
        let id = match &s.hover {
            HoverTarget::Link(_)
            | HoverTarget::Button(_)
            | HoverTarget::Tab(_)
            | HoverTarget::TabClose(_)
            | HoverTarget::TabMute(_)
            | HoverTarget::NewTab
            | HoverTarget::Bookmark(_)
            | HoverTarget::BookmarkOverflowItem(_)
            | HoverTarget::MenuItem(_)
            | HoverTarget::ProfileItem(_)
            | HoverTarget::ExtItem(_)
            | HoverTarget::ShieldItem(_)
            | HoverTarget::PaletteItem(_)
            | HoverTarget::PromptBtn(_)
            | HoverTarget::ContextItem(_)
            | HoverTarget::OmniItem(_)
            | HoverTarget::SpeedDial(_)
            | HoverTarget::NewTabPill(_)
            | HoverTarget::OnboardItem(_) => IDC_HAND,
            HoverTarget::NewTabSearch => IDC_IBEAM,
            HoverTarget::TicketItem(idx) => {
                let is_field = s
                    .ticket_regions
                    .get(*idx)
                    .is_some_and(|r| r.4.starts_with("ticket:field:"));
                if is_field { IDC_IBEAM } else { IDC_HAND }
            }
            HoverTarget::Form(bi) => {
                let is_btn = s.tabs[s.active]
                    .form_boxes
                    .iter()
                    .any(|f| f.block_idx == *bi && f.kind == ControlKind::Submit);
                if is_btn { IDC_HAND } else { IDC_IBEAM }
            }
            _ => IDC_ARROW,
        };
        unsafe { SetCursor(LoadCursorW(std::ptr::null_mut(), id)) };
        return 1;
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn on_mouse_move(s: &mut State, hwnd: HWND, lparam: LPARAM) {
    let x = (lparam as i16) as i32;
    let y = ((lparam >> 16) as i16) as i32;

    if s.dragging_scroll {
        let top = s.top_h();
        let t = &mut s.tabs[s.active];
        let view_h = (s.size.1 - top).max(100);
        let max_scroll = (t.content_height - view_h).max(0);
        if max_scroll > 0 {
            let frac = ((y - top - s.scroll_drag_offset) as f32 / view_h as f32).clamp(0.0, 1.0);
            t.set_scroll_immediate((frac * max_scroll as f32) as i32);
            unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
        }
        return;
    }

    if s.selecting && y >= s.top_h() {
        let top = s.top_h();
        let t = &mut s.tabs[s.active];
        let py = y - top - PAGE_TOP_PAD + t.scroll;
        if let Some((idx, _)) = t
            .lines
            .iter()
            .enumerate()
            .find(|(_, l)| py >= l.y && py < l.y + l.h)
        {
            if s.sel_end_line != Some(idx) {
                s.sel_end_line = Some(idx);
                unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
            }
        }
        return;
    }

    let new_hover = hit_test(s, x, y);
    if new_hover != s.hover {
        let next_hover_url = match &new_hover {
            HoverTarget::Link(u) => Some(u.clone()),
            HoverTarget::Bookmark(i) => s.bookmarks.get(*i).map(|b| b.url.clone()),
            HoverTarget::SpeedDial(i) => crate::ui::SPEED_DIAL.get(*i).map(|d| d.2.to_string()),
            HoverTarget::OmniItem(i) => s.omni_suggestions.get(*i).map(|o| o.url.clone()),
            _ => None,
        };
        let old = std::mem::replace(&mut s.hover, new_hover.clone());
        match next_hover_url {
            Some(u) if u.starts_with("http://") || u.starts_with("https://") => {
                if !s.private_mode
                    && !s.tabs.get(s.active).is_some_and(|t| t.private)
                    && crate::security::is_safe_webview_nav(&u, false)
                {
                    if let Some(host) = crate::adblock::host_from_url(&u) {
                        if !crate::security::is_known_threat_host(&host) && host.contains('.') {
                            static LAST_DNS: std::sync::OnceLock<std::sync::Mutex<(String, Instant)>> =
                                std::sync::OnceLock::new();
                            let lock = LAST_DNS.get_or_init(|| {
                                std::sync::Mutex::new((String::new(), Instant::now()))
                            });
                            let should_warm = lock.lock().ok().is_some_and(|mut g| {
                                if g.0 != host || g.1.elapsed() >= Duration::from_secs(30) {
                                    g.0 = host.clone();
                                    g.1 = Instant::now();
                                    true
                                } else {
                                    false
                                }
                            });
                            if should_warm {
                                let port = if u.starts_with("http://") { 80u16 } else { 443u16 };
                                std::thread::spawn(move || {
                                    use std::net::ToSocketAddrs;
                                    let _ = (host.as_str(), port).to_socket_addrs();
                                });
                            }
                        }
                    }
                }
                s.hover_url = Some(u);
                s.hover_since = Some(Instant::now());
            }
            _ => {
                s.hover_url = None;
                s.hover_since = None;
            }
        }
        s.anim.on_hover_change(old, &new_hover);
        if matches!(new_hover, HoverTarget::NewTab)
            && s.wv.is_booted()
            && memopt::system_memory_info().avail_phys_mb >= 1536.0
        {
            s.wv.ensure_standby_controller();
        }
        ensure_high_fps(hwnd, s);
        unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
    }
}

fn on_rbutton_down(s: &mut State, hwnd: HWND, lparam: LPARAM) {
    let x = (lparam as i16) as i32;
    let y = ((lparam >> 16) as i16) as i32;
    s.close_overlays();

    let dpi = s.dpi;
    let th_px = tab_h_for(dpi, s.settings.compact_tabs);
    let bh_px = bar_h(dpi);
    let hit = hit_test(s, x, y);

    let (target, items): (ContextTarget, Vec<(String, &'static str)>) = match hit {
        HoverTarget::Tab(ti) | HoverTarget::TabClose(ti) | HoverTarget::TabMute(ti)
            if ti < s.tabs.len() =>
        {
            let tid = s.tabs[ti].id;
            let ka = s.tabs[ti].keep_awake || s.wv.is_keep_awake(tid);
            let muted = s.tabs[ti].muted || s.wv.is_muted(tid);
            let pinned = s.tabs[ti].pinned;
            (
                ContextTarget::Tab(ti),
                vec![
                    ("New Tab to the Right".into(), "tab_new_next"),
                    ("Duplicate Tab".into(), "tab_dup"),
                    ("Reload Tab".into(), "tab_reload"),
                    (
                        if pinned { "Unpin Tab".into() } else { "Pin Tab".into() },
                        "tab_pin",
                    ),
                    (
                        if muted { "Unmute Tab".into() } else { "Mute Tab".into() },
                        "tab_mute",
                    ),
                    (
                        if ka {
                            "Disable Keep Awake".into()
                        } else {
                            "Keep Tab Awake for Audio".into()
                        },
                        "tab_keep_awake",
                    ),
                    ("Add to Reading List".into(), "tab_reading"),
                    ("Close Tabs to Right".into(), "tab_close_right"),
                    ("Close Other Tabs".into(), "tab_close_others"),
                    ("Reopen Closed Tab".into(), "reopen_tab"),
                    ("Close Tab".into(), "tab_close"),
                ],
            )
        }
        HoverTarget::Bookmark(bi) if bi < s.bookmarks.len() => (
            ContextTarget::Bookmark(bi),
            vec![
                ("Open Bookmark".into(), "bm_open"),
                ("Open in New Tab".into(), "bm_open_tab"),
                ("Copy Bookmark URL".into(), "bm_copy"),
                ("Delete Bookmark".into(), "bm_delete"),
                ("Manage Bookmarks".into(), "bm_manage"),
            ],
        ),
        HoverTarget::SpeedDial(si) if si < SPEED_DIAL.len() => (
            ContextTarget::SpeedDial(si),
            vec![
                (format!("Open {}", SPEED_DIAL[si].0), "sd_open"),
                ("Open in New Tab".into(), "sd_open_tab"),
                ("Copy URL".into(), "sd_copy"),
            ],
        ),
        HoverTarget::Link(u) => (
            ContextTarget::Link(u),
            vec![
                ("Open Link in New Tab".into(), "open_tab"),
                ("Copy Link Address".into(), "copy_link"),
                ("Back".into(), "back"),
                ("Forward".into(), "forward"),
                ("Reload".into(), "reload"),
                ("Developer Tools (F12)".into(), "devtools"),
            ],
        ),
        _ => {
            let (fx, fw) = field_rect(s.size.0, dpi);
            if y >= th_px && y < th_px + bh_px && x >= fx && x < fx + fw {
                (
                    ContextTarget::AddressBar,
                    vec![
                        ("Paste and Go".into(), "addr_paste_go"),
                        ("Paste".into(), "addr_paste"),
                        ("Copy Current URL".into(), "addr_copy"),
                        ("Select All".into(), "addr_select_all"),
                        ("Search Engine Settings…".into(), "addr_search_settings"),
                    ],
                )
            } else {
                let mut v = Vec::new();
                if !selected_text(s).is_empty() {
                    v.push(("Copy Selection".into(), "copy_sel"));
                }
                v.push(("Back".into(), "back"));
                v.push(("Forward".into(), "forward"));
                v.push(("Reload (F5)".into(), "reload"));
                v.push(("Add to Bookmarks".into(), "save_bm"));
                v.push(("Find in Page (Ctrl+F)".into(), "find"));
                v.push(("Switch Engine (Lite / Pro)".into(), "engine"));
                v.push(("Developer Tools (F12)".into(), "devtools"));
                v.push(("Toggle Theme".into(), "theme"));
                (ContextTarget::Page, v)
            }
        }
    };

    s.last_ctx_kind = target.kind_str();
    s.last_ctx_items = items.len();
    let cm_w = sc(244, dpi);
    let row_h = sc(32, dpi);
    let mx = x.min(s.size.0 - cm_w - 6).max(4);
    let min_y = if y < th_px { th_px } else { 4 };
    let my = y
        .min(s.size.1 - (items.len() as i32 * row_h + 12))
        .max(min_y);
    s.context_menu = Some(ContextMenu {
        x: mx,
        y: my,
        target,
        items,
    });
    s.anim.on_popup_open();
    s.sync_webview();
    unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn prev_word_boundary(text: &str, pos: usize) -> usize {
    let mut cur = clamp_char_boundary(text, pos);
    while cur > 0 {
        let Some((idx, c)) = text[..cur].char_indices().last() else {
            break;
        };
        if !c.is_whitespace() {
            break;
        }
        cur = idx;
    }
    if cur == 0 {
        return 0;
    }
    let word_run = text[..cur]
        .char_indices()
        .last()
        .map(|(_, c)| is_word_char(c))
        .unwrap_or(false);
    while cur > 0 {
        let Some((idx, c)) = text[..cur].char_indices().last() else {
            break;
        };
        if c.is_whitespace() || is_word_char(c) != word_run {
            break;
        }
        cur = idx;
    }
    cur
}

fn next_word_boundary(text: &str, pos: usize) -> usize {
    let mut cur = clamp_char_boundary(text, pos);
    while cur < text.len() {
        let Some((_, c)) = text[cur..].char_indices().next() else {
            break;
        };
        if !c.is_whitespace() {
            break;
        }
        cur += c.len_utf8();
    }
    if cur >= text.len() {
        return text.len();
    }
    let word_run = text[cur..]
        .char_indices()
        .next()
        .map(|(_, c)| is_word_char(c))
        .unwrap_or(false);
    while cur < text.len() {
        let Some((_, c)) = text[cur..].char_indices().next() else {
            break;
        };
        if c.is_whitespace() || is_word_char(c) != word_run {
            break;
        }
        cur += c.len_utf8();
    }
    cur
}

fn on_char(s: &mut State, hwnd: HWND, wparam: WPARAM) {
    let ch = wparam as u16;
    if (ch < 32 && ch != 8 && ch != 9 && ch != 13) || ch == 0x7F {
        return;
    }
    if (0xD800..=0xDFFF).contains(&ch) {
        return;
    }
    let ctrl_down = (unsafe { GetKeyState(0x11) } as u16 & 0x8000) != 0;
    if (ch == 8 || ch == 0x20) && ctrl_down {
        return;
    }
    if s.palette_open {
        if ch == 13 {
            let entries = palette_items(s);
            if let Some(ent) = entries.get(s.palette_sel) {
                let act = ent.action.clone();
                s.palette_open = false;
                navigate(s, &act, true);
            } else {
                s.palette_open = false;
                s.sync_webview();
            }
        } else if ch == 8 {
            s.palette_query.pop();
            s.palette_sel = 0;
        } else if ch >= 32 {
            if let Some(c) = char::from_u32(ch as u32) {
                if s.palette_query.len() < 80 {
                    s.palette_query.push(c);
                    s.palette_sel = 0;
                }
            }
        }
        unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
        return;
    }
    if s.find_active {
        if ch == 13 {
            jump_to_find(s, 1);
        } else if ch == 8 {
            s.find_query.pop();
            s.find_idx = 0;
            s.find_matches = count_find(&s.tabs[s.active].lines, &s.find_query);
        } else if ch >= 32 {
            if let Some(c) = char::from_u32(ch as u32) {
                s.find_query.push(c);
                s.find_idx = 0;
                s.find_matches = count_find(&s.tabs[s.active].lines, &s.find_query);
            }
        }
        s.blink_on = true;
        unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
    } else if s.tabs[s.active].url == "lumen://ticket" && !s.url_focus {
        let fid = s.ticket.active_field;
        if ch == 9 {
            s.ticket.active_field = (fid + 1) % 4;
        } else if ch == 8 {
            let target = match fid {
                0 => Some(&mut s.ticket.title),
                1 => Some(&mut s.ticket.description),
                2 => Some(&mut s.ticket.from_email),
                3 => Some(&mut s.ticket.math_answer),
                _ => None,
            };
            if let Some(buf) = target {
                buf.pop();
            }
        } else if ch == 13 {
            if fid == 1 {
                if s.ticket.description.len() < 1200 {
                    s.ticket.description.push('\n');
                }
            } else if fid < 3 {
                s.ticket.active_field = fid + 1;
            } else {
                handle_ticket_click(s, hwnd, "ticket:submit");
            }
        } else if ch >= 32 {
            if let Some(c) = char::from_u32(ch as u32) {
                s.ticket.keystrokes = s.ticket.keystrokes.saturating_add(1);
                match fid {
                    0 if s.ticket.title.len() < 120 => s.ticket.title.push(c),
                    1 if s.ticket.description.len() < 1500 => s.ticket.description.push(c),
                    2 if s.ticket.from_email.len() < 120 => s.ticket.from_email.push(c),
                    3 if c.is_ascii_digit() && s.ticket.math_answer.len() < 6 => {
                        s.ticket.math_answer.push(c);
                    }
                    _ => {}
                }
            }
        }
        s.blink_on = true;
        unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
    } else if let Some(bi) = s.focused_form {
        if ch == 13 {
            if let Some(fb) = s.tabs[s.active]
                .form_boxes
                .iter()
                .find(|f| f.block_idx == bi)
            {
                let fid = fb.form_id;
                submit_form(s, fid);
            }
        } else if ch == 8 {
            if let Some(val) = s.tabs[s.active].form_values.get_mut(&bi) {
                val.pop();
            }
        } else if ch >= 32 {
            if let Some(c) = char::from_u32(ch as u32) {
                s.tabs[s.active]
                    .form_values
                    .entry(bi)
                    .or_default()
                    .push(c);
            }
        }
        s.blink_on = true;
        unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
    } else if s.url_focus {
        if ch == 13 {
            let chosen = s
                .omni_sel
                .and_then(|i| s.omni_suggestions.get(i))
                .map(|o| o.url.clone())
                .unwrap_or_else(|| s.tabs[s.active].url.clone());
            if !(chosen.trim().is_empty() && s.tabs[s.active].is_new_tab()) {
                navigate(s, &chosen, true);
            }
        } else {
            if s.url_selected_all {
                s.tabs[s.active].url.clear();
                s.caret_pos = 0;
                s.url_selected_all = false;
            }
            let u = &mut s.tabs[s.active].url;
            let cp = clamp_char_boundary(u, s.caret_pos);
            if ch == 8 {
                if cp > 0 {
                    let prev = u[..cp].char_indices().last().map(|(i, _)| i).unwrap_or(0);
                    u.replace_range(prev..cp, "");
                    s.caret_pos = prev;
                }
            } else if ch >= 32 {
                if let Some(c) = char::from_u32(ch as u32) {
                    u.insert(cp, c);
                    s.caret_pos = cp + c.len_utf8();
                }
            }
            s.omni_sel = None;
            s.ensure_history_loaded();
            build_omnibox(s);
            s.sync_webview();
        }
        s.blink_on = true;
        unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
    }
}

fn on_key_down(s: &mut State, hwnd: HWND, wparam: WPARAM) {
    let vk = wparam as u32;
    let ctrl = (unsafe { GetKeyState(0x11) } as u16 & 0x8000) != 0;
    let alt = (unsafe { GetKeyState(0x12) } as u16 & 0x8000) != 0;
    let shift = (unsafe { GetKeyState(0x10) } as u16 & 0x8000) != 0;

    if s.palette_open {
        if vk == 0x1B || (ctrl && shift && vk == 0x50) || (ctrl && !alt && vk == 0x20) {
            s.palette_open = false;
            s.sync_webview();
            unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
            return;
        }
        if ctrl && !alt && vk == 0x08 {
            let prev = prev_word_boundary(&s.palette_query, s.palette_query.len());
            s.palette_query.truncate(prev);
            s.palette_sel = 0;
            unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
            return;
        }
        if vk == 0x28 || vk == 0x26 {
            let n = palette_items(s).len();
            if n > 0 {
                s.palette_sel = if vk == 0x28 {
                    (s.palette_sel + 1) % n
                } else {
                    (s.palette_sel + n - 1) % n
                };
            }
            unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
            return;
        }
        if vk == 0x0D {
            let entries = palette_items(s);
            if let Some(ent) = entries.get(s.palette_sel) {
                let act = ent.action.clone();
                s.palette_open = false;
                navigate(s, &act, true);
            } else {
                s.palette_open = false;
                s.sync_webview();
            }
            unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
            return;
        }
        return;
    }

    if s.url_focus && ctrl && !alt && !shift {
        match vk {
            0x08 => {
                if s.url_selected_all {
                    s.tabs[s.active].url.clear();
                    s.caret_pos = 0;
                    s.url_selected_all = false;
                } else {
                    let u = &mut s.tabs[s.active].url;
                    let cp = clamp_char_boundary(u, s.caret_pos);
                    let prev = prev_word_boundary(u, cp);
                    if prev < cp {
                        u.replace_range(prev..cp, "");
                    }
                    s.caret_pos = prev;
                }
                s.omni_sel = None;
                build_omnibox(s);
                s.sync_webview();
                s.blink_on = true;
                unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
                return;
            }
            0x2E => {
                if s.url_selected_all {
                    s.tabs[s.active].url.clear();
                    s.caret_pos = 0;
                    s.url_selected_all = false;
                } else {
                    let u = &mut s.tabs[s.active].url;
                    let cp = clamp_char_boundary(u, s.caret_pos);
                    let next = next_word_boundary(u, cp);
                    if cp < next {
                        u.replace_range(cp..next, "");
                    }
                    s.caret_pos = cp.min(u.len());
                }
                s.omni_sel = None;
                build_omnibox(s);
                s.sync_webview();
                s.blink_on = true;
                unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
                return;
            }
            0x25 => {
                let u = &s.tabs[s.active].url;
                s.caret_pos = prev_word_boundary(u, s.caret_pos);
                s.url_selected_all = false;
                s.blink_on = true;
                unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
                return;
            }
            0x27 => {
                let u = &s.tabs[s.active].url;
                s.caret_pos = next_word_boundary(u, s.caret_pos);
                s.url_selected_all = false;
                s.blink_on = true;
                unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
                return;
            }
            0x0D => {
                let raw = s.tabs[s.active].url.trim().to_string();
                let target = if !raw.is_empty()
                    && !raw.contains("://")
                    && !raw.contains('.')
                    && !raw.contains(' ')
                    && !raw.starts_with("lumen:")
                    && !raw.starts_with("about:")
                {
                    format!("https://www.{raw}.com/")
                } else {
                    raw
                };
                if !target.is_empty() {
                    navigate(s, &target, true);
                    unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
                }
                return;
            }
            _ => {}
        }
    }

    if !s.url_focus && ctrl && !alt && vk == 0x08 {
        if s.find_active {
            let prev = prev_word_boundary(&s.find_query, s.find_query.len());
            s.find_query.truncate(prev);
            s.find_idx = 0;
            s.find_matches = count_find(&s.tabs[s.active].lines, &s.find_query);
            s.blink_on = true;
            unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
            return;
        }
        if let Some(bi) = s.focused_form {
            if let Some(val) = s.tabs[s.active].form_values.get_mut(&bi) {
                let prev = prev_word_boundary(val, val.len());
                val.truncate(prev);
                s.blink_on = true;
                unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
            }
            return;
        }
    }

    if s.url_focus && !ctrl && !alt {
        if vk == 0x28 && !s.omni_suggestions.is_empty() {
            let next = match s.omni_sel {
                None => 0,
                Some(i) => (i + 1) % s.omni_suggestions.len(),
            };
            s.omni_sel = Some(next);
            unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
            return;
        }
        if vk == 0x26 && !s.omni_suggestions.is_empty() {
            let n = s.omni_suggestions.len();
            let prev = match s.omni_sel {
                None | Some(0) => n - 1,
                Some(i) => i - 1,
            };
            s.omni_sel = Some(prev);
            unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
            return;
        }
        if vk == 0x2E {
            if s.url_selected_all {
                s.tabs[s.active].url.clear();
                s.caret_pos = 0;
                s.url_selected_all = false;
                s.omni_sel = None;
                build_omnibox(s);
                s.sync_webview();
                unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
                return;
            }
            let u = &mut s.tabs[s.active].url;
            let cp = clamp_char_boundary(u, s.caret_pos);
            if cp < u.len() {
                if let Some((_, c)) = u[cp..].char_indices().next() {
                    u.replace_range(cp..cp + c.len_utf8(), "");
                    s.caret_pos = cp;
                    s.ensure_history_loaded();
                    build_omnibox(s);
                    unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
                }
            }
            return;
        }
        let u = &s.tabs[s.active].url;
        let cp = clamp_char_boundary(u, s.caret_pos);
        let was_sel = s.url_selected_all;
        let next = match vk {
            0x25 => {
                if was_sel {
                    0
                } else {
                    u[..cp].char_indices().last().map(|(i, _)| i).unwrap_or(0)
                }
            }
            0x27 => {
                if was_sel {
                    u.len()
                } else {
                    match u[cp..].char_indices().next() {
                        Some((i, c)) => cp + i + c.len_utf8(),
                        None => cp,
                    }
                }
            }
            0x24 => 0,
            0x23 => u.len(),
            _ => cp,
        };
        if next != cp || (was_sel && matches!(vk, 0x25 | 0x27 | 0x24 | 0x23)) {
            s.caret_pos = next;
            s.url_selected_all = false;
            s.blink_on = true;
            unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
            return;
        }
    }

    if !s.url_focus
        && !s.find_active
        && s.focused_form.is_none()
        && s.tabs[s.active].engine == EngineMode::Lite
        && !ctrl
        && !alt
    {
        let view_h = (s.size.1 - s.top_h()).max(100);
        let step = match vk {
            0x28 => 48,
            0x26 => -48,
            0x22 | 0x20 => view_h - 60,
            0x21 => -(view_h - 60),
            0x24 => -999_999,
            0x23 => 999_999,
            _ => 0,
        };
        if step != 0 {
            let t = &mut s.tabs[s.active];
            let max_s = (t.content_height - view_h).max(0);
            t.scroll_target = (t.scroll_target + step).clamp(0, max_s);
            let _ = crate::ui::anim::AnimState::step_scroll(
                t.scroll_target,
                &mut t.scroll_f,
                &mut t.scroll,
                0.016,
            );
            ensure_high_fps(hwnd, s);
            unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
            return;
        }
    }

    if handle_shortcut(s, hwnd, vk, ctrl, shift, alt) {
        unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
    }
}

fn on_context_click(s: &mut State, hwnd: HWND, cm: ContextMenu, idx: usize) {
    let Some((_, act)) = cm.items.get(idx) else {
        return;
    };
    match *act {
        "tab_new_next" => new_tab(s),
        "tab_dup" => {
            if let ContextTarget::Tab(ti) = cm.target {
                if let Some(t) = s.tabs.get(ti) {
                    let u = if t.is_new_tab() {
                        "about:blank".to_string()
                    } else {
                        t.url.clone()
                    };
                    new_tab_with_url(s, &u, true);
                }
            }
        }
        "tab_reload" => {
            if let ContextTarget::Tab(ti) = cm.target {
                reload_tab(s, ti, false);
            }
        }
        "tab_pin" => {
            if let ContextTarget::Tab(ti) = cm.target {
                if let Some(t) = s.tabs.get_mut(ti) {
                    let next = !t.pinned;
                    t.pinned = next;
                    let tid = t.id;
                    let keep = t.keep_awake || next;
                    s.wv.set_keep_awake(tid, keep);
                    sync_tab_pill_anim(s);
                    push_toast(s, if next { "Tab pinned" } else { "Tab unpinned" }, false);
                }
            }
        }
        "tab_reading" => {
            if let ContextTarget::Tab(ti) = cm.target {
                if let Some(t) = s.tabs.get(ti) {
                    let u = if !t.final_url.is_empty() && t.final_url != "about:blank" {
                        t.final_url.clone()
                    } else {
                        t.url.clone()
                    };
                    if u.starts_with("http://") || u.starts_with("https://") {
                        let title = if t.title.trim().is_empty() {
                            host_of(&u)
                        } else {
                            t.title.clone()
                        };
                        store::add_reading_item(&title, &u);
                        push_toast(s, "Saved to Reading List", false);
                        refresh_internal_if_needed(s);
                    } else {
                        push_toast(s, "Only web pages can be added to Reading List", true);
                    }
                }
            }
        }
        "tab_close_right" => {
            if let ContextTarget::Tab(ti) = cm.target {
                let to_close: Vec<usize> = ((ti + 1)..s.tabs.len())
                    .filter(|&i| !s.tabs[i].pinned)
                    .rev()
                    .collect();
                let cnt = to_close.len();
                for i in to_close {
                    close_tab(s, i);
                }
                if cnt > 0 {
                    push_toast(s, format!("Closed {cnt} tab(s) to the right"), false);
                }
            }
        }
        "tab_keep_awake" => {
            if let ContextTarget::Tab(ti) = cm.target {
                if let Some(t) = s.tabs.get_mut(ti) {
                    let next = !t.keep_awake;
                    t.keep_awake = next;
                    let tid = t.id;
                    s.wv.set_keep_awake(tid, next || t.pinned);
                    t.status = if next {
                        "Tab kept awake".into()
                    } else {
                        "Keep awake disabled".into()
                    };
                }
            }
        }
        "tab_mute" => {
            if let ContextTarget::Tab(ti) = cm.target {
                if let Some(t) = s.tabs.get_mut(ti) {
                    let tid = t.id;
                    let muted = if t.engine == EngineMode::Pro {
                        s.wv.toggle_mute(tid).unwrap_or(!t.muted)
                    } else {
                        !t.muted
                    };
                    t.muted = muted;
                    t.status = if muted { "Tab muted".into() } else { "Audio unmuted".into() };
                    push_toast(s, if muted { "Tab muted" } else { "Tab unmuted" }, false);
                }
            }
        }
        "tab_close_others" => {
            if let ContextTarget::Tab(ti) = cm.target {
                if ti < s.tabs.len() {
                    let keep_id = s.tabs[ti].id;
                    let to_close: Vec<usize> = s
                        .tabs
                        .iter()
                        .enumerate()
                        .filter(|(_, t)| t.id != keep_id && !t.pinned)
                        .map(|(i, _)| i)
                        .rev()
                        .collect();
                    for i in to_close {
                        close_tab(s, i);
                    }
                }
            }
        }
        "reopen_tab" => reopen_closed_tab(s),
        "tab_close" => {
            if let ContextTarget::Tab(ti) = cm.target {
                close_tab(s, ti);
            }
        }
        "bm_open" => {
            if let ContextTarget::Bookmark(bi) = cm.target {
                if let Some(b) = s.bookmarks.get(bi).cloned() {
                    navigate(s, &b.url, true);
                }
            }
        }
        "bm_open_tab" => {
            if let ContextTarget::Bookmark(bi) = cm.target {
                if let Some(b) = s.bookmarks.get(bi).cloned() {
                    new_tab_with_url(s, &b.url, true);
                }
            }
        }
        "bm_copy" => {
            if let ContextTarget::Bookmark(bi) = cm.target {
                if let Some(b) = s.bookmarks.get(bi) {
                    clipboard::copy_text(hwnd, &b.url);
                    s.tabs[s.active].status = "bookmark link copied".into();
                }
            }
        }
        "bm_delete" => {
            if let ContextTarget::Bookmark(bi) = cm.target {
                if let Some(b) = s.bookmarks.get(bi).cloned() {
                    store::remove_bookmark(&b.url);
                    s.bookmarks = store::bookmarks();
                    refresh_internal_if_needed(s);
                }
            }
        }
        "bm_manage" => navigate(s, "lumen://bookmarks", true),
        "sd_open" => {
            if let ContextTarget::SpeedDial(si) = cm.target {
                if let Some((_, _, u, _)) = SPEED_DIAL.get(si) {
                    navigate(s, u, true);
                }
            }
        }
        "sd_open_tab" => {
            if let ContextTarget::SpeedDial(si) = cm.target {
                if let Some((_, _, u, _)) = SPEED_DIAL.get(si) {
                    new_tab_with_url(s, u, true);
                }
            }
        }
        "sd_copy" => {
            if let ContextTarget::SpeedDial(si) = cm.target {
                if let Some((_, _, u, _)) = SPEED_DIAL.get(si) {
                    clipboard::copy_text(hwnd, u);
                    s.tabs[s.active].status = "URL copied".into();
                }
            }
        }
        "addr_paste_go" => {
            if let Some(pasted) = clipboard::paste_text(hwnd) {
                let clean = pasted.replace(['\r', '\n'], " ");
                navigate(s, &clean, true);
            }
        }
        "addr_paste" => {
            if let Some(pasted) = clipboard::paste_text(hwnd) {
                let clean = pasted.replace(['\r', '\n'], " ");
                s.tabs[s.active].url = clean;
                s.url_focus = true;
                s.url_selected_all = false;
                s.caret_pos = s.tabs[s.active].url.len();
                build_omnibox(s);
            }
        }
        "addr_copy" => {
            let u = s.tabs[s.active].url.clone();
            clipboard::copy_text(hwnd, &u);
            s.tabs[s.active].status = "URL copied".into();
        }
        "addr_select_all" => {
            s.url_focus = true;
            s.url_selected_all = true;
            s.caret_pos = s.tabs[s.active].url.len();
        }
        "addr_search_settings" => {
            navigate(s, "lumen://settings", true);
        }
        "save_bm" => {
            let url = s.tabs[s.active].url.clone();
            let label = if s.tabs[s.active].title.is_empty() {
                host_of(&url)
            } else {
                s.tabs[s.active].title.clone()
            };
            store::add_bookmark(&label, &url);
            s.bookmarks = store::bookmarks();
            s.tabs[s.active].status = "bookmark saved".into();
        }
        "find" => {
            s.find_active = true;
            s.url_focus = false;
        }
        "open_tab" => {
            if let ContextTarget::Link(l) = cm.target {
                new_tab_with_url(s, &l, true);
            }
        }
        "copy_link" => {
            if let ContextTarget::Link(l) = cm.target {
                clipboard::copy_text(hwnd, &l);
                s.tabs[s.active].status = "link copied".into();
            }
        }
        "copy_sel" => {
            let txt = selected_text(s);
            clipboard::copy_text(hwnd, &txt);
            s.tabs[s.active].status = "selection copied".into();
        }
        "back" => go_history(s, -1),
        "forward" => go_history(s, 1),
        "reload" => {
            if s.tabs[s.active].engine == EngineMode::Pro {
                let tid = s.tabs[s.active].id;
                s.wv.reload(tid);
            } else {
                let u = s.tabs[s.active].url.clone();
                navigate_full(s, &u, false, false, None, None, true);
            }
        }
        "engine" => toggle_active_engine(s),
        "devtools" => open_devtools_for_active(s),
        "theme" => {
            handle_action(s, "action:toggle_theme");
        }
        _ => {}
    }
}

fn on_lbutton_down(s: &mut State, hwnd: HWND, lparam: LPARAM) -> LRESULT {
    let x = (lparam as i16) as i32;
    let y = ((lparam >> 16) as i16) as i32;
    s.last_click = (x, y);
    let w = s.size.0;
    let dpi = s.dpi;
    let th_px = tab_h_for(dpi, s.settings.compact_tabs);
    let bh_px = bar_h(dpi);
    let top = s.top_h();
    let mut clicked = false;

    if s.sec_prompt.is_some() {
        let hit = hit_test(s, x, y);
        if matches!(hit, HoverTarget::PromptBtn(0) | HoverTarget::PromptBtn(1)) {
            if let Some(p) = s.sec_prompt.take() {
                let act = if hit == HoverTarget::PromptBtn(0) {
                    p.deny_action
                } else {
                    p.allow_action
                };
                if !act.is_empty() {
                    navigate(s, &act, true);
                }
            }
            clicked = true;
        }
    }

    if !clicked && s.palette_open {
        let hit = hit_test(s, x, y);
        if let HoverTarget::PaletteItem(i) = hit {
            let entries = palette_items(s);
            if let Some(ent) = entries.get(i) {
                let act = ent.action.clone();
                s.palette_open = false;
                navigate(s, &act, true);
            } else {
                s.palette_open = false;
            }
        } else {
            s.palette_open = false;
        }
        clicked = true;
    }

    if !clicked && s.shield_popup_open {
        let hit = hit_test(s, x, y);
        match hit {
            HoverTarget::ShieldItem(0) => {
                s.shield_popup_open = false;
                handle_action(s, "action:toggle_site_shield");
            }
            HoverTarget::ShieldItem(1) => {
                handle_action(s, "action:toggle_strip_tracking");
            }
            HoverTarget::ShieldItem(2) => {
                handle_action(s, "action:toggle_homograph_guard");
            }
            HoverTarget::ShieldItem(3) => {
                s.shield_popup_open = false;
                navigate(s, "lumen://security", true);
            }
            HoverTarget::ShieldItem(4) => {
                s.shield_popup_open = false;
                handle_action(s, "action:clear_cookies");
            }
            _ => {
                s.shield_popup_open = false;
            }
        }
        clicked = true;
    }

    if !clicked {
        if let Some(cm) = s.context_menu.take() {
            let cm_w = sc(244, dpi);
            let row_h = sc(32, dpi);
            let mh = cm.items.len() as i32 * row_h + 12;
            if x >= cm.x && x < cm.x + cm_w && y >= cm.y && y < cm.y + mh {
                let idx = ((y - cm.y - 6) / row_h).max(0) as usize;
                on_context_click(s, hwnd, cm, idx);
                clicked = true;
            }
        }
    }

    if !clicked && s.ext_popup_open {
        let px = w - sc(320, dpi);
        let py = th_px + bh_px;
        let list_cnt = ext_popup_visible_count(s.ext_cache.len(), s.size.1, dpi);
        let rows = list_cnt + 2;
        let ph = sc(64, dpi) + rows as i32 * sc(32, dpi) + 12;
        if x >= px && x < w - 8 && y >= py && y < py + ph {
            if y >= py + sc(64, dpi) {
                let idx = ((y - py - sc(64, dpi)) / sc(32, dpi)) as usize;
                if idx == list_cnt {
                    s.ext_popup_open = false;
                    navigate(s, "lumen://extensions", true);
                } else if idx == list_cnt + 1 {
                    s.ext_popup_open = false;
                    navigate(s, "lumen://import", true);
                } else if let Some(entry) = s.ext_cache.get(idx).cloned() {
                    if x >= w - sc(46, dpi) {
                        store::remove_wv2_extension_dir(&entry.dir);
                        s.refresh_ext_cache();
                        s.wv.sync_profile_extensions();
                        refresh_internal_if_needed(s);
                    } else {
                        let prefer_opts = entry.has_options && x >= w - sc(74, dpi);
                        s.ext_popup_open = false;
                        s.sync_webview();
                        let u = s.tabs[s.active].url.clone();
                        let t = s.tabs[s.active].title.clone();
                        match s.wv.open_extension_ui(
                            &entry.dir,
                            prefer_opts,
                            (w - sc(168, dpi), py),
                            dpi,
                            (&u, &t),
                        ) {
                            Ok(msg) => {
                                s.ext_ui_opened += 1;
                                s.tabs[s.active].status = msg;
                            }
                            Err(_) => {
                                navigate(s, "lumen://extensions", true);
                            }
                        }
                    }
                }
            }
            clicked = true;
        } else {
            s.ext_popup_open = false;
        }
    }

    if !clicked && s.profile_open {
        let px = w - sc(284, dpi);
        let py = th_px + bh_px;
        let ph = sc(84, dpi) + PROFILE_ITEMS.len() as i32 * sc(32, dpi) + 12;
        if x >= px && x < w - 8 && y >= py && y < py + ph {
            if y >= py + sc(84, dpi) {
                let idx = ((y - py - sc(84, dpi)) / sc(32, dpi)) as usize;
                if let Some((_, _, target)) = PROFILE_ITEMS.get(idx) {
                    s.profile_open = false;
                    if *target == "cmd:devtools" {
                        open_devtools_for_active(s);
                    } else {
                        navigate(s, target, true);
                    }
                }
            }
            clicked = true;
        } else {
            s.profile_open = false;
        }
    }

    if !clicked && s.menu_open {
        let row_h = sc(32, dpi);
        let mh = MENU_ITEMS.len() as i32 * row_h + 16;
        if x >= w - sc(260, dpi) && x <= w - 8 && y >= th_px + bh_px && y < th_px + bh_px + mh {
            let idx = (y - th_px - bh_px - 8) / row_h;
            s.menu_open = false;
            execute_menu_item(s, idx, hwnd);
            clicked = true;
        } else {
            s.menu_open = false;
        }
    }

    if !clicked && s.find_active {
        let fx = w - sc(332, dpi);
        let fy = top + 8;
        if x >= fx && x < fx + sc(314, dpi) && y >= fy && y < fy + sc(36, dpi) {
            if x >= fx + sc(282, dpi) {
                s.find_active = false;
            } else if x >= fx + sc(256, dpi) {
                jump_to_find(s, 1);
            } else if x >= fx + sc(230, dpi) {
                jump_to_find(s, -1);
            }
            clicked = true;
        }
    }

    if !clicked && s.url_focus && !s.omni_suggestions.is_empty() {
        let (field_x, field_w) = field_rect(w, dpi);
        let oy = th_px + bh_px - 4;
        let row_h = sc(30, dpi);
        let oh = s.omni_suggestions.len() as i32 * row_h + 12;
        if x >= field_x && x < field_x + field_w && y >= oy && y < oy + oh {
            let idx = ((y - oy - 6) / row_h).max(0) as usize;
            if let Some(item) = s.omni_suggestions.get(idx).cloned() {
                navigate(s, &item.url, true);
                clicked = true;
            }
        }
    }

    if !clicked && y < th_px {
        if x < sc(42, dpi) {
            navigate(s, "about:blank", true);
            clicked = true;
        } else if x >= w - sc(46, dpi) {
            unsafe { DestroyWindow(hwnd) };
            return 0;
        } else if x >= w - sc(92, dpi) {
            unsafe {
                let cmd = if IsZoomed(hwnd) != 0 { 9 } else { 3 };
                ShowWindow(hwnd, cmd);
            }
            clicked = true;
        } else if x >= w - sc(138, dpi) {
            unsafe { ShowWindow(hwnd, 6) };
            clicked = true;
        } else {
            for i in 0..s.tabs.len() {
                let (tx, tw) = tab_span(&s.tabs, i, w, dpi);
                if x >= tx && x < tx + tw {
                    let is_pinned = s.tabs[i].pinned;
                    let show_mute = !is_pinned && (s.tabs[i].playing_audio || s.tabs[i].muted);
                    if !is_pinned && x >= tx + tw - sc(26, dpi) {
                        close_tab(s, i);
                    } else if show_mute
                        && x >= tx + tw - sc(48, dpi)
                        && x < tx + tw - sc(26, dpi)
                    {
                        let tid = s.tabs[i].id;
                        let muted = if s.tabs[i].engine == EngineMode::Pro {
                            s.wv.toggle_mute(tid).unwrap_or(!s.tabs[i].muted)
                        } else {
                            !s.tabs[i].muted
                        };
                        s.tabs[i].muted = muted;
                        push_toast(s, if muted { "Tab muted" } else { "Tab unmuted" }, false);
                    } else {
                        s.active = i;
                        if s.tabs[i].is_new_tab() && s.tabs[i].url.is_empty() {
                            s.url_focus = true;
                            s.url_selected_all = false;
                            s.caret_pos = 0;
                            s.blink_on = true;
                            build_omnibox(s);
                            s.focus_host_window();
                        } else {
                            s.url_focus = false;
                            if s.tabs[i].engine == EngineMode::Lite {
                                s.focus_host_window();
                            }
                        }
                        s.focused_form = None;
                        sync_tab_pill_anim(s);
                    }
                    clicked = true;
                    break;
                }
            }
            if !clicked && !s.tabs.is_empty() {
                let (lx, lw) = tab_span(&s.tabs, s.tabs.len() - 1, w, dpi);
                let nx = lx + lw;
                if x >= nx && x < nx + th_px {
                    new_tab(s);
                    clicked = true;
                }
            }
        }
    }

    if !clicked && y < th_px + bh_px {
        let cy = th_px;
        let icons = [sc(10, dpi), sc(42, dpi), sc(74, dpi), sc(106, dpi)];
        let bw_nav = sc(28, dpi);
        if x >= icons[0] && x < icons[0] + bw_nav && y >= cy + sc(8, dpi) {
            go_history(s, -1);
            clicked = true;
        } else if x >= icons[1] && x < icons[1] + bw_nav && y >= cy + sc(8, dpi) {
            go_history(s, 1);
            clicked = true;
        } else if x >= icons[2] && x < icons[2] + bw_nav && y >= cy + sc(8, dpi) {
            if s.tabs[s.active].engine == EngineMode::Pro {
                let tid = s.tabs[s.active].id;
                s.wv.reload(tid);
            } else {
                let u = s.tabs[s.active].url.clone();
                navigate_full(s, &u, false, false, None, None, true);
            }
            clicked = true;
        } else if x >= icons[3] && x < icons[3] + bw_nav && y >= cy + sc(8, dpi) {
            navigate(s, "about:blank", true);
            clicked = true;
        }

        let (field_x, field_w) = field_rect(w, dpi);
        if !clicked && hit_test(s, x, y) == HoverTarget::Button(23) {
            handle_action(s, "action:open_shield");
            clicked = true;
        }
        if !clicked && x >= field_x + field_w - sc(32, dpi) && x < field_x + field_w - sc(4, dpi)
        {
            let url = s.tabs[s.active].url.clone();
            if s.bookmarks.iter().any(|b| b.url == url) {
                store::remove_bookmark(&url);
                s.bookmarks = store::bookmarks();
                s.tabs[s.active].status = "bookmark removed".into();
            } else {
                let label = if s.tabs[s.active].title.is_empty() {
                    host_of(&url)
                } else {
                    s.tabs[s.active].title.clone()
                };
                store::add_bookmark(&label, &url);
                s.bookmarks = store::bookmarks();
                s.tabs[s.active].status.push_str(" · bookmark saved");
            }
            clicked = true;
        }
        if !clicked
            && s.tabs[s.active].url.starts_with("http")
            && x >= field_x + field_w - sc(100, dpi)
            && x < field_x + field_w - sc(34, dpi)
        {
            toggle_active_engine(s);
            clicked = true;
        }
        if !clicked
            && extstore::detect_store_target(&s.tabs[s.active].url).is_some()
            && x >= field_x + field_w - sc(196, dpi)
            && x < field_x + field_w - sc(104, dpi)
        {
            if let Some((kind, id)) = extstore::detect_store_target(&s.tabs[s.active].url) {
                spawn_store_install(s, kind, id);
            }
            clicked = true;
        }
        if !clicked && x >= field_x && x < field_x + field_w {
            let was_focused = s.url_focus;
            s.url_focus = true;
            s.url_selected_all = !was_focused && !s.tabs[s.active].url.is_empty();
            s.focused_form = None;
            s.caret_pos = s.tabs[s.active].url.len();
            s.blink_on = true;
            s.ensure_history_loaded();
            build_omnibox(s);
            s.focus_host_window();
            clicked = true;
        }

        if !clicked && x >= w - sc(218, dpi) && x < w - sc(190, dpi) {
            handle_action(s, "action:toggle_keep_awake");
            clicked = true;
        } else if !clicked && x >= w - sc(184, dpi) && x < w - sc(154, dpi) {
            let next = !s.ext_popup_open;
            s.close_overlays();
            s.ext_popup_open = next;
            if next {
                s.anim.on_popup_open();
            }
            clicked = true;
        } else if !clicked && x >= w - sc(150, dpi) && x < w - sc(122, dpi) {
            handle_action(s, "action:toggle_theme");
            clicked = true;
        } else if !clicked && x >= w - sc(118, dpi) && x < w - sc(90, dpi) {
            let next = !s.menu_open;
            s.close_overlays();
            s.menu_open = next;
            if next {
                s.anim.on_popup_open();
            }
            clicked = true;
        } else if !clicked && x >= w - sc(84, dpi) && x < w - sc(6, dpi) {
            let next = !s.profile_open;
            s.close_overlays();
            s.profile_open = next;
            if next {
                s.anim.on_popup_open();
                s.wv.check_google_session();
            }
            clicked = true;
        }
    }

    if !clicked && s.bm_overflow_open {
        let vis_cnt = visible_bookmarks_count(&s.bookmarks, w, dpi);
        let extra = s.bookmarks.len().saturating_sub(vis_cnt).min(14);
        let row_h = sc(30, dpi);
        let px = (w - sc(380, dpi)).clamp(8, w - sc(260, dpi));
        let py = top;
        let ph = (extra + 1) as i32 * row_h + 12;
        if x >= px && x < px + sc(250, dpi) && y >= py && y < py + ph {
            let idx = ((y - py - 6) / row_h).max(0) as usize;
            s.bm_overflow_open = false;
            if idx == extra {
                navigate(s, "lumen://bookmarks", true);
            } else if let Some(b) = s.bookmarks.get(vis_cnt + idx) {
                let u = b.url.clone();
                navigate(s, &u, true);
            }
            clicked = true;
        } else {
            s.bm_overflow_open = false;
        }
    }

    if !clicked && y < top {
        let mut bx = PAD;
        let mut chosen: Option<String> = None;
        let right_reserve = sc(408, dpi);
        for b in &s.bookmarks {
            let tw = sc((b.label.chars().count() as i32 * 7 + 34).min(172), dpi);
            if bx + tw > w - right_reserve {
                break;
            }
            if x >= bx && x < bx + tw {
                chosen = Some(b.url.clone());
                break;
            }
            bx += tw + 6;
        }
        if chosen.is_none()
            && visible_bookmarks_count(&s.bookmarks, w, dpi) < s.bookmarks.len()
            && x >= w - sc(402, dpi)
            && x < w - sc(370, dpi)
        {
            let next = !s.bm_overflow_open;
            s.close_overlays();
            s.bm_overflow_open = next;
            if next {
                s.anim.on_popup_open();
            }
            s.sync_webview();
            clicked = true;
        }
        if chosen.is_none() && x >= w - sc(364, dpi) && x < w - sc(274, dpi) {
            chosen = Some("action:trim_mem".into());
        } else if chosen.is_none() && x >= w - sc(268, dpi) && x < w - sc(190, dpi) {
            chosen = Some("lumen://import".into());
        } else if chosen.is_none() && x >= w - sc(184, dpi) && x < w - sc(86, dpi) {
            chosen = Some("lumen://extensions".into());
        } else if chosen.is_none() && x >= w - sc(80, dpi) && x < w - sc(8, dpi) {
            chosen = Some("lumen://settings".into());
        }
        if let Some(url) = chosen {
            navigate(s, &url, true);
            clicked = true;
        }
    }

    if !clicked && y >= top && s.tabs[s.active].engine == EngineMode::Lite {
        if x >= w - SCROLLBAR_W - 2 {
            s.dragging_scroll = true;
            s.scroll_drag_offset = 24;
            let t = &mut s.tabs[s.active];
            let view_h = (s.size.1 - top).max(100);
            let max_scroll = (t.content_height - view_h).max(0);
            if max_scroll > 0 {
                let frac = ((y - top) as f32 / view_h as f32).clamp(0.0, 1.0);
                t.set_scroll_immediate((frac * max_scroll as f32) as i32);
            }
            clicked = true;
        }

        if !clicked && s.tabs[s.active].url == "lumen://welcome" {
            let mut cmd_hit = None;
            for r in &s.onboard_regions {
                if x >= r.0 && x < r.2 && y >= r.1 && y < r.3 {
                    cmd_hit = Some(r.4.clone());
                }
            }
            if let Some(cmd) = cmd_hit {
                handle_onboard_click(s, &cmd);
                clicked = true;
            }
        }

        if !clicked && s.tabs[s.active].url == "lumen://ticket" {
            let mut cmd_hit = None;
            for r in &s.ticket_regions {
                if x >= r.0 && x < r.2 && y >= r.1 && y < r.3 {
                    cmd_hit = Some(r.4.clone());
                }
            }
            if let Some(cmd) = cmd_hit {
                handle_ticket_click(s, hwnd, &cmd);
                clicked = true;
            }
        }

        if !clicked && s.tabs[s.active].is_new_tab() {
            if let Some((sx1, sy1, sx2, sy2)) = s.newtab_search_rect {
                if x >= sx1 && x < sx2 && y >= sy1 && y < sy2 {
                    s.tabs[s.active].final_url = "about:blank".into();
                    s.tabs[s.active].url.clear();
                    s.url_focus = true;
                    s.url_selected_all = false;
                    s.caret_pos = 0;
                    s.blink_on = true;
                    build_omnibox(s);
                    s.focus_host_window();
                    clicked = true;
                }
            }
            if !clicked {
                let mut chosen = None;
                for r in &s.speed_dial_rects {
                    if x >= r.0 && x < r.2 && y >= r.1 && y < r.3 {
                        chosen = Some(r.4.clone());
                        break;
                    }
                }
                if chosen.is_none() {
                    for r in &s.newtab_pill_rects {
                        if x >= r.0 && x < r.2 && y >= r.1 && y < r.3 {
                            chosen = Some(r.4.clone());
                            break;
                        }
                    }
                }
                if let Some(u) = chosen {
                    navigate(s, &u, true);
                    clicked = true;
                }
            }
        }

        if !clicked && !s.tabs[s.active].doc.results.is_empty() {
            let scroll = s.tabs[s.active].scroll;
            let yv = top + 26 - scroll;
            if y >= yv && y < yv + 24 {
                let mut cur = search_left_x(w, dpi);
                for (i, label) in VERTICALS.iter().enumerate() {
                    let vw = vertical_w(label);
                    if x >= cur && x < cur + vw {
                        s.vertical = i;
                        clicked = true;
                        break;
                    }
                    cur += vw;
                }
            }
        }

        if !clicked {
            let mut chosen: Option<String> = None;
            for r in &s.hit_regions {
                if x >= r.0 && x < r.2 && y >= r.1 && y < r.3 {
                    chosen = Some(r.4.clone());
                    break;
                }
            }
            if let Some(url) = chosen {
                let from_internal = s.tabs[s.active].url.starts_with("lumen://")
                    || s.tabs[s.active].is_new_tab();
                if from_internal {
                    navigate(s, &url, true);
                } else {
                    super::nav::navigate_from_web(s, &url, true);
                }
                clicked = true;
            }
        }

        if !clicked {
            s.url_focus = false;
            let t = &s.tabs[s.active];
            let py = y - top - PAGE_TOP_PAD + t.scroll;
            let mut form_hit = None;
            for fb in &t.form_boxes {
                if x >= fb.x && x < fb.x + fb.w && py >= fb.y && py < fb.y + fb.h {
                    form_hit = Some((fb.block_idx, fb.form_id, fb.kind));
                    break;
                }
            }
            if let Some((bi, fid, kind)) = form_hit {
                if kind == ControlKind::Submit {
                    submit_form(s, fid);
                } else {
                    s.focused_form = Some(bi);
                    s.blink_on = true;
                }
                clicked = true;
            }

            if !clicked {
                if let HoverTarget::Link(u) = hit_test(s, x, y) {
                    let from_internal = s.tabs[s.active].url.starts_with("lumen://")
                        || s.tabs[s.active].is_new_tab();
                    if from_internal {
                        navigate(s, &u, true);
                    } else {
                        super::nav::navigate_from_web(s, &u, true);
                    }
                    clicked = true;
                }
            }

            if !clicked {
                s.focused_form = None;
                let t = &s.tabs[s.active];
                if let Some((idx, _)) = t
                    .lines
                    .iter()
                    .enumerate()
                    .find(|(_, l)| py >= l.y && py < l.y + l.h)
                {
                    s.selecting = true;
                    s.sel_start_line = Some(idx);
                    s.sel_end_line = Some(idx);
                } else {
                    s.sel_start_line = None;
                    s.sel_end_line = None;
                }
            }
        }
    }

    if s.any_floating_popup() || s.toast_active() {
        ensure_high_fps(hwnd, s);
    }
    s.sync_webview();
    unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
    0
}

fn drain_async_channels(s: &mut State, hwnd: HWND) -> bool {
    let mut need_repaint = false;

    while let Ok(ev) = s.wv_rx.try_recv() {
        on_wv_event(s, hwnd, ev);
        need_repaint = true;
    }

    while let Ok(res) = s.rx.try_recv() {
        if let Some(idx) = s.tab_idx_by_id(res.tab_id) {
            if s.tabs[idx].nav_gen == res.nav_gen {
                match res.result {
                    Ok(resp) => apply_page_response(s, res.tab_id, res.nav_gen, resp),
                    Err(e) => {
                        let t = &mut s.tabs[idx];
                        t.loading = false;
                        t.status = format!("error: {e}");
                    }
                }
                s.write_metrics();
                need_repaint = true;
            }
        }
    }

    let bg_argb = to_argb(s.theme.main_bg);
    while let Ok(im) = s.img_rx.try_recv() {
        if let Some(idx) = s.tab_idx_by_id(im.tab_id) {
            if s.tabs[idx].nav_gen == im.nav_gen {
                if let Some(dec) = image::decode_to_bitmap(&im.bytes, 660, 420, bg_argb) {
                    let t = &mut s.tabs[idx];
                    t.images.insert(im.src, dec);
                    t.layout_done = false;
                    need_repaint = true;
                }
            }
        }
    }

    while let Ok(fm) = s.fav_rx.try_recv() {
        s.fav_pending.remove(&fm.host);
        let sz = sc(20, s.dpi).clamp(16, 32);
        if let Some(dec) = image::decode_to_bitmap(&fm.bytes, sz, sz, bg_argb) {
            s.insert_favicon_lru(fm.host, dec);
            need_repaint = true;
        }
    }

    while let Ok(list) = s.browser_rx.try_recv() {
        s.import_browsers_count = list.len();
        s.detected_browsers = list;
        if s.tabs[s.active].is_new_tab() || s.tabs[s.active].url == "lumen://welcome" {
            need_repaint = true;
        }
        refresh_internal_if_needed(s);
    }

    while let Ok((ws, priv_u, procs)) = s.mem_rx.try_recv() {
        if !s.wv.is_booted() {
            s.ram_ws_mb = ws;
            s.ram_priv_mb = priv_u;
            s.ram_procs = procs;
            need_repaint = true;
        }
    }

    while let Ok(list) = s.history_rx.try_recv() {
        if !s.history_loaded {
            s.history_cache = list;
            s.history_loaded = true;
            if s.url_focus {
                build_omnibox(s);
                need_repaint = true;
            }
        }
    }

    while let Ok(()) = s.warmup_done_rx.try_recv() {
        if s.tabs.iter().all(|t| t.engine == EngineMode::Lite) && !s.wv.is_booted() {
            // Refresh honest post-warmup metrics without forcing aggressive WS trim on interactive Lite UI.
            let (ws, priv_u, procs) = memopt::tree_memory_mb();
            s.ram_ws_mb = ws;
            s.ram_priv_mb = priv_u;
            s.ram_procs = procs;
            need_repaint = true;
        }
    }

    while let Ok(ej) = s.ext_rx.try_recv() {
        match ej {
            ExtJobResult::Installed { name, dir } => {
                let res = s.wv.install_extension_now(&dir);
                s.refresh_ext_cache();
                s.store_installed += 1;
                s.ext_store_status = match res {
                    Ok(()) if s.wv.is_booted() && !s.wv.extensions_enabled_in_env() => {
                        push_toast(
                            s,
                            "Extension installed — restart Lumen to activate in Pro engine",
                            false,
                        );
                        format!(
                            "Installed ({name}) — restart Lumen to activate in Pro engine"
                        )
                    }
                    Ok(()) => format!("Installed and registered: {name}"),
                    Err(e) => format!("Installed ({name}), load note: {e}"),
                };
                s.tabs[s.active].status = s.ext_store_status.clone();
                refresh_internal_if_needed(s);
                need_repaint = true;
            }
            ExtJobResult::SearchHits { query, hits } => {
                s.store_query = query;
                let cnt = hits.len();
                s.store_hits = hits;
                s.ext_store_status = format!("{cnt} Firefox Add-ons results found.");
                s.tabs[s.active].status = s.ext_store_status.clone();
                refresh_internal_if_needed(s);
                need_repaint = true;
            }
            ExtJobResult::Error(e) => {
                s.ext_store_status = format!("error: store: {e}");
                s.tabs[s.active].status = s.ext_store_status.clone();
                refresh_internal_if_needed(s);
                need_repaint = true;
            }
        }
    }
    need_repaint
}

fn on_timer(s: &mut State, hwnd: HWND) {
    let mut need_repaint = drain_async_channels(s, hwnd);

    if s.toast_until.is_some() && !s.toast_active() {
        s.toast_until = None;
        s.toast_msg.clear();
        need_repaint = true;
    }

    if !s.is_minimized {
        if let (Some(u), Some(since)) = (&s.hover_url, s.hover_since) {
            if since.elapsed() >= Duration::from_millis(80)
                && (u.starts_with("http://") || u.starts_with("https://"))
                && !s.prefetched.contains(u)
            {
                let clone = u.clone();
                s.prefetched.insert(clone.clone());
                if s.prefetched.len() > 64 {
                    s.prefetched.clear();
                }
                if !crate::adblock::needs_pro_engine(u, s.settings.engine_policy) {
                    net::prefetch(clone);
                } else {
                    net::preconnect(&clone);
                }
            }
        }
    }

    if super::state::JOB_LIMIT_HIT.swap(false, std::sync::atomic::Ordering::AcqRel) {
        s.wv.suspend_background_tabs(true);
        for did in s.wv.discard_idle_tabs() {
            if let Some(idx) = s.tab_idx_by_id(did) {
                if !s.tabs[idx].pinned {
                    s.tabs[idx].discarded = true;
                }
            }
        }
        let roles = s.wv.pro_process_pids();
        let has_ka = s.tabs.iter().any(|t| t.keep_awake || t.pinned);
        let _ = memopt::compress_on_pressure(has_ka, roles.as_deref());
        push_toast(s, "Memory guardrail: idle tabs hibernated", false);
        need_repaint = true;
    }

    if s.wv.is_booted() {
        if s.settings.sleep_tabs_enabled && s.last_sleep_check.elapsed() >= Duration::from_secs(5)
        {
            s.last_sleep_check = Instant::now();
            s.wv.suspend_background_tabs(false);
            for did in s.wv.discard_idle_tabs() {
                if let Some(idx) = s.tab_idx_by_id(did) {
                    if !s.tabs[idx].pinned {
                        s.tabs[idx].discarded = true;
                    }
                }
            }
        }
        if s.last_ram_poll.elapsed() >= Duration::from_secs(2) {
            s.last_ram_poll = Instant::now();
            let old_ws = s.ram_ws_mb.round() as i64;
            let sys_mem = memopt::system_memory_info();
            let pressure = sys_mem.avail_phys_mb < 1024.0 || sys_mem.load_pct >= 80;
            if sys_mem.avail_phys_mb < 600.0 || sys_mem.load_pct >= 88 {
                s.wv.suspend_background_tabs(true);
                for did in s.wv.discard_idle_tabs() {
                    if let Some(idx) = s.tab_idx_by_id(did) {
                        if !s.tabs[idx].pinned {
                            s.tabs[idx].discarded = true;
                        }
                    }
                }
            }
            let roles = s.wv.pro_process_pids();
            let (ws, priv_u, procs) = memopt::tree_memory_with_roles(roles.as_deref());
            s.wv.refresh_pro_process_infos();
            s.ram_ws_mb = ws;
            s.ram_priv_mb = priv_u;
            s.ram_procs = procs;
            let in_relief = s.oom_guard.in_relief(Instant::now());
            let any_loading = s.tabs.iter().any(|t| t.loading);
            let settled_2s = s
                .last_nav_done
                .is_some_and(|t| t.elapsed() >= Duration::from_secs(2));
            let first_settle = settled_2s
                && s.last_nav_done.is_some_and(|n| s.last_rt_trim < n);
            // Compact cold pages & free dead V8 garbage cleanly once settled (never mid-load!),
            // then every 12s if Task Manager PrivWS > 110 MB, or immediately under OS pressure.
            let should_trim = pressure
                || (s.settings.realtime_compress
                    && !any_loading
                    && ws > 110.0
                    && (first_settle
                        || (settled_2s
                            && s.last_rt_trim.elapsed() >= Duration::from_secs(12))));
            if should_trim {
                s.last_rt_trim = Instant::now();
                let need_cdp = (pressure
                    && !in_relief
                    && s.last_cdp_purge.elapsed() >= Duration::from_secs(15))
                    || (!in_relief
                        && ws > 140.0
                        && (first_settle
                            || s.last_cdp_purge.elapsed() >= Duration::from_secs(20)));
                if need_cdp {
                    s.cdp_purges += s.wv.cdp_purge_memory(false, true) as u64;
                    s.last_cdp_purge = Instant::now();
                }
                let (_, eco) = s.wv.apply_realtime_compression(in_relief);
                s.eco_procs = eco;
                s.rt_trims += 1;
            }
            if (s.ram_ws_mb.round() as i64) != old_ws {
                need_repaint = true;
            }
        }
    }

    if s.deferred_warmup.is_some() && s.started.elapsed() >= Duration::from_millis(2500) {
        s.spawn_deferred_warmup();
    }

    s.wv.poll_staged_extensions();
    if !s.is_minimized && step_animations(hwnd, s) {
        need_repaint = true;
    }

    s.ticks += 1;
    let mut caret_only_dirty = false;
    if !s.is_minimized {
        let want_on = s.started.elapsed().as_millis() / 500 % 2 == 0;
        let ticket_focused = s.tabs[s.active].url == "lumen://ticket";
        if (s.url_focus || s.find_active || s.focused_form.is_some() || ticket_focused)
            && want_on != s.blink_on
        {
            s.blink_on = want_on;
            s.blinks += 1;
            if !need_repaint
                && s.url_focus
                && !s.find_active
                && s.focused_form.is_none()
                && !ticket_focused
                && !s.palette_open
            {
                caret_only_dirty = true;
            } else {
                need_repaint = true;
            }
        }

        if need_repaint {
            unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
        } else if caret_only_dirty {
            let (fx, fw) = field_rect(s.size.0, s.dpi);
            let th = tab_h_for(s.dpi, s.settings.compact_tabs);
            let bh = bar_h(s.dpi);
            let rc = RECT {
                left: fx,
                top: th + 2,
                right: fx + fw,
                bottom: th + bh - 2,
            };
            unsafe { InvalidateRect(hwnd, &rc, 0) };
        }
    }

    if let Some(secs) = s.auto_exit {
        if s.started.elapsed() >= Duration::from_secs(secs) {
            s.write_metrics();
            unsafe { DestroyWindow(hwnd) };
            return;
        }
    }
    if s.metrics.is_some() && s.last_metric.elapsed() >= Duration::from_secs(1) {
        s.write_metrics();
        s.last_metric = Instant::now();
    }
}

fn on_wv_event(s: &mut State, hwnd: HWND, ev: WvEvent) {
    match ev {
        WvEvent::EnvReady(res) => {
            if let Some(err) = s.wv.on_env_ready(res) {
                s.tabs[s.active].status = format!("error: Pro engine: {err}");
            }
        }
        WvEvent::StandbyReady(res) => {
            s.wv.on_standby_ready(res);
        }
        WvEvent::ControllerReady { tab_id, url, result } => {
            if let Some(err) = s.wv.on_controller_ready(tab_id, url, result) {
                if let Some(idx) = s.tab_idx_by_id(tab_id) {
                    s.tabs[idx].status = format!("error: Pro: {err}");
                    s.tabs[idx].loading = false;
                }
            } else {
                s.sync_webview();
            }
        }
        WvEvent::UrlChanged { tab_id, url } => {
            if let Some(idx) = s.tab_idx_by_id(tab_id) {
                s.tabs[idx].url = url.clone();
                s.tabs[idx].final_url = url.clone();
                if idx == s.active && !s.url_focus {
                    s.caret_pos = url.len();
                }
                s.record_history_for_tab(idx, &url);
                s.sync_tab_security(idx);
                if !s.private_mode
                    && !s.tabs[idx].private
                    && (url.contains("myaccount.google.com")
                        || url.contains("mail.google.com/mail"))
                    && s.settings.google_account.is_empty()
                {
                    s.settings.google_account = "Google Account".into();
                    store::save_settings(&s.settings);
                }
            }
        }
        WvEvent::TitleChanged { tab_id, title } => {
            if let Some(idx) = s.tab_idx_by_id(tab_id) {
                s.tabs[idx].title = title;
            }
        }
        WvEvent::Loading { tab_id, loading } => {
            if let Some(idx) = s.tab_idx_by_id(tab_id) {
                let t = &mut s.tabs[idx];
                let was_loading = t.loading;
                t.loading = loading;
                if loading {
                    if !was_loading {
                        t.load_started = Instant::now();
                    }
                    t.status = "Pro loading…".into();
                } else {
                    s.wv.mark_nav_done();
                    s.last_nav_done = Some(Instant::now());
                    let t = &mut s.tabs[idx];
                    t.last_fetch_ms = t.load_started.elapsed().as_millis() as u64;
                    t.status = format!(
                        "Pro ready ({} ms · {} ads blocked)",
                        t.last_fetch_ms,
                        s.wv.adblock_count()
                    );
                    // Flush completion metrics immediately; do not thrash active tab WS on load.
                    s.write_metrics();
                    if !s.wv.loaded_extensions.is_empty() {
                        s.wv.execute_script(
                            tab_id,
                            "ext_check",
                            "document.documentElement.getAttribute('data-lumen-mv3') || ''",
                        );
                    }
                    s.wv.refresh_pro_process_infos();
                    s.spawn_deferred_warmup();
                    if !s.pending_extra_tabs.is_empty() {
                        let extras = std::mem::take(&mut s.pending_extra_tabs);
                        for u in extras {
                            open_background_pro_tab(s, &u);
                        }
                        s.sync_webview();
                    } else if std::env::var("LUMEN_STANDBY_CONTROLLER").as_deref() == Ok("1")
                        && memopt::system_memory_info().avail_phys_mb >= 1536.0
                    {
                        s.wv.ensure_standby_controller();
                    }
                }
            }
        }
        WvEvent::ExternalUri {
            tab_id,
            uri,
            origin,
            user_initiated: _,
        } => {
            s.blocked += 1;
            let scheme = uri.split(':').next().unwrap_or("external");
            if let Some(idx) = s.tab_idx_by_id(tab_id) {
                s.tabs[idx].status = format!("BLOCKED: external scheme {scheme}: from {origin}");
            }
            s.sec_prompt = Some(crate::ui::popups::SecPrompt {
                kind: "external_uri",
                title: format!("Blocked external app link ({scheme}:)"),
                detail: format!("{origin} tried to open {uri}"),
                allow_label: "Dismiss",
                deny_label: "Keep Blocked",
                allow_action: "action:dismiss_prompt".into(),
                deny_action: "action:dismiss_prompt".into(),
                is_danger: true,
            });
            s.sync_webview();
            push_toast(s, format!("Blocked external link ({scheme}:)"), true);
        }
        WvEvent::TlsError {
            tab_id,
            uri,
            status,
        } => {
            s.blocked += 1;
            if let Some(idx) = s.tab_idx_by_id(tab_id) {
                let t = &mut s.tabs[idx];
                t.loading = false;
                t.security_warning = Some(format!("Invalid TLS certificate (code {status}): {uri}"));
                t.status = format!("BLOCKED: unsafe TLS certificate ({status})");
            }
            s.sec_prompt = Some(crate::ui::popups::SecPrompt {
                kind: "tls_error",
                title: "Connection is not private (TLS blocked)".into(),
                detail: format!("Certificate verification failed ({status}) for {uri}"),
                allow_label: "Home",
                deny_label: "Go Back",
                allow_action: "action:warning_home".into(),
                deny_action: "action:warning_back".into(),
                is_danger: true,
            });
            s.sync_webview();
            push_toast(s, "Blocked invalid TLS certificate", true);
        }
        WvEvent::PermissionBlocked {
            tab_id,
            origin,
            kind,
        } => {
            s.blocked += 1;
            if let Some(idx) = s.tab_idx_by_id(tab_id) {
                s.tabs[idx].status = format!("Blocked {kind} permission on {origin}");
            }
            push_toast(s, format!("Blocked {kind} request ({origin})"), false);
        }
        WvEvent::DownloadBlocked {
            tab_id,
            uri: _,
            filename,
            reason,
        } => {
            s.blocked += 1;
            if let Some(idx) = s.tab_idx_by_id(tab_id) {
                s.tabs[idx].status = format!("BLOCKED download {filename}: {reason}");
            }
            s.sec_prompt = Some(crate::ui::popups::SecPrompt {
                kind: "download",
                title: format!("Blocked risky download: {filename}"),
                detail: reason,
                allow_label: "Downloads",
                deny_label: "Keep Blocked",
                allow_action: "action:open_downloads".into(),
                deny_action: "action:dismiss_prompt".into(),
                is_danger: true,
            });
            s.sync_webview();
            push_toast(s, format!("Blocked download: {filename}"), true);
        }
        WvEvent::FullscreenChanged {
            tab_id,
            origin,
            active,
        } => {
            if s.tab_idx_by_id(tab_id) == Some(s.active) {
                s.fullscreen_origin = if active { Some(origin) } else { None };
            }
        }
        WvEvent::ScriptDialogBlocked {
            tab_id,
            uri,
            message: _,
        } => {
            s.blocked += 1;
            if let Some(idx) = s.tab_idx_by_id(tab_id) {
                s.tabs[idx].status = format!("Blocked dialog loop on {uri}");
            }
            push_toast(s, "Blocked repeated script dialog", true);
        }
        WvEvent::BasicAuthBlocked { tab_id, uri } => {
            s.blocked += 1;
            if let Some(idx) = s.tab_idx_by_id(tab_id) {
                s.tabs[idx].status = format!("Blocked HTTP auth prompt on {uri}");
            }
            push_toast(s, "Blocked HTTP auth prompt", true);
        }
        WvEvent::ScreenCaptureBlocked { tab_id, origin } => {
            s.blocked += 1;
            if let Some(idx) = s.tab_idx_by_id(tab_id) {
                s.tabs[idx].status = format!("Blocked screen capture on {origin}");
            }
            push_toast(s, format!("Blocked screen capture ({origin})"), true);
        }
        WvEvent::PopupBlocked {
            tab_id,
            uri: _,
            reason,
        } => {
            s.blocked += 1;
            if let Some(idx) = s.tab_idx_by_id(tab_id) {
                s.tabs[idx].status = format!("Blocked popup: {reason}");
            }
            push_toast(s, format!("Blocked popup ({reason})"), false);
        }
        WvEvent::NewTabFrom { url, private } => {
            if private || s.private_mode {
                super::nav::new_private_tab_with_url(s, &url, true);
            } else {
                new_tab_with_url(s, &url, true);
            }
        }
        WvEvent::ThreatBlocked { tab_id, uri } => {
            s.blocked += 1;
            s.homograph_blocked += 1;
            let host = host_of(&uri);
            let doc = crate::internal::build_internal("warning", &s.settings, &s.internal_stats());
            if let Some(idx) = s.tab_idx_by_id(tab_id) {
                let t = &mut s.tabs[idx];
                t.engine = EngineMode::Lite;
                t.loading = false;
                t.url = uri.clone();
                t.final_url = "lumen://warning".into();
                t.title = "Security Warning".into();
                t.status = format!("BLOCKED: flagged threat domain ({host})");
                t.security_warning = Some(format!(
                    "Blocked known phishing/malware host: {host}"
                ));
                t.doc = doc;
                t.layout_done = false;
                if idx == s.active {
                    s.sync_webview();
                }
            }
            push_toast(s, format!("Blocked dangerous site: {host}"), true);
        }
        WvEvent::NewTab(u) => {
            if s.private_mode || s.tabs.get(s.active).is_some_and(|t| t.private) {
                super::nav::new_private_tab_with_url(s, &u, true);
            } else {
                new_tab_with_url(s, &u, true);
            }
        }
        WvEvent::AudioChanged { tab_id, playing } => {
            s.wv.on_audio_changed(tab_id, playing);
            if let Some(idx) = s.tab_idx_by_id(tab_id) {
                s.tabs[idx].playing_audio = playing;
            }
        }
        WvEvent::Suspended { tab_id, ok } => {
            s.wv.on_suspended(tab_id, ok);
        }
        WvEvent::ExtensionLoaded { name, id, dir } => {
            s.wv.record_loaded_extension(&name, &id, &dir);
            s.tabs[s.active].status = format!("Chrome extension active: {name}");
            if let Some((pdir, opts, anchor, dpi)) = s.wv.take_matching_pending_ext_ui(&dir) {
                let u = s.tabs[s.active].url.clone();
                let t = s.tabs[s.active].title.clone();
                if s.wv
                    .open_extension_ui(&pdir, opts, anchor, dpi, (&u, &t))
                    .is_ok()
                {
                    s.ext_ui_opened += 1;
                }
            }
            refresh_internal_if_needed(s);
        }
        WvEvent::ExtensionError(e) => {
            if e.starts_with("BLOCKED") {
                s.blocked += 1;
                s.tabs[s.active].security_warning = Some(e.clone());
                push_toast(s, e.clone(), true);
            }
            s.tabs[s.active].status = e;
        }
        WvEvent::ExtUiControllerReady { result, url, title } => {
            if let Some(err) = s.wv.on_ext_ui_ready(result, &url, &title) {
                s.tabs[s.active].status = err;
            }
        }
        WvEvent::ExtUiResize { w, h } => {
            s.wv.resize_ext_ui(w, h);
        }
        WvEvent::ExtReloadActive => {
            let aid = s.tabs[s.active].id;
            if s.tabs[s.active].engine == EngineMode::Pro {
                s.wv.reload(aid);
            } else {
                let u = s.tabs[s.active].url.clone();
                navigate_full(s, &u, false, false, None, None, true);
            }
        }
        WvEvent::InstallStoreUrl(u) => {
            spawn_store_url(s, u);
        }
        WvEvent::GoogleSessionChecked(active) => {
            s.google_session_active = active;
        }
        WvEvent::ScriptResult { tag, json } => {
            if tag == "ext_check" {
                let cleaned = json.trim_matches('"').to_string();
                if !cleaned.is_empty() && cleaned != "null" {
                    s.wv.last_ext_marker = cleaned;
                }
            }
        }
        WvEvent::AccelKey { vk, ctrl, shift, alt } => {
            let _ = handle_shortcut(s, hwnd, vk, ctrl, shift, alt);
        }
        WvEvent::ProcessFailed { tab_id, out_of_memory, browser_exited } => {
            if out_of_memory || browser_exited {
                s.wv.suspend_background_tabs(true);
                for did in s.wv.discard_idle_tabs() {
                    if let Some(idx) = s.tab_idx_by_id(did) {
                        if !s.tabs[idx].pinned {
                            s.tabs[idx].discarded = true;
                        }
                    }
                }
                crate::cache::clear_all();
                let _ = memopt::adaptive_compress_tree(true);
            }

            let action = s.oom_guard.record_crash(Instant::now());
            if browser_exited {
                s.wv.reset_after_browser_crash();
                for t in &mut s.tabs {
                    if t.engine == EngineMode::Pro {
                        t.discarded = true;
                        t.loading = false;
                    }
                }
            }

            if let Some(idx) = s.tab_idx_by_id(tab_id) {
                s.tabs[idx].loading = false;
                match action {
                    memopt::OomAction::AutoReload => {
                        s.oom_recoveries += 1;
                        s.tabs[idx].status =
                            "Memory guard active: page reloaded automatically (adaptive mode)"
                                .into();
                        if browser_exited {
                            let crashed_u = s.tabs[idx].url.clone();
                            let doc = crate::internal::build_internal(
                                "warning",
                                &s.settings,
                                &s.internal_stats(),
                            );
                            let t = &mut s.tabs[idx];
                            t.engine = EngineMode::Lite;
                            t.discarded = false;
                            t.loading = false;
                            t.final_url = "lumen://warning".into();
                            t.title = "Tab Recovered Safely".into();
                            t.status =
                                "Pro engine exited — opened safe recovery page (not auto-reloaded)"
                                    .into();
                            t.security_warning = Some(format!(
                                "Browser engine crashed while viewing {crashed_u}. Auto-reload paused to avoid crash loops."
                            ));
                            t.doc = doc;
                            t.layout_done = false;
                            if idx == s.active {
                                s.sync_webview();
                            }
                        } else {
                            s.wv.reload(tab_id);
                        }
                    }
                    memopt::OomAction::FallbackManual => {
                        s.tabs[idx].status =
                            "error: repeated out-of-memory crash — background tabs paused, press F5 or switch to Lite mode"
                                .into();
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctrl_backspace_word_boundaries_utf8_and_url() {
        let s = "hello world  ";
        assert_eq!(prev_word_boundary(s, s.len()), 6);
        assert_eq!(prev_word_boundary(s, 6), 0);

        let url = "https://www.youtube.com/watch?v=abc";
        let p1 = prev_word_boundary(url, url.len());
        assert_eq!(&url[..p1], "https://www.youtube.com/watch?v=");
        let p2 = prev_word_boundary(url, p1);
        assert_eq!(&url[..p2], "https://www.youtube.com/watch?v");
        let p3 = prev_word_boundary(url, p2);
        assert_eq!(&url[..p3], "https://www.youtube.com/watch?");

        let utf8 = "café naïve résumé";
        let p_u = prev_word_boundary(utf8, utf8.len());
        assert_eq!(&utf8[..p_u], "café naïve ");
        assert_eq!(next_word_boundary(utf8, 0), "café".len());
        assert_eq!(next_word_boundary("hello world", 0), 5);
        assert_eq!(next_word_boundary("hello world", 5), "hello world".len());
    }
}
