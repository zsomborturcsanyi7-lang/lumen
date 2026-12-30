//! Lumen — High-DPI Edge-style omnibar browser with real favicons,
//! 1-click Chrome/Firefox extension support, and adaptive EcoQoS memory compression.

#![windows_subsystem = "windows"]
#![allow(non_snake_case)]

mod adblock;
mod app;
mod cache;
mod clipboard;
mod extbridge;
mod extstore;
mod favicon;
mod html;
mod image;
mod import;
mod internal;
mod json;
mod memopt;
mod net;
mod search;
mod security;
mod store;
mod theme;
mod ticket;
mod ui;
mod webview;

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::mpsc::channel;
use std::time::Instant;

use app::events::wnd_proc;
use app::nav::{navigate, normalize, request_favicon};
use app::state::{DeferredWarmup, ExtJobResult, FavMsg, FetchMsg, ImgMsg, State, Tab};
use theme::{Theme, to_argb};
use ui::anim::AnimState;
use ui::{
    CLASS, EngineMode, TITLE, apply_dwm_theme, create_app_icon, enable_dpi_awareness, host_of,
    sc, system_dpi, window_dpi,
};
use webview::{WebViewManager, WvEvent};
use windows_sys::Win32::Graphics::Gdi::UpdateWindow;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, SetDllDirectoryW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CreateWindowExW, DestroyIcon, DispatchMessageW,
    GWLP_USERDATA, GetMessageW, GetSystemMetrics, IDC_ARROW, LoadCursorW, MSG, RegisterClassExW,
    SM_CXSCREEN, SM_CYSCREEN, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SendMessageW, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
    WM_SETICON, WNDCLASSEXW, WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW,
};

fn install_panic_log() {
    std::panic::set_hook(Box::new(|info| {
        let _ = std::fs::create_dir_all(json::app_dir());
        let log_path = json::app_dir().join("last_crash.log");
        let _ = std::fs::write(log_path, format!("{info}\n"));
    }));
}

fn install_binary_hardening() {
    // Strip the current working directory from the Win32 DLL search order to block local DLL planting.
    unsafe {
        let empty = [0u16];
        let _ = SetDllDirectoryW(empty.as_ptr());
    }
}

fn spawn_dns_warm(url: &str) {
    let port = if url.starts_with("http://") { 80u16 } else { 443u16 };
    let host = host_of(url);
    if !host.is_empty() && host.contains('.') {
        std::thread::spawn(move || {
            use std::net::ToSocketAddrs;
            let _ = (host.as_str(), port).to_socket_addrs();
        });
    }
}

fn main() {
    install_binary_hardening();
    install_panic_log();
    let dpi_aware = enable_dpi_awareness();
    webview::init_com();

    let home = std::env::args()
        .nth(1)
        .or_else(|| std::env::var("LUMEN_URL").ok())
        .unwrap_or_else(|| "about:blank".into());
    let auto_exit = std::env::var("LUMEN_AUTO_EXIT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok());
    let metrics = std::env::var("LUMEN_METRICS_FILE").ok();

    let mut settings = store::load_settings();
    let initial_url = if !settings.onboarded
        && home == "about:blank"
        && std::env::var("LUMEN_SKIP_ONBOARD").is_err()
    {
        "lumen://welcome".to_string()
    } else {
        home.clone()
    };
    if let Ok(t) = std::env::var("LUMEN_THEME") {
        if t.eq_ignore_ascii_case("light") {
            settings.dark_mode = false;
        } else if t.eq_ignore_ascii_case("dark") {
            settings.dark_mode = true;
        }
    }
    if let Ok(m) = std::env::var("LUMEN_ENGINE") {
        if m.eq_ignore_ascii_case("pro") {
            settings.engine_policy = 0;
        } else if m.eq_ignore_ascii_case("hybrid") {
            settings.engine_policy = 1;
        } else if m.eq_ignore_ascii_case("lite") {
            settings.engine_policy = 2;
        }
    }
    let theme = Theme::for_theme(settings.dark_mode, settings.accent_color);

    let (tx, rx) = channel::<FetchMsg>();
    let (img_tx, img_rx) = channel::<ImgMsg>();
    let (wv_tx, wv_rx) = channel::<WvEvent>();
    let (fav_tx, fav_rx) = channel::<FavMsg>();
    let startup_fav_tx = fav_tx.clone();
    let (ext_tx, ext_rx) = channel::<ExtJobResult>();
    let (browser_tx, browser_rx) = channel::<Vec<import::BrowserSource>>();
    let (mem_tx, mem_rx) = channel::<(f64, f64, usize)>();
    let (hist_tx, hist_rx) = channel::<Vec<String>>();
    let (warmup_done_tx, warmup_done_rx) = channel::<()>();

    // Restore session only when launching normally on blank page and not running benchmarks
    let restored_session: Vec<(String, bool)> =
        if home == "about:blank" && settings.restore_session && !app::state::skip_session() {
            store::load_session()
                .into_iter()
                .filter(|(u, _)| !u.is_empty())
                .take(ui::MAX_TABS)
                .collect()
        } else {
            Vec::new()
        };

    // Overlap initial HTTP(S) Lite fetch with Win32 window registration & creation
    let first_target = normalize(&initial_url, settings.search_engine);
    let mut prestarted_lite: Option<(String, Instant)> = None;
    if restored_session.is_empty() {
        if let Ok(security::Target::Web(ref u)) = first_target {
            if !adblock::needs_pro_engine(u, settings.engine_policy) {
                let cleaned = if settings.strip_tracking {
                    security::strip_tracking_params(u)
                } else {
                    u.clone()
                };
                let fetch_u = cleaned.clone();
                let fetch_tx = tx.clone();
                prestarted_lite = Some((cleaned, Instant::now()));
                std::thread::spawn(move || {
                    let r = net::fetch_page(&fetch_u, true, None);
                    let _ = fetch_tx.send(FetchMsg {
                        tab_id: 1,
                        nav_gen: 1,
                        result: r,
                    });
                    net::notify_ui();
                });
            }
        }
    }

    let first_url = match first_target {
        Ok(security::Target::Web(u)) => u,
        Ok(security::Target::Internal(p)) => format!("lumen://{p}"),
        _ => "about:blank".to_string(),
    };

    // Start WebView2 environment creation & OS DNS warm at T=0 before Win32 window setup (no HWND needed).
    let mut wv = WebViewManager::new(
        std::ptr::null_mut(),
        wv_tx,
        settings.adblock_enabled,
        settings.realtime_compress,
    );
    wv.dark_ui = settings.dark_mode;
    wv.set_google_email_hint(&settings.google_account);
    wv.set_shield_disabled_hosts(&settings.shield_allowlist);
    wv.set_gpu_sandbox_oop(settings.gpu_sandbox_oop);
    if std::env::var("LUMEN_WV2_PRESET").is_err()
        || settings.sleep_secs != 10
        || settings.discard_secs != 60
    {
        wv.set_sleep_timings(settings.sleep_secs, settings.discard_secs);
    }
    let sys_mem = memopt::system_memory_info();
    let soft_limit_mb = ((sys_mem.total_phys_mb * 0.45) as u64).clamp(512, 4096);
    let _ = memopt::start_job_mem_guard(soft_limit_mb, move |_bytes| {
        app::state::JOB_LIMIT_HIT.store(true, std::sync::atomic::Ordering::Release);
        net::notify_ui();
    });
    let boot_url = if !restored_session.is_empty() {
        &restored_session[0].0
    } else {
        &first_url
    };
    let pro_boot = adblock::needs_pro_engine(boot_url, settings.engine_policy);
    if pro_boot {
        wv.prewarm_env();
        if boot_url.starts_with("http://") || boot_url.starts_with("https://") {
            spawn_dns_warm(boot_url);
        }
    }

    unsafe {
        let init_dpi = system_dpi();
        let icon_big = create_app_icon(32);
        let icon_sm = create_app_icon(16);
        let instance = GetModuleHandleW(std::ptr::null());
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: icon_big,
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: CLASS.as_ptr(),
            hIconSm: icon_sm,
        };
        if RegisterClassExW(&wc) == 0 {
            return;
        }
        let bookmarks = store::bookmarks();

        let sw = GetSystemMetrics(SM_CXSCREEN).max(800);
        let sh = GetSystemMetrics(SM_CYSCREEN).max(600);
        let init_w = sc(1280, init_dpi).min(sw - 32).max(640);
        let init_h = sc(800, init_dpi).min(sh - 48).max(480);

        let quiet = std::env::var("LUMEN_QUIET").is_ok();
        let offscreen = std::env::var("LUMEN_OFFSCREEN").is_ok();
        let win_x = if offscreen { -32000 } else { CW_USEDEFAULT };
        let win_y = if offscreen { -32000 } else { CW_USEDEFAULT };

        let hwnd = CreateWindowExW(
            0,
            CLASS.as_ptr(),
            TITLE.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            win_x,
            win_y,
            init_w,
            init_h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return;
        }
        if !icon_big.is_null() {
            SendMessageW(hwnd, WM_SETICON, 1, icon_big as isize);
        }
        if !icon_sm.is_null() {
            SendMessageW(hwnd, WM_SETICON, 0, icon_sm as isize);
        }
        let real_dpi = window_dpi(hwnd);
        apply_dwm_theme(hwnd, &theme);
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );

        wv.set_parent_hwnd(hwnd as *mut c_void);
        let pending_extra_tabs: Vec<String> = std::env::var("LUMEN_PRO_EXTRA_TABS")
            .ok()
            .map(|raw| {
                raw.split(',')
                    .map(str::trim)
                    .filter_map(|u| match security::classify(u) {
                        Ok(security::Target::Web(clean)) => Some(clean),
                        _ => None,
                    })
                    .take(ui::MAX_TABS.saturating_sub(1))
                    .collect()
            })
            .unwrap_or_default();
        let (init_tabs, next_tab_id) = if !restored_session.is_empty() {
            let mut list = Vec::with_capacity(restored_session.len());
            let mut id = 1u64;
            for (u, pinned) in &restored_session {
                let mut t = Tab::new(id, u.clone());
                t.pinned = *pinned;
                if *pinned {
                    wv.set_keep_awake(id, true);
                }
                list.push(t);
                id += 1;
            }
            (list, id)
        } else {
            (vec![Tab::new(1, first_url)], 2)
        };
        let mut state = Box::new(State {
            hwnd,
            dpi: real_dpi,
            dpi_aware,
            next_tab_id,
            tabs: init_tabs,
            active: 0,
            closed_tabs: Vec::new(),
            settings,
            theme,
            wv,
            wv_rx,
            url_focus: false,
            url_selected_all: false,
            focused_form: None,
            menu_open: false,
            profile_open: false,
            ext_popup_open: false,
            bm_overflow_open: false,
            shield_popup_open: false,
            palette_open: false,
            palette_query: String::new(),
            palette_sel: 0,
            toast_msg: String::new(),
            toast_is_err: false,
            toast_until: None,
            context_menu: None,
            last_ctx_kind: "none",
            last_ctx_items: 0,
            tx,
            rx,
            img_tx,
            img_rx,
            fav_tx,
            fav_rx,
            ext_tx,
            ext_rx,
            browser_rx,
            mem_rx,
            history_rx: hist_rx,
            warmup_done_rx,
            history_cache: Vec::new(),
            history_loaded: false,
            deferred_warmup: None,
            pending_extra_tabs,
            favicons: HashMap::new(),
            favicons_order: std::collections::VecDeque::new(),
            fav_pending: HashSet::new(),
            private_mode: std::env::var("LUMEN_PRIVATE").is_ok()
                || std::env::args().any(|a| a == "--private" || a == "--incognito"),
            fullscreen_origin: None,
            sec_prompt: None,
            size: (init_w, init_h),
            navs: 0,
            blocked: 0,
            paints: 0,
            ticks: 0,
            cache_hits: 0,
            zoom: 100,
            find_active: false,
            find_query: String::new(),
            find_matches: 0,
            find_idx: 0,
            bookmarks,
            ext_cache: Vec::new(),
            fonts_cache: None,
            backbuffer: None,
            detected_browsers: Vec::new(),
            anim: AnimState::new(),
            hit_regions: Vec::new(),
            speed_dial_rects: Vec::new(),
            newtab_pill_rects: Vec::new(),
            newtab_search_rect: None,
            onboard_step: 0,
            onboard_regions: Vec::new(),
            ticket: ticket::TicketForm::new(),
            ticket_regions: Vec::new(),
            omni_suggestions: Vec::new(),
            omni_sel: None,
            caret_pos: 0,
            blink_on: true,
            blinks: 0,
            vertical: 0,
            hover: ui::hit::HoverTarget::None,
            hover_url: None,
            hover_since: None,
            prefetched: HashSet::new(),
            dragging_scroll: false,
            scroll_drag_offset: 0,
            selecting: false,
            sel_start_line: None,
            sel_end_line: None,
            last_click: (0, 0),
            started: Instant::now(),
            last_metric: Instant::now(),
            last_sleep_check: Instant::now(),
            last_ram_poll: Instant::now(),
            last_rt_trim: Instant::now(),
            last_cdp_purge: Instant::now(),
            last_nav_done: None,
            ram_ws_mb: 0.0,
            ram_priv_mb: 0.0,
            ram_procs: 1,
            eco_procs: 0,
            rt_trims: 0,
            cdp_purges: 0,
            oom_guard: memopt::OomGuard::default(),
            oom_recoveries: 0,
            tracking_stripped: 0,
            homograph_blocked: 0,
            is_minimized: false,
            ext_ui_opened: 0,
            google_session_active: false,
            store_installed: 0,
            ext_store_status: String::new(),
            store_hits: Vec::new(),
            store_query: String::new(),
            import_summary: String::new(),
            import_browsers_count: 0,
            auto_exit,
            metrics,
        });
        state.refresh_ext_cache();

        net::set_ui_hwnd(hwnd as isize);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&mut *state as *mut State) as isize);
        if pro_boot {
            net::notify_ui();
        }

        let search_pre_url = store::SEARCH_ENGINES
            .get(state.settings.search_engine)
            .map(|(_, u)| (*u).to_string());
        let no_fav = std::env::var("LUMEN_NO_FAVICON").is_ok();
        let fav_sz = sc(20, real_dpi).clamp(16, 32);
        let bg_argb = to_argb(state.theme.main_bg);
        let mut missing_hosts: Vec<String> = Vec::new();
        if !pro_boot {
            // Load disk-cached bookmark favicons immediately (< 1ms) on Lite starts only
            for b in state.bookmarks.iter().take(6) {
                let clean = host_of(&b.url).trim().to_ascii_lowercase();
                if clean.is_empty() || !clean.contains('.') || state.favicons.contains_key(&clean) {
                    continue;
                }
                if let Some(bytes) = favicon::load_cached_favicon(&clean) {
                    if let Some(dec) = image::decode_to_bitmap(&bytes, fav_sz, fav_sz, bg_argb) {
                        state.favicons.insert(clean, dec);
                        continue;
                    }
                }
                if !no_fav && !missing_hosts.contains(&clean) {
                    state.fav_pending.insert(clean.clone());
                    missing_hosts.push(clean);
                }
            }
        }
        state.deferred_warmup = Some(DeferredWarmup {
            missing_hosts,
            search_pre_url,
            mem_tx,
            hist_tx,
            browser_tx,
            fav_tx: startup_fav_tx,
            warmup_done_tx,
        });
        if let Some((ref pre_u, t0)) = prestarted_lite {
            let t = &mut state.tabs[0];
            t.nav_gen = 1;
            t.engine = EngineMode::Lite;
            t.loading = true;
            t.load_started = t0;
            t.url = pre_u.clone();
            t.final_url = pre_u.clone();
            t.status = "loading…".into();
            state.navs += 1;
            state.caret_pos = pre_u.len();
            state.record_history(pre_u);
            state.sync_tab_security(0);
            let h_fav = host_of(pre_u);
            request_favicon(&mut state, &h_fav);
        } else if !restored_session.is_empty() {
            let first = restored_session[0].0.clone();
            navigate(&mut state, &first, false);
        }
        if offscreen {
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                -32000,
                -32000,
                init_w,
                init_h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            ShowWindow(hwnd, 4);
        } else if quiet {
            ShowWindow(hwnd, 7);
        } else {
            ShowWindow(hwnd, 9);
        }
        if prestarted_lite.is_none() && restored_session.is_empty() {
            navigate(&mut state, &initial_url, false);
        }
        if !quiet || offscreen {
            UpdateWindow(hwnd);
        }
        if state.tabs.iter().all(|t| t.engine == EngineMode::Lite) && !state.wv.is_booted() {
            let (ws, priv_u, procs) = memopt::tree_memory_mb();
            state.ram_ws_mb = ws;
            state.ram_priv_mb = priv_u;
            state.ram_procs = procs;
        }
        if !pro_boot {
            state.spawn_deferred_warmup();
        } else {
            net::notify_ui();
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if !icon_big.is_null() {
            DestroyIcon(icon_big);
        }
        if !icon_sm.is_null() {
            DestroyIcon(icon_sm);
        }
    }
}
