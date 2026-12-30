//! Extension popup / options UI host window in WebView2,
//! with active-tab query passing (`__tb_url`, `__tb_title`), multi-monitor clamping,
//! dynamic auto-resizing, same-origin navigation hardening, and cached DWM theming.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, Once, OnceLock};
use std::time::{Duration, Instant};

use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_PERMISSION_STATE_DENY,
    ICoreWebView2_18, ICoreWebView2Controller, ICoreWebView2Settings4,
};
use webview2_com::{
    AcceleratorKeyPressedEventHandler, CreateCoreWebView2ControllerCompletedHandler,
    ExecuteScriptCompletedHandler, LaunchingExternalUriSchemeEventHandler,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, PermissionRequestedEventHandler, ProcessFailedEventHandler,
    WebMessageReceivedEventHandler, WindowCloseRequestedEventHandler, take_pwstr,
};
use windows::Win32::Foundation::{HWND, RECT};
use windows_core::{HSTRING, Interface, PCWSTR, PWSTR};
use windows_sys::Win32::Foundation::{
    HWND as SYS_HWND, LPARAM, LRESULT, POINT, RECT as SYS_RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect,
    GetSystemMetrics, IDC_ARROW, IsWindow, LoadCursorW, RegisterClassExW, SM_CXSCREEN, SM_CYSCREEN,
    SW_HIDE, SW_SHOW, SWP_NOZORDER, SetForegroundWindow, SetWindowPos, SetWindowTextW, ShowWindow,
    WM_CLOSE, WNDCLASSEXW, WS_CAPTION, WS_CLIPCHILDREN, WS_EX_TOOLWINDOW, WS_POPUP, WS_SYSMENU,
};

use super::{SlidingRateLimiter, WebViewManager, WvEvent};
use crate::{extstore, net, security};

const EXT_POPUP_CLASS: &[u16] = &[
    'L' as u16, 'u' as u16, 'm' as u16, 'e' as u16, 'n' as u16, 'E' as u16, 'x' as u16,
    't' as u16, 'U' as u16, 'i' as u16, 0,
];
static EXT_POPUP_REG: Once = Once::new();

type FnDwmSetWindowAttribute =
    unsafe extern "system" fn(SYS_HWND, u32, *const std::ffi::c_void, u32) -> i32;

fn dwm_set_window_attr_fn() -> Option<FnDwmSetWindowAttribute> {
    static FN: OnceLock<Option<FnDwmSetWindowAttribute>> = OnceLock::new();
    *FN.get_or_init(|| unsafe {
        let dll: Vec<u16> = "dwmapi.dll\0".encode_utf16().collect();
        let mut h = GetModuleHandleW(dll.as_ptr());
        if h.is_null() {
            h = LoadLibraryW(dll.as_ptr());
        }
        if h.is_null() {
            return None;
        }
        let p = GetProcAddress(h, b"DwmSetWindowAttribute\0".as_ptr())?;
        Some(std::mem::transmute::<_, FnDwmSetWindowAttribute>(p))
    })
}

unsafe extern "system" fn ext_popup_wnd_proc(
    hwnd: SYS_HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CLOSE {
        unsafe { ShowWindow(hwnd, SW_HIDE) };
        return 0;
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

unsafe fn set_ext_popup_dark(hwnd: SYS_HWND, dark: bool) {
    let Some(f) = dwm_set_window_attr_fn() else {
        return;
    };
    unsafe {
        let v: i32 = if dark { 1 } else { 0 };
        let _ = f(hwnd, 20, &v as *const _ as *const std::ffi::c_void, 4);
        let corner: i32 = 2;
        let _ = f(hwnd, 33, &corner as *const _ as *const std::ffi::c_void, 4);
    }
}

fn extension_origin_of(url: &str) -> Option<String> {
    let low = url.trim().to_ascii_lowercase();
    let (scheme, rest) = if let Some(r) = low.strip_prefix("chrome-extension://") {
        ("chrome-extension://", r)
    } else if let Some(r) = low.strip_prefix("extension://") {
        ("extension://", r)
    } else {
        return None;
    };
    let id = rest.split(['/', '?', '#']).next()?;
    if id.is_empty() {
        return None;
    }
    Some(format!("{scheme}{id}/"))
}

fn is_allowed_ext_popup_nav(url: &str, allowed_origin: &str) -> bool {
    let low = url.trim().to_ascii_lowercase();
    if low == "about:blank" {
        return true;
    }
    if low.starts_with("chrome-extension://") || low.starts_with("extension://") {
        // Fail closed when allowed_origin is empty.
        return !allowed_origin.is_empty() && low.starts_with(allowed_origin);
    }
    false
}

fn attach_tab_query_params(ext_url: &str, active_tab_info: (&str, &str)) -> String {
    if ext_url.is_empty() {
        return String::new();
    }
    let sep = if ext_url.contains('?') { '&' } else { '?' };
    format!(
        "{ext_url}{sep}__tb_url={}&__tb_title={}",
        net::url_encode(active_tab_info.0),
        net::url_encode(active_tab_info.1)
    )
}

unsafe fn monitor_work_area(pt: POINT) -> (i32, i32, i32, i32) {
    unsafe {
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        if !mon.is_null() {
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(mon, &mut mi) != 0 {
                let r = mi.rcWork;
                if r.right - r.left >= 400 && r.bottom - r.top >= 300 {
                    return (r.left, r.top, r.right, r.bottom);
                }
            }
        }
        let sw = GetSystemMetrics(SM_CXSCREEN).max(800);
        let sh = GetSystemMetrics(SM_CYSCREEN).max(600);
        (0, 0, sw, (sh - 40).max(300))
    }
}

fn clamp_popup_pos(pt: POINT, pop_w: i32, pop_h: i32, dpi: i32) -> (i32, i32) {
    let sc = |v: i32| (v * dpi + 48) / 96;
    let (wl, wt, wr, wb) = unsafe { monitor_work_area(pt) };
    let max_x = (wr - pop_w - 8).max(wl + 8);
    let max_y = (wb - pop_h - 8).max(wt + 8);
    let px = (pt.x - pop_w + sc(32)).clamp(wl + 8, max_x);
    let py = (pt.y + sc(4)).clamp(wt + 8, max_y);
    (px, py)
}

impl WebViewManager {
    pub(super) fn resolve_ext_id(&self, ext_dir: &str) -> Option<String> {
        let low = ext_dir.trim().to_ascii_lowercase();
        if let Some(id) = self.ext_dir_ids.get(&low) {
            return Some(id.clone());
        }
        let target_name = extstore::read_manifest_name(Path::new(ext_dir), "").to_lowercase();
        if !target_name.is_empty() {
            if let Some((_, id)) = self
                .loaded_extensions
                .iter()
                .find(|(n, id)| !id.is_empty() && n.trim().to_lowercase() == target_name)
            {
                return Some(id.clone());
            }
        }
        None
    }

    pub fn open_extension_ui(
        &mut self,
        ext_dir: &str,
        prefer_options: bool,
        anchor_client_xy: (i32, i32),
        dpi: i32,
        active_tab_info: (&str, &str),
    ) -> Result<String, String> {
        let ui = extstore::read_manifest_ui(Path::new(ext_dir));
        let rel = if prefer_options {
            ui.options.or(ui.popup)
        } else {
            ui.popup.or(ui.options)
        }
        .ok_or_else(|| "This extension has no popup or options UI".to_string())?;

        self.last_active_tab_info = (
            active_tab_info.0.to_string(),
            active_tab_info.1.to_string(),
        );
        self.ext_ui_anchor = anchor_client_xy;
        self.ext_ui_dpi = dpi;
        self.ext_ui_is_options
            .store(prefer_options, Ordering::Relaxed);

        let disp_name = extstore::read_manifest_name(Path::new(ext_dir), "Extension");
        let title = disp_name.clone();

        if self.env.is_none() {
            self.pending_ext_ui =
                Some((ext_dir.to_string(), prefer_options, anchor_client_xy, dpi));
            self.ensure_env();
            return Ok(format!("Starting extension engine ({disp_name})…"));
        }
        if !self.extensions_enabled_in_env {
            return Err("Extension installed — restart Lumen to activate in Pro engine".into());
        }
        let env = self.env.clone().unwrap();

        let ext_id = self.resolve_ext_id(ext_dir);
        let raw_ext_url = match ext_id {
            Some(id) => format!("chrome-extension://{id}/{rel}"),
            None => {
                self.pending_ext_ui =
                    Some((ext_dir.to_string(), prefer_options, anchor_client_xy, dpi));
                if !self.tabs.is_empty() {
                    self.spawn_stage_and_sync(false);
                    return Ok(format!("Loading extension UI ({disp_name})…"));
                }
                if !self.ext_ui_hwnd.is_null() {
                    unsafe { ShowWindow(self.ext_ui_hwnd, SW_HIDE) };
                }
                return Ok(format!("Waiting for extension load ({disp_name})…"));
            }
        };
        if let Some(orig) = extension_origin_of(&raw_ext_url) {
            if let Ok(mut g) = self.ext_ui_origin.lock() {
                *g = orig;
            }
        }
        let ext_url = attach_tab_query_params(&raw_ext_url, active_tab_info);

        let sc = |v: i32| (v * dpi + 48) / 96;
        let pop_w = if prefer_options { sc(780) } else { sc(380) };
        let pop_h = if prefer_options { sc(620) } else { sc(520) };

        let mut pt = POINT {
            x: anchor_client_xy.0,
            y: anchor_client_xy.1,
        };
        unsafe {
            ClientToScreen(self.parent.0 as SYS_HWND, &mut pt);
            let (px, py) = clamp_popup_pos(pt, pop_w, pop_h, dpi);

            if self.ext_ui_hwnd.is_null() {
                let instance = GetModuleHandleW(std::ptr::null());
                EXT_POPUP_REG.call_once(|| {
                    let wc = WNDCLASSEXW {
                        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                        style: CS_HREDRAW | CS_VREDRAW,
                        lpfnWndProc: Some(ext_popup_wnd_proc),
                        cbClsExtra: 0,
                        cbWndExtra: 0,
                        hInstance: instance,
                        hIcon: std::ptr::null_mut(),
                        hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                        hbrBackground: std::ptr::null_mut(),
                        lpszMenuName: std::ptr::null(),
                        lpszClassName: EXT_POPUP_CLASS.as_ptr(),
                        hIconSm: std::ptr::null_mut(),
                    };
                    let _ = RegisterClassExW(&wc);
                });
                let tw: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
                let hwnd = CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    EXT_POPUP_CLASS.as_ptr(),
                    tw.as_ptr(),
                    WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
                    px,
                    py,
                    pop_w,
                    pop_h,
                    self.parent.0 as SYS_HWND,
                    std::ptr::null_mut(),
                    instance,
                    std::ptr::null(),
                );
                if hwnd.is_null() {
                    return Err("Failed to create extension popup window".into());
                }
                set_ext_popup_dark(hwnd, self.dark_ui);
                self.ext_ui_hwnd = hwnd;
                self.ext_ui_hwnd_atomic
                    .store(hwnd as isize, Ordering::Release);
            } else {
                let tw: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
                SetWindowTextW(self.ext_ui_hwnd, tw.as_ptr());
                set_ext_popup_dark(self.ext_ui_hwnd, self.dark_ui);
                SetWindowPos(
                    self.ext_ui_hwnd,
                    std::ptr::null_mut(),
                    px,
                    py,
                    pop_w,
                    pop_h,
                    SWP_NOZORDER,
                );
            }

            if !ext_url.is_empty() {
                ShowWindow(self.ext_ui_hwnd, SW_SHOW);
                let _ = SetForegroundWindow(self.ext_ui_hwnd);
            }

            if let (Some(ctrl), Some(wv)) = (&self.ext_ui_ctrl, &self.ext_ui_wv) {
                let mut rc: SYS_RECT = std::mem::zeroed();
                GetClientRect(self.ext_ui_hwnd, &mut rc);
                let _ = ctrl.SetBounds(RECT {
                    left: 0,
                    top: 0,
                    right: rc.right,
                    bottom: rc.bottom,
                });
                let _ = ctrl.SetIsVisible(true);
                if !ext_url.is_empty() {
                    let u = HSTRING::from(ext_url.as_str());
                    let _ = wv.Navigate(PCWSTR(u.as_ptr()));
                }
                return Ok(format!("Opened extension: {disp_name}"));
            }

            let tx = self.tx.clone();
            let u_cb = ext_url.clone();
            let t_cb = title.clone();
            let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                move |hr, ctrl| {
                    let res = if hr.is_ok() {
                        ctrl.ok_or_else(|| "Empty extension controller".to_string())
                    } else {
                        Err(format!("Extension window error: {hr:?}"))
                    };
                    let _ = tx.send(WvEvent::ExtUiControllerReady {
                        result: res,
                        url: u_cb.clone(),
                        title: t_cb.clone(),
                    });
                    crate::net::notify_ui();
                    Ok(())
                },
            ));
            let _ = env.CreateCoreWebView2Controller(HWND(self.ext_ui_hwnd as _), &handler);
        }
        Ok(format!("Opening extension: {disp_name}"))
    }

    pub fn resize_ext_ui(&self, w_css: i32, h_css: i32) {
        if self.ext_ui_hwnd.is_null() || unsafe { IsWindow(self.ext_ui_hwnd) } == 0 {
            return;
        }
        let dpi = self.ext_ui_dpi.max(96);
        let sc = |v: i32| (v * dpi + 48) / 96;
        let is_opts = self.ext_ui_is_options.load(Ordering::Relaxed);
        let (cw, ch) = if is_opts {
            (w_css.clamp(560, 960), h_css.clamp(460, 760))
        } else {
            (w_css.clamp(280, 560), h_css.clamp(200, 640))
        };
        let pop_w = sc(cw) + sc(16);
        let pop_h = sc(ch) + sc(38);

        let mut pt = POINT {
            x: self.ext_ui_anchor.0,
            y: self.ext_ui_anchor.1,
        };
        unsafe {
            ClientToScreen(self.parent.0 as SYS_HWND, &mut pt);
            let (px, py) = clamp_popup_pos(pt, pop_w, pop_h, dpi);
            SetWindowPos(
                self.ext_ui_hwnd,
                std::ptr::null_mut(),
                px,
                py,
                pop_w,
                pop_h,
                SWP_NOZORDER,
            );
            if let Some(ref ctrl) = self.ext_ui_ctrl {
                let mut rc: SYS_RECT = std::mem::zeroed();
                GetClientRect(self.ext_ui_hwnd, &mut rc);
                let _ = ctrl.SetBounds(RECT {
                    left: 0,
                    top: 0,
                    right: rc.right,
                    bottom: rc.bottom,
                });
            }
        }
    }

    pub fn on_ext_ui_ready(
        &mut self,
        res: Result<ICoreWebView2Controller, String>,
        url: &str,
        title: &str,
    ) -> Option<String> {
        let ctrl = match res {
            Ok(c) => c,
            Err(e) => return Some(e),
        };
        let Ok(wv) = (unsafe { ctrl.CoreWebView2() }) else {
            return Some("CoreWebView2 error in extension window".into());
        };
        if let Some(orig) = extension_origin_of(url) {
            if let Ok(mut g) = self.ext_ui_origin.lock() {
                *g = orig;
            }
        }
        unsafe {
            if !self.ext_ui_hwnd.is_null() {
                let mut rc: SYS_RECT = std::mem::zeroed();
                GetClientRect(self.ext_ui_hwnd, &mut rc);
                let _ = ctrl.SetBounds(RECT {
                    left: 0,
                    top: 0,
                    right: rc.right,
                    bottom: rc.bottom,
                });
                let _ = ctrl.SetIsVisible(true);
                let tw: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
                SetWindowTextW(self.ext_ui_hwnd, tw.as_ptr());
            }

            if let Ok(settings) = wv.Settings() {
                let _ = settings.SetAreHostObjectsAllowed(false);
                let _ = settings.SetAreDefaultScriptDialogsEnabled(false);
                if let Ok(s4) = settings.cast::<ICoreWebView2Settings4>() {
                    let _ = s4.SetIsPasswordAutosaveEnabled(false);
                    let _ = s4.SetIsGeneralAutofillEnabled(false);
                }
            }

            let mut tok = 0i64;
            let origin_nav = self.ext_ui_origin.clone();
            let tx_nav = self.tx.clone();
            let nav_tab_lim = Arc::new(Mutex::new(SlidingRateLimiter::new(
                Duration::from_secs(1),
                1,
            )));
            let _ = wv.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        let mut p = PWSTR::null();
                        if args.Uri(&mut p).is_ok() {
                            let target = take_pwstr(p);
                            let allowed = origin_nav
                                .lock()
                                .ok()
                                .map(|g| g.clone())
                                .unwrap_or_default();
                            if !is_allowed_ext_popup_nav(&target, &allowed) {
                                let _ = args.SetCancel(true);
                                let low = target.trim().to_ascii_lowercase();
                                let rate_ok = nav_tab_lim
                                    .lock()
                                    .ok()
                                    .is_none_or(|mut l| l.allow(Instant::now()));
                                if rate_ok
                                    && (low.starts_with("http://") || low.starts_with("https://"))
                                    && security::is_safe_webview_nav(&target, true)
                                {
                                    let _ = tx_nav.send(WvEvent::NewTab(target));
                                    crate::net::notify_ui();
                                }
                            }
                        }
                    }
                    Ok(())
                })),
                &mut tok,
            );

            let _ = wv.add_FrameNavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        let mut p = PWSTR::null();
                        if args.Uri(&mut p).is_ok() {
                            let target = take_pwstr(p);
                            if !security::is_safe_webview_nav(&target, false) {
                                let _ = args.SetCancel(true);
                            }
                        }
                    }
                    Ok(())
                })),
                &mut tok,
            );

            // Unconditional deny on all permissions inside extension UI popups.
            let _ = wv.add_PermissionRequested(
                &PermissionRequestedEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY);
                    }
                    Ok(())
                })),
                &mut tok,
            );

            // Unconditional deny on external URI scheme launches from extension UI popups.
            if let Ok(wv18) = wv.cast::<ICoreWebView2_18>() {
                let _ = wv18.add_LaunchingExternalUriScheme(
                    &LaunchingExternalUriSchemeEventHandler::create(Box::new(move |_, args| {
                        if let Some(args) = args {
                            let _ = args.SetCancel(true);
                        }
                        Ok(())
                    })),
                    &mut tok,
                );
            }

            let tx_nw = self.tx.clone();
            let opts_nw = self.ext_ui_is_options.clone();
            let origin_nw = self.ext_ui_origin.clone();
            let nw_tab_lim = Arc::new(Mutex::new(SlidingRateLimiter::new(
                Duration::from_secs(1),
                1,
            )));
            let _ = wv.add_NewWindowRequested(
                &NewWindowRequestedEventHandler::create(Box::new(move |sender, args| {
                    if let Some(args) = args {
                        let mut p = PWSTR::null();
                        if args.Uri(&mut p).is_ok() {
                            let u = take_pwstr(p);
                            let _ = args.SetHandled(true);
                            let mut ui = windows_core::BOOL(0);
                            let user_init = args.IsUserInitiated(&mut ui).is_ok() && ui.as_bool();
                            let allowed = origin_nw
                                .lock()
                                .ok()
                                .map(|g| g.clone())
                                .unwrap_or_default();
                            if u.to_ascii_lowercase().starts_with("chrome-extension://")
                                && is_allowed_ext_popup_nav(&u, &allowed)
                            {
                                opts_nw.store(true, Ordering::Relaxed);
                                if let Some(s) = sender {
                                    let hu = HSTRING::from(u.as_str());
                                    let _ = s.Navigate(PCWSTR(hu.as_ptr()));
                                }
                                let _ = tx_nw.send(WvEvent::ExtUiResize { w: 780, h: 620 });
                            } else if user_init
                                && (u.starts_with("http://") || u.starts_with("https://"))
                                && security::is_safe_webview_nav(&u, true)
                                && nw_tab_lim
                                    .lock()
                                    .ok()
                                    .is_none_or(|mut l| l.allow(Instant::now()))
                            {
                                let _ = tx_nw.send(WvEvent::NewTab(u));
                            }
                        }
                    }
                    Ok(())
                })),
                &mut tok,
            );

            let hwnd_close = self.ext_ui_hwnd_atomic.clone();
            let _ = wv.add_WindowCloseRequested(
                &WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
                    let h = hwnd_close.load(Ordering::Acquire) as SYS_HWND;
                    if !h.is_null() && IsWindow(h) != 0 {
                        ShowWindow(h, SW_HIDE);
                    }
                    Ok(())
                })),
                &mut tok,
            );

            let hwnd_esc = self.ext_ui_hwnd_atomic.clone();
            let opts_esc = self.ext_ui_is_options.clone();
            let _ = ctrl.add_AcceleratorKeyPressed(
                &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                    if opts_esc.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    if let Some(args) = args {
                        let mut kind = Default::default();
                        let mut vk = 0u32;
                        if args.KeyEventKind(&mut kind).is_ok()
                            && kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                            && args.VirtualKey(&mut vk).is_ok()
                            && vk == 0x1B
                        {
                            let h = hwnd_esc.load(Ordering::Acquire) as SYS_HWND;
                            if !h.is_null() && IsWindow(h) != 0 {
                                let _ = args.SetHandled(true);
                                ShowWindow(h, SW_HIDE);
                            }
                        }
                    }
                    Ok(())
                })),
                &mut tok,
            );

            let tx_msg = self.tx.clone();
            let hwnd_msg = self.ext_ui_hwnd_atomic.clone();
            let origin_msg = self.ext_ui_origin.clone();
            let resize_lim = Arc::new(Mutex::new(SlidingRateLimiter::new(
                Duration::from_secs(1),
                5,
            )));
            let reload_lim = Arc::new(Mutex::new(SlidingRateLimiter::new(
                Duration::from_secs(5),
                2,
            )));
            let _ = wv.add_WebMessageReceived(
                &WebMessageReceivedEventHandler::create(Box::new(move |sender, args| {
                    let src = sender
                        .and_then(|s| {
                            let mut p = PWSTR::null();
                            s.Source(&mut p).ok().map(|_| take_pwstr(p))
                        })
                        .unwrap_or_default()
                        .to_ascii_lowercase();
                    let allowed = origin_msg
                        .lock()
                        .ok()
                        .map(|g| g.clone())
                        .unwrap_or_default();
                    if allowed.is_empty()
                        || !(src.starts_with("chrome-extension://") || src.starts_with("extension://"))
                        || !src.starts_with(&allowed)
                    {
                        return Ok(());
                    }
                    if let Some(args) = args {
                        let mut p = PWSTR::null();
                        if args.TryGetWebMessageAsString(&mut p).is_ok() {
                            let msg = take_pwstr(p);
                            if msg == "lumen_ext_reload_active" {
                                if reload_lim
                                    .lock()
                                    .ok()
                                    .is_none_or(|mut l| l.allow(Instant::now()))
                                {
                                    let _ = tx_msg.send(WvEvent::ExtReloadActive);
                                }
                            } else if msg == "lumen_ext_close" {
                                let h = hwnd_msg.load(Ordering::Acquire) as SYS_HWND;
                                if !h.is_null() && IsWindow(h) != 0 {
                                    ShowWindow(h, SW_HIDE);
                                }
                            } else if let Some(sz) = msg.strip_prefix("lumen_ext_resize:") {
                                if resize_lim
                                    .lock()
                                    .ok()
                                    .is_none_or(|mut l| l.allow(Instant::now()))
                                {
                                    if let Some((ws, hs)) = sz.split_once('x') {
                                        if let (Ok(w), Ok(h)) =
                                            (ws.trim().parse::<i32>(), hs.trim().parse::<i32>())
                                        {
                                            let _ = tx_msg.send(WvEvent::ExtUiResize { w, h });
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Ok(())
                })),
                &mut tok,
            );

            let hwnd_pf = self.ext_ui_hwnd_atomic.clone();
            let tx_pf = self.tx.clone();
            let _ = wv.add_ProcessFailed(
                &ProcessFailedEventHandler::create(Box::new(move |_, _| {
                    let h = hwnd_pf.load(Ordering::Acquire) as SYS_HWND;
                    if !h.is_null() && IsWindow(h) != 0 {
                        ShowWindow(h, SW_HIDE);
                    }
                    let _ = tx_pf.send(WvEvent::ExtensionError(
                        "Extension UI process crashed and was hidden".into(),
                    ));
                    crate::net::notify_ui();
                    Ok(())
                })),
                &mut tok,
            );

            let opts_nav = self.ext_ui_is_options.clone();
            let _ = wv.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |sender, _| {
                    if opts_nav.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    if let Some(s) = sender {
                        let measure_js = HSTRING::from(
                            "(function(){try{setTimeout(function(){var de=document.documentElement,b=document.body;var w=Math.max(de?de.scrollWidth:0,b?b.scrollWidth:0);var h=Math.max(de?de.scrollHeight:0,b?b.scrollHeight:0);if(w>=180&&h>=120&&window.chrome&&chrome.webview)chrome.webview.postMessage('lumen_ext_resize:'+w+'x'+h);},180);}catch(e){}})();",
                        );
                        let cb = ExecuteScriptCompletedHandler::create(Box::new(|_, _| Ok(())));
                        let _ = s.ExecuteScript(PCWSTR(measure_js.as_ptr()), &cb);
                    }
                    Ok(())
                })),
                &mut tok,
            );

            if !self.extensions_booted {
                self.extensions_booted = true;
                self.boot_profile_extensions(
                    &wv,
                    if url.is_empty() {
                        None
                    } else {
                        Some(url.to_string())
                    },
                );
            } else if !url.is_empty() {
                let u = HSTRING::from(url);
                let _ = wv.Navigate(PCWSTR(u.as_ptr()));
            }
        }
        self.ext_ui_ctrl = Some(ctrl);
        self.ext_ui_wv = Some(wv);
        None
    }

    pub fn close_ext_ui(&mut self) {
        self.ext_ui_hwnd_atomic.store(0, Ordering::Release);
        if let Ok(mut g) = self.ext_ui_origin.lock() {
            g.clear();
        }
        if let Some(ctrl) = self.ext_ui_ctrl.take() {
            unsafe {
                let _ = ctrl.Close();
            }
        }
        self.ext_ui_wv = None;
        if !self.ext_ui_hwnd.is_null() {
            unsafe {
                let _ = DestroyWindow(self.ext_ui_hwnd);
            }
            self.ext_ui_hwnd = std::ptr::null_mut();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ext_origin_isolation_checks() {
        let orig = extension_origin_of("chrome-extension://abcdefghijklmnop/popup.html?x=1").unwrap();
        assert_eq!(orig, "chrome-extension://abcdefghijklmnop/");
        assert!(is_allowed_ext_popup_nav("chrome-extension://abcdefghijklmnop/options.html", &orig));
        assert!(!is_allowed_ext_popup_nav("chrome-extension://otherext/popup.html", &orig));
        // Empty allowed_origin must fail closed.
        assert!(!is_allowed_ext_popup_nav("chrome-extension://abcdefghijklmnop/popup.html", ""));
        assert!(!is_allowed_ext_popup_nav("extension://abcdefghijklmnop/popup.html", ""));
        assert!(!is_allowed_ext_popup_nav("file:///C:/Windows/win.ini", &orig));
        assert!(!is_allowed_ext_popup_nav("http://127.0.0.1:8080/", &orig));
        assert!(!is_allowed_ext_popup_nav("https://example.com/", &orig));
        assert!(is_allowed_ext_popup_nav("about:blank", &orig));
        assert!(is_allowed_ext_popup_nav("about:blank", ""));
    }
}
