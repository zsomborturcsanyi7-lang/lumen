//! Full WebView2 (Pro) engine — initialized lazily on demand via MoE routing.
//! Modules:
//! - `mod.rs`: WebView2 environment, CDP native adblock, warm standby controller pool,
//!   A/B flag presets, phase profiling, single-state-machine tab suspension, process telemetry
//! - `ext_sync.rs`: Lazy extension staging and WebView2 profile synchronization
//! - `ext_ui.rs`: Extension popup/options window lifecycle + dynamic auto-resizing

mod ext_sync;
mod ext_ui;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, mpsc::{Receiver, Sender, channel}};
use std::time::{Duration, Instant};

use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_COLOR, COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
    COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL, COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ,
    COREWEBVIEW2_PERMISSION_KIND_FILE_READ_WRITE, COREWEBVIEW2_PERMISSION_KIND_LOCAL_FONTS,
    COREWEBVIEW2_PERMISSION_KIND_MIDI_SYSTEM_EXCLUSIVE_MESSAGES,
    COREWEBVIEW2_PERMISSION_KIND_MULTIPLE_AUTOMATIC_DOWNLOADS,
    COREWEBVIEW2_PERMISSION_KIND_OTHER_SENSORS, COREWEBVIEW2_PERMISSION_KIND_WINDOW_MANAGEMENT,
    COREWEBVIEW2_PERMISSION_STATE_DENY, COREWEBVIEW2_PROCESS_FAILED_KIND,
    COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED, COREWEBVIEW2_PROCESS_FAILED_REASON,
    COREWEBVIEW2_PROCESS_FAILED_REASON_OUT_OF_MEMORY, COREWEBVIEW2_PROCESS_KIND,
    COREWEBVIEW2_PROCESS_KIND_BROWSER, COREWEBVIEW2_PROCESS_KIND_GPU,
    COREWEBVIEW2_PROCESS_KIND_RENDERER, COREWEBVIEW2_PROCESS_KIND_SANDBOX_HELPER,
    COREWEBVIEW2_PROCESS_KIND_UTILITY, COREWEBVIEW2_SCROLLBAR_STYLE_FLUENT_OVERLAY,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT, CreateCoreWebView2EnvironmentWithOptions,
    ICoreWebView2, ICoreWebView2_2, ICoreWebView2_3, ICoreWebView2_4, ICoreWebView2_8,
    ICoreWebView2_19, ICoreWebView2Controller, ICoreWebView2Controller2, ICoreWebView2Environment,
    ICoreWebView2Environment13, ICoreWebView2EnvironmentOptions,
    ICoreWebView2ProcessFailedEventArgs2, ICoreWebView2Settings4,
};
use webview2_com::{
    AcceleratorKeyPressedEventHandler, CallDevToolsProtocolMethodCompletedHandler,
    CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, DevToolsProtocolEventReceivedEventHandler,
    DocumentTitleChangedEventHandler, DownloadStartingEventHandler, ExecuteScriptCompletedHandler,
    GetCookiesCompletedHandler, GetProcessExtendedInfosCompletedHandler,
    IsDocumentPlayingAudioChangedEventHandler, NavigationCompletedEventHandler,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler,
    PermissionRequestedEventHandler, ProcessFailedEventHandler, SourceChangedEventHandler,
    TrySuspendCompletedHandler, WebMessageReceivedEventHandler, WebResourceRequestedEventHandler,
    take_pwstr,
};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows_core::{HSTRING, Interface, PCWSTR, PWSTR, w};
use windows_sys::Win32::Foundation::HWND as SYS_HWND;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyState;

use crate::adblock;
use crate::extstore;
use crate::json::json_escape_str;
use crate::memopt;
use crate::security;

pub fn init_com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wv2Preset {
    Base,
    FastV8,
    LowRam,
    InprocGpu,
    HybridFast,
}

impl Wv2Preset {
    fn from_env() -> Self {
        match std::env::var("LUMEN_WV2_PRESET") {
            Ok(v) => Self::parse(&v),
            Err(_) => Self::HybridFast,
        }
    }

    fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "base" => Self::Base,
            "fast_v8" => Self::FastV8,
            "low_ram" => Self::LowRam,
            "inproc_gpu" => Self::InprocGpu,
            "hybrid_fast" | "0" | "" => Self::HybridFast,
            _ => Self::HybridFast,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::FastV8 => "fast_v8",
            Self::LowRam => "low_ram",
            Self::InprocGpu => "inproc_gpu",
            Self::HybridFast => "hybrid_fast",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AdblockMode {
    Cdp,
    Legacy,
}

impl AdblockMode {
    fn from_env() -> Self {
        match std::env::var("LUMEN_ADBLOCK_MODE") {
            Ok(v) if v.trim().eq_ignore_ascii_case("legacy") => Self::Legacy,
            _ => Self::Cdp,
        }
    }
}

fn sanitize_extra_args(raw: &str) -> String {
    let mut kept = Vec::new();
    let mut total_len = 0usize;
    for tok in raw.split_whitespace() {
        let low = tok.to_ascii_lowercase();
        // Block any flag that weakens Site Isolation, sandboxing, TLS, or web security.
        if low.contains("disable-site-isolation")
            || low.contains("siteisolation")
            || low.contains("strictoriginisolation")
            || low.contains("isolate-origins")
            || low.contains("site-per-process=0")
            || low.contains("disable-features")
            || low.contains("no-sandbox")
            || low.contains("disable-sandbox")
            || low.contains("single-process")
            || low.contains("disable-web-security")
            || low.contains("disable-gpu-sandbox")
            || low.contains("ignore-certificate-errors")
            || low.contains("allow-running-insecure-content")
            || tok.bytes().any(|b| b < 0x20 || b == 0x7f)
        {
            continue;
        }
        let add = tok.len() + if kept.is_empty() { 0 } else { 1 };
        if total_len + add > 512 {
            break;
        }
        total_len += add;
        kept.push(tok);
    }
    kept.join(" ")
}

fn build_browser_args_for_preset(preset: Wv2Preset, renderer_limit: u32, extra_raw: &str) -> String {
    const COMMON_DISABLE_FEATURES: &str = "BackForwardCache,SpareRendererForSitePerProcess,PreloadMediaEngagementData,OptimizationHints,TranslateUI,MediaRouter,AutofillServerCommunication,PrivacySandboxSettings4,InterestFeedContentSuggestions,DialMediaRouteProvider,msEdgeSidebarV2,msImplicitSignIn,msUndersideButton,msPdfOOUI,msWebOOUI";
    const COMMON_TAIL: &str = "\
        --disable-background-networking \
        --disable-component-update \
        --disable-default-apps \
        --disable-domain-reliability \
        --disable-breakpad \
        --disable-crash-reporter \
        --disable-logging \
        --log-level=3 \
        --disable-sync \
        --no-pings \
        --no-first-run \
        --no-service-autorun";

    let mut args = match preset {
        Wv2Preset::Base => format!(
            "--site-per-process \
             --renderer-process-limit={renderer_limit} \
             --js-flags=\"--optimize-for-size --memory-reducer\" \
             --max-decoded-image-size-mb=24 \
             --force-gpu-mem-discardable-limit-mb=32 \
             --disable-gpu-shader-disk-cache \
             --disable-gpu-memory-buffer-video-frames \
             --num-raster-threads=2 \
             --blink-settings=primaryFontCacheSize=131072,inactiveFontCacheSize=65536 \
             --disk-cache-size=8388608 \
             --media-cache-size=8388608 \
             --enable-features=StrictOriginIsolation,UseEcoQoSForBackgroundProcess,QuickIntensiveWakeUpThrottlingAfterLoading,PartitionAllocMemoryReclaimer \
             --disable-features={COMMON_DISABLE_FEATURES} \
             {COMMON_TAIL}"
        ),
        Wv2Preset::FastV8 => format!(
            "--site-per-process \
             --renderer-process-limit={renderer_limit} \
             --js-flags=\"--memory-reducer\" \
             --max-decoded-image-size-mb=32 \
             --force-gpu-mem-discardable-limit-mb=48 \
             --num-raster-threads=3 \
             --disk-cache-size=67108864 \
             --media-cache-size=33554432 \
             --enable-features=StrictOriginIsolation,UseEcoQoSForBackgroundProcess,QuickIntensiveWakeUpThrottlingAfterLoading,PartitionAllocMemoryReclaimer \
             --disable-features={COMMON_DISABLE_FEATURES} \
             {COMMON_TAIL}"
        ),
        Wv2Preset::LowRam => format!(
            "--site-per-process \
             --enable-low-end-device-mode \
             --renderer-process-limit=2 \
             --js-flags=\"--optimize-for-size --memory-reducer --max-old-space-size=384\" \
             --max-decoded-image-size-mb=12 \
             --force-gpu-mem-discardable-limit-mb=24 \
             --disable-gpu-memory-buffer-video-frames \
             --num-raster-threads=2 \
             --blink-settings=primaryFontCacheSize=65536,inactiveFontCacheSize=32768 \
             --disk-cache-size=33554432 \
             --media-cache-size=16777216 \
             --enable-features=StrictOriginIsolation,UseEcoQoSForBackgroundProcess,QuickIntensiveWakeUpThrottlingAfterLoading,PartitionAllocMemoryReclaimer \
             --disable-features={COMMON_DISABLE_FEATURES} \
             {COMMON_TAIL}"
        ),
        Wv2Preset::InprocGpu => format!(
            "--site-per-process \
             --in-process-gpu \
             --renderer-process-limit={renderer_limit} \
             --js-flags=\"--memory-reducer\" \
             --max-decoded-image-size-mb=32 \
             --force-gpu-mem-discardable-limit-mb=48 \
             --num-raster-threads=3 \
             --disk-cache-size=67108864 \
             --media-cache-size=33554432 \
             --enable-features=StrictOriginIsolation,UseEcoQoSForBackgroundProcess,QuickIntensiveWakeUpThrottlingAfterLoading,PartitionAllocMemoryReclaimer \
             --disable-features={COMMON_DISABLE_FEATURES} \
             {COMMON_TAIL}"
        ),
        Wv2Preset::HybridFast => format!(
            "--site-per-process \
             --in-process-gpu \
             --renderer-process-limit=2 \
             --js-flags=\"--memory-reducer\" \
             --max-decoded-image-size-mb=20 \
             --force-gpu-mem-discardable-limit-mb=32 \
             --num-raster-threads=2 \
             --blink-settings=primaryFontCacheSize=131072,inactiveFontCacheSize=65536 \
             --disk-cache-size=67108864 \
             --media-cache-size=33554432 \
             --enable-features=StrictOriginIsolation,UseEcoQoSForBackgroundProcess,QuickIntensiveWakeUpThrottlingAfterLoading,PartitionAllocMemoryReclaimer \
             --disable-features={COMMON_DISABLE_FEATURES} \
             {COMMON_TAIL}"
        ),
    };

    let extra = sanitize_extra_args(extra_raw);
    if !extra.is_empty() {
        args.push(' ');
        args.push_str(&extra);
    }
    args
}

#[derive(Debug)]
pub enum WvEvent {
    EnvReady(Result<ICoreWebView2Environment, String>),
    ControllerReady {
        tab_id: u64,
        url: String,
        result: Result<ICoreWebView2Controller, String>,
    },
    StandbyReady(Result<ICoreWebView2Controller, String>),
    UrlChanged {
        tab_id: u64,
        url: String,
    },
    TitleChanged {
        tab_id: u64,
        title: String,
    },
    Loading {
        tab_id: u64,
        loading: bool,
    },
    NewTab(String),
    AudioChanged {
        tab_id: u64,
        playing: bool,
    },
    Suspended {
        tab_id: u64,
        ok: bool,
    },
    ExtensionLoaded {
        name: String,
        id: String,
        dir: String,
    },
    ExtensionError(String),
    ExtUiControllerReady {
        result: Result<ICoreWebView2Controller, String>,
        url: String,
        title: String,
    },
    ExtUiResize {
        w: i32,
        h: i32,
    },
    ExtReloadActive,
    InstallStoreUrl(String),
    GoogleSessionChecked(bool),
    ScriptResult {
        tag: String,
        json: String,
    },
    AccelKey {
        vk: u32,
        ctrl: bool,
        shift: bool,
        alt: bool,
    },
    ProcessFailed {
        tab_id: u64,
        out_of_memory: bool,
        browser_exited: bool,
    },
}

fn rect_eq(a: RECT, b: RECT) -> bool {
    a.left == b.left && a.top == b.top && a.right == b.right && a.bottom == b.bottom
}

fn should_forward_accel(vk: u32, ctrl: bool, shift: bool, alt: bool) -> bool {
    matches!(vk, 0x74 | 0x75 | 0x7B)
        || (ctrl
            && matches!(
                vk,
                0x20 | 0x4D | 0x53 | 0x54 | 0x57 | 0x4B | 0x4C | 0x52 | 0x48 | 0x42 | 0x4A
                    | 0x09 | 0x45 | 0x49 | 0xBB | 0x6B | 0xBD | 0x6D | 0x30 | 0x60 | 0x31..=0x39
            ))
        || (ctrl && shift && matches!(vk, 0x50 | 0x44 | 0x52 | 0x25 | 0x27))
        || (alt && matches!(vk, 0x25 | 0x27 | 0x44 | 0x31..=0x39))
}

fn is_google_domain(url: &str) -> bool {
    let Some(h) = adblock::host_from_url(url) else {
        return false;
    };
    h == "google.com"
        || h.ends_with(".google.com")
        || h == "youtube.com"
        || h.ends_with(".youtube.com")
}

fn adblock_patterns() -> &'static [String] {
    static PATS: OnceLock<Vec<String>> = OnceLock::new();
    PATS.get_or_init(adblock::blocked_filter_patterns).as_slice()
}

fn cdp_blocked_urls_json() -> &'static HSTRING {
    static JSON: OnceLock<HSTRING> = OnceLock::new();
    JSON.get_or_init(|| {
        let pats = adblock::blocked_cdp_patterns();
        let mut s = String::with_capacity(pats.len() * 32 + 16);
        s.push_str("{\"urls\":[");
        for (i, p) in pats.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str(&json_escape_str(p));
        }
        s.push_str("]}");
        HSTRING::from(s)
    })
}

fn map_wv2_process_kind(kind: COREWEBVIEW2_PROCESS_KIND) -> memopt::ProcRole {
    match kind {
        COREWEBVIEW2_PROCESS_KIND_BROWSER => memopt::ProcRole::Browser,
        COREWEBVIEW2_PROCESS_KIND_GPU => memopt::ProcRole::Gpu,
        COREWEBVIEW2_PROCESS_KIND_RENDERER => memopt::ProcRole::Renderer,
        COREWEBVIEW2_PROCESS_KIND_UTILITY => memopt::ProcRole::Utility,
        COREWEBVIEW2_PROCESS_KIND_SANDBOX_HELPER => memopt::ProcRole::Crashpad,
        _ => memopt::ProcRole::Utility,
    }
}

unsafe fn set_default_bg(ctrl: &ICoreWebView2Controller, dark: bool) {
    unsafe {
        if let Ok(c2) = ctrl.cast::<ICoreWebView2Controller2>() {
            let color = if dark {
                COREWEBVIEW2_COLOR {
                    A: 255,
                    R: 0x10,
                    G: 0x12,
                    B: 0x18,
                }
            } else {
                COREWEBVIEW2_COLOR {
                    A: 255,
                    R: 0xF8,
                    G: 0xF9,
                    B: 0xFC,
                }
            };
            let _ = c2.SetDefaultBackgroundColor(color);
        }
    }
}

pub(super) fn check_google_cookies_on(webview: &ICoreWebView2, tx: &Sender<WvEvent>) {
    unsafe {
        let Ok(wv2) = webview.cast::<ICoreWebView2_2>() else {
            return;
        };
        let Ok(cm) = wv2.CookieManager() else {
            return;
        };
        let tx_c = tx.clone();
        let h = GetCookiesCompletedHandler::create(Box::new(move |hr, list| {
            let mut found = false;
            if hr.is_ok() {
                if let Some(list) = list {
                    let mut cnt = 0u32;
                    if list.Count(&mut cnt).is_ok() {
                        for i in 0..cnt {
                            if let Ok(c) = list.GetValueAtIndex(i) {
                                let mut np = PWSTR::null();
                                if c.Name(&mut np).is_ok() {
                                    let cname = take_pwstr(np);
                                    if matches!(
                                        cname.as_str(),
                                        "SID"
                                            | "HSID"
                                            | "SSID"
                                            | "SAPISID"
                                            | "__Secure-1PSID"
                                            | "__Secure-3PSID"
                                    ) {
                                        found = true;
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            let _ = tx_c.send(WvEvent::GoogleSessionChecked(found));
            Ok(())
        }));
        let _ = cm.GetCookies(w!("https://accounts.google.com"), &h);
    }
}

unsafe fn apply_cdp_adblock(
    webview: &ICoreWebView2,
    enable_global: bool,
    page_host: &str,
    cdp_net_enabled: &AtomicBool,
    cdp_lf_subscribed: &AtomicBool,
    counter: &Arc<AtomicU64>,
) {
    let active = enable_global && (page_host.is_empty() || !adblock::is_shield_disabled(page_host));
    unsafe {
        if active {
            if !cdp_net_enabled.swap(true, Ordering::AcqRel) {
                if !cdp_lf_subscribed.swap(true, Ordering::AcqRel) {
                    if let Ok(recv) =
                        webview.GetDevToolsProtocolEventReceiver(w!("Network.loadingFailed"))
                    {
                        let c = counter.clone();
                        let mut tok = 0i64;
                        let _ = recv.add_DevToolsProtocolEventReceived(
                            &DevToolsProtocolEventReceivedEventHandler::create(Box::new(
                                move |_, args| {
                                    if let Some(args) = args {
                                        let mut p = PWSTR::null();
                                        if args.ParameterObjectAsJson(&mut p).is_ok() {
                                            let json = take_pwstr(p);
                                            if json.contains("\"inspector\"") {
                                                c.fetch_add(1, Ordering::Relaxed);
                                            }
                                        }
                                    }
                                    Ok(())
                                },
                            )),
                            &mut tok,
                        );
                    }
                }
                let h_en =
                    CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
                // Zero-buffer Network.enable: Chromium allocates 0 B for response bodies vs 10 MB default.
                let _ = webview.CallDevToolsProtocolMethod(
                    w!("Network.enable"),
                    w!("{\"maxTotalBufferSize\":0,\"maxResourceBufferSize\":0,\"maxPostDataSize\":0}"),
                    &h_en,
                );
            }
            let h_blk = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
            let payload = cdp_blocked_urls_json();
            let _ = webview.CallDevToolsProtocolMethod(
                w!("Network.setBlockedURLs"),
                PCWSTR(payload.as_ptr()),
                &h_blk,
            );
        } else if cdp_net_enabled.swap(false, Ordering::AcqRel) {
            let h_blk = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
            let _ = webview.CallDevToolsProtocolMethod(
                w!("Network.setBlockedURLs"),
                w!("{\"urls\":[]}"),
                &h_blk,
            );
            let h_dis = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
            let _ = webview.CallDevToolsProtocolMethod(w!("Network.disable"), w!("{}"), &h_dis);
        }
    }
}

unsafe fn attach_adblock_filter(
    env: &ICoreWebView2Environment,
    webview: &ICoreWebView2,
    flag: Arc<AtomicBool>,
    counter: Arc<AtomicU64>,
    page_host: Arc<RwLock<String>>,
) -> Option<i64> {
    unsafe {
        for pat in adblock_patterns() {
            let hp = HSTRING::from(pat.as_str());
            let _ = webview.AddWebResourceRequestedFilter(
                PCWSTR(hp.as_ptr()),
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
            );
        }
        let env_clone = env.clone();
        let mut tok = 0i64;
        let ok = webview.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                if !flag.load(Ordering::Relaxed) {
                    return Ok(());
                }
                let Some(args) = args else {
                    return Ok(());
                };
                let mut ctx = COREWEBVIEW2_WEB_RESOURCE_CONTEXT::default();
                if args.ResourceContext(&mut ctx).is_ok()
                    && ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT
                {
                    return Ok(());
                }
                if let Ok(req) = args.Request() {
                    let mut p = PWSTR::null();
                    if req.Uri(&mut p).is_ok() {
                        let uri = take_pwstr(p);
                        let host = page_host.read().ok().map(|g| g.clone()).unwrap_or_default();
                        if adblock::should_block_resource_for_page(&uri, &host) {
                            if let Ok(resp) = env_clone.CreateWebResourceResponse(
                                None,
                                204,
                                w!("No Content"),
                                w!(""),
                            ) {
                                let _ = args.SetResponse(&resp);
                                counter.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                }
                Ok(())
            })),
            &mut tok,
        );
        if ok.is_ok() { Some(tok) } else { None }
    }
}

unsafe fn detach_adblock_filter(webview: &ICoreWebView2, token: i64) {
    unsafe {
        let _ = webview.remove_WebResourceRequested(token);
        for pat in adblock_patterns() {
            let hp = HSTRING::from(pat.as_str());
            let _ = webview.RemoveWebResourceRequestedFilter(
                PCWSTR(hp.as_ptr()),
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
            );
        }
    }
}

pub(super) struct WvTab {
    controller: ICoreWebView2Controller,
    webview: ICoreWebView2,
    visible: bool,
    suspended: bool,
    playing_audio: bool,
    keep_awake: bool,
    muted: bool,
    hidden_since: Option<Instant>,
    page_host: Arc<RwLock<String>>,
    adblock_token: Mutex<Option<i64>>,
    cdp_net_enabled: Arc<AtomicBool>,
    cdp_lf_subscribed: Arc<AtomicBool>,
}

pub struct WebViewManager {
    pub(super) parent: HWND,
    pub(super) tx: Sender<WvEvent>,
    pub(super) staged_tx: Sender<Vec<(String, String)>>,
    pub(super) staged_rx: Receiver<Vec<(String, String)>>,
    pub(super) env: Option<ICoreWebView2Environment>,
    env_creating: bool,
    pending: Vec<(u64, String, bool)>,
    pub(super) tabs: HashMap<u64, WvTab>,
    standby: Option<(ICoreWebView2Controller, ICoreWebView2)>,
    standby_creating: bool,
    pro_roles_cache: Arc<Mutex<Vec<(u32, memopt::ProcRole)>>>,
    bounds: RECT,
    active_tab: Option<u64>,
    pub(super) extensions_booted: bool,
    extensions_enabled_in_env: bool,
    preset: Wv2Preset,
    adblock_mode: AdblockMode,
    boot_origin: Instant,
    pub env_req_ms: u64,
    pub env_ready_ms: u64,
    pub ctrl_ready_ms: u64,
    pub nav_start_ms: u64,
    pub nav_done_ms: u64,
    pub loaded_extensions: Vec<(String, String)>,
    pub ext_dir_ids: HashMap<String, String>,
    pub(super) ext_ui_hwnd: SYS_HWND,
    pub(super) ext_ui_hwnd_atomic: Arc<AtomicIsize>,
    pub(super) ext_ui_origin: Arc<Mutex<String>>,
    pub(super) ext_ui_ctrl: Option<ICoreWebView2Controller>,
    pub(super) ext_ui_wv: Option<ICoreWebView2>,
    pub(super) pending_ext_ui: Option<(String, bool, (i32, i32), i32)>,
    pub(super) last_active_tab_info: (String, String),
    pub(super) ext_ui_anchor: (i32, i32),
    pub(super) ext_ui_dpi: i32,
    pub(super) ext_ui_is_options: Arc<AtomicBool>,
    google_email_hint: Arc<Mutex<String>>,
    pub dark_ui: bool,
    pub adblock_enabled: Arc<AtomicBool>,
    pub adblock_hits: Arc<AtomicU64>,
    pub realtime_compress: bool,
    suspend_after: Duration,
    discard_after: Duration,
    pub suspended_count: u64,
    pub discarded_count: u64,
    pub last_ext_marker: String,
}

impl WebViewManager {
    pub fn new(
        parent_raw: *mut std::ffi::c_void,
        tx: Sender<WvEvent>,
        adblock_on: bool,
        realtime_compress: bool,
    ) -> Self {
        let (staged_tx, staged_rx) = channel();
        let preset = Wv2Preset::from_env();
        let adblock_mode = AdblockMode::from_env();
        let (suspend_s, discard_s) = if preset == Wv2Preset::HybridFast {
            (5, 30)
        } else {
            (10, 60)
        };
        Self {
            parent: HWND(parent_raw),
            tx,
            staged_tx,
            staged_rx,
            env: None,
            env_creating: false,
            pending: Vec::new(),
            tabs: HashMap::new(),
            standby: None,
            standby_creating: false,
            pro_roles_cache: Arc::new(Mutex::new(Vec::new())),
            bounds: RECT {
                left: 0,
                top: 98,
                right: 1280,
                bottom: 800,
            },
            active_tab: None,
            extensions_booted: false,
            extensions_enabled_in_env: false,
            preset,
            adblock_mode,
            boot_origin: Instant::now(),
            env_req_ms: 0,
            env_ready_ms: 0,
            ctrl_ready_ms: 0,
            nav_start_ms: 0,
            nav_done_ms: 0,
            loaded_extensions: Vec::new(),
            ext_dir_ids: HashMap::new(),
            ext_ui_hwnd: std::ptr::null_mut(),
            ext_ui_hwnd_atomic: Arc::new(AtomicIsize::new(0)),
            ext_ui_origin: Arc::new(Mutex::new(String::new())),
            ext_ui_ctrl: None,
            ext_ui_wv: None,
            pending_ext_ui: None,
            last_active_tab_info: (String::new(), String::new()),
            ext_ui_anchor: (0, 0),
            ext_ui_dpi: 96,
            ext_ui_is_options: Arc::new(AtomicBool::new(false)),
            google_email_hint: Arc::new(Mutex::new(String::new())),
            dark_ui: true,
            adblock_enabled: Arc::new(AtomicBool::new(adblock_on)),
            adblock_hits: Arc::new(AtomicU64::new(0)),
            realtime_compress,
            suspend_after: Duration::from_secs(suspend_s),
            discard_after: Duration::from_secs(discard_s),
            suspended_count: 0,
            discarded_count: 0,
            last_ext_marker: String::new(),
        }
    }

    /// Attaches the Win32 host HWND after an early `prewarm_env()` call made prior to `CreateWindowExW`.
    #[allow(dead_code)]
    pub fn set_parent_hwnd(&mut self, parent_raw: *mut std::ffi::c_void) {
        self.parent = HWND(parent_raw);
        if !self.parent.0.is_null() {
            if let Some(env) = self.env.clone() {
                let queued = std::mem::take(&mut self.pending);
                for (tid, url, _activate) in queued {
                    self.spawn_controller(&env, tid, url);
                }
            }
        }
    }

    pub fn extensions_enabled_in_env(&self) -> bool {
        self.extensions_enabled_in_env
    }

    #[allow(dead_code)]
    pub fn active_preset(&self) -> &'static str {
        self.preset.as_str()
    }

    pub fn mark_nav_done(&mut self) {
        if self.nav_done_ms == 0 {
            self.nav_done_ms = self.boot_origin.elapsed().as_millis() as u64;
        }
    }

    pub fn set_google_email_hint(&self, email: &str) {
        if let Ok(mut g) = self.google_email_hint.lock() {
            if email.contains('@') {
                *g = email.trim().to_string();
            } else {
                g.clear();
            }
        }
    }

    pub fn check_google_session(&self) {
        if let Some(t) = self.tabs.values().next() {
            check_google_cookies_on(&t.webview, &self.tx);
        }
    }

    pub fn is_booted(&self) -> bool {
        self.env.is_some() || self.env_creating
    }

    pub fn active_pro_count(&self) -> usize {
        self.tabs.len()
    }

    /// Returns cached WebView2 PIDs & roles from `ICoreWebView2Environment13::GetProcessExtendedInfos`.
    /// Returns `None` if unavailable on this runtime or not yet populated.
    #[allow(dead_code)]
    pub fn pro_process_pids(&self) -> Option<Vec<(u32, memopt::ProcRole)>> {
        let guard = self.pro_roles_cache.lock().ok()?;
        if guard.is_empty() {
            None
        } else {
            Some(guard.clone())
        }
    }

    /// Asynchronously refreshes WebView2 subprocess PIDs/roles via `Environment13`.
    pub fn refresh_pro_process_infos(&self) {
        let Some(env) = self.env.as_ref() else {
            return;
        };
        unsafe {
            let Ok(env13) = env.cast::<ICoreWebView2Environment13>() else {
                return;
            };
            let cache = self.pro_roles_cache.clone();
            let handler = GetProcessExtendedInfosCompletedHandler::create(Box::new(
                move |hr, list| {
                    if hr.is_err() {
                        return Ok(());
                    }
                    let Some(list) = list else {
                        return Ok(());
                    };
                    let mut count = 0u32;
                    if list.Count(&mut count).is_err() {
                        return Ok(());
                    }
                    let mut next = Vec::with_capacity(count as usize);
                    for i in 0..count {
                        let Ok(ext) = list.GetValueAtIndex(i) else {
                            continue;
                        };
                        let Ok(info) = ext.ProcessInfo() else {
                            continue;
                        };
                        let mut pid = 0i32;
                        let mut kind = COREWEBVIEW2_PROCESS_KIND::default();
                        if info.ProcessId(&mut pid).is_ok()
                            && pid > 0
                            && info.Kind(&mut kind).is_ok()
                        {
                            next.push((pid as u32, map_wv2_process_kind(kind)));
                        }
                    }
                    if let Ok(mut g) = cache.lock() {
                        *g = next;
                    }
                    Ok(())
                },
            ));
            let _ = env13.GetProcessExtendedInfos(&handler);
        }
    }

    fn sync_adblock_for_tab(&self, t: &WvTab) {
        let on = self.adblock_enabled.load(Ordering::Relaxed);
        match self.adblock_mode {
            AdblockMode::Cdp => {
                let host = t.page_host.read().ok().map(|g| g.clone()).unwrap_or_default();
                unsafe {
                    apply_cdp_adblock(
                        &t.webview,
                        on,
                        &host,
                        &t.cdp_net_enabled,
                        &t.cdp_lf_subscribed,
                        &self.adblock_hits,
                    );
                }
            }
            AdblockMode::Legacy => {
                let Ok(mut tok_slot) = t.adblock_token.lock() else {
                    return;
                };
                if on && tok_slot.is_none() {
                    if let Some(env) = self.env.as_ref() {
                        *tok_slot = unsafe {
                            attach_adblock_filter(
                                env,
                                &t.webview,
                                self.adblock_enabled.clone(),
                                self.adblock_hits.clone(),
                                t.page_host.clone(),
                            )
                        };
                    }
                } else if !on {
                    if let Some(tok) = tok_slot.take() {
                        unsafe { detach_adblock_filter(&t.webview, tok) };
                    }
                }
            }
        }
    }

    /// Dynamically toggles native CDP `Network.setBlockedURLs` (or legacy filters) across live tabs.
    pub fn set_adblock(&self, on: bool) {
        self.adblock_enabled.store(on, Ordering::Relaxed);
        for t in self.tabs.values() {
            self.sync_adblock_for_tab(t);
        }
    }

    pub fn set_shield_disabled_hosts(&self, hosts: &[String]) {
        adblock::set_shield_disabled_hosts(hosts);
        if self.adblock_mode == AdblockMode::Cdp {
            for t in self.tabs.values() {
                self.sync_adblock_for_tab(t);
            }
        }
    }

    #[allow(dead_code)]
    pub fn set_site_shield_off(&self, host: &str, off: bool) {
        adblock::set_site_shield_off(host, off);
        if self.adblock_mode == AdblockMode::Cdp {
            for t in self.tabs.values() {
                self.sync_adblock_for_tab(t);
            }
        }
    }

    #[allow(dead_code)]
    pub fn is_shield_disabled(&self, host: &str) -> bool {
        adblock::is_shield_disabled(host)
    }

    #[allow(dead_code)]
    pub fn capture_site_host(url: &str) -> Option<String> {
        adblock::host_from_url(url)
    }

    pub fn set_sleep_timings(&mut self, suspend_secs: u64, discard_secs: u64) {
        let s = suspend_secs.clamp(3, 3600);
        let d = discard_secs.clamp(10, 7200).max(s);
        self.suspend_after = Duration::from_secs(s);
        self.discard_after = Duration::from_secs(d);
    }

    /// Clears all cookies stored in the WebView2 profile via `ICoreWebView2CookieManager`.
    pub fn clear_browsing_cookies(&self) -> bool {
        let Some(t) = self.tabs.values().next() else {
            return false;
        };
        unsafe {
            let Ok(wv2) = t.webview.cast::<ICoreWebView2_2>() else {
                return false;
            };
            let Ok(cm) = wv2.CookieManager() else {
                return false;
            };
            cm.DeleteAllCookies().is_ok()
        }
    }

    /// Clears the WebView2 HTTP disk/memory cache via CDP `Network.clearBrowserCache`.
    pub fn clear_browsing_cache(&self) -> bool {
        let Some(t) = self.tabs.values().next() else {
            return false;
        };
        unsafe {
            let h = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
            t.webview
                .CallDevToolsProtocolMethod(w!("Network.clearBrowserCache"), w!("{}"), &h)
                .is_ok()
        }
    }

    pub fn set_realtime_compress(&mut self, on: bool) {
        self.realtime_compress = on;
        if on {
            self.apply_realtime_compression(false);
        } else {
            for t in self.tabs.values() {
                unsafe {
                    if let Ok(wv19) = t.webview.cast::<ICoreWebView2_19>() {
                        let _ = wv19.SetMemoryUsageTargetLevel(
                            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
                        );
                    }
                }
            }
        }
    }

    pub fn close_standby(&mut self) {
        if let Some((ctrl, _wv)) = self.standby.take() {
            unsafe {
                let _ = ctrl.Close();
            }
        }
        self.standby_creating = false;
    }

    pub fn reset_after_browser_crash(&mut self) {
        self.close_standby();
        for (_, t) in self.tabs.drain() {
            unsafe {
                let _ = t.controller.Close();
            }
        }
        if let Ok(mut g) = self.pro_roles_cache.lock() {
            g.clear();
        }
        self.pending.clear();
        self.env = None;
        self.env_creating = false;
        self.active_tab = None;
        self.extensions_booted = false;
        self.extensions_enabled_in_env = false;
        self.loaded_extensions.clear();
        self.ext_dir_ids.clear();
    }

    pub fn adblock_count(&self) -> u64 {
        self.adblock_hits.load(Ordering::Relaxed)
    }

    pub fn prewarm_env(&mut self) {
        self.ensure_env();
    }

    /// Creates the WebView2 environment with strict Site Isolation (`--site-per-process` +
    /// `StrictOriginIsolation`), lazy extensions, custom crash-reporting opt-out, Fluent
    /// overlay scrollbars, and preset-driven Chromium tuning.
    pub(super) fn ensure_env(&mut self) {
        if self.env.is_some() || self.env_creating {
            return;
        }
        self.env_creating = true;
        if self.env_req_ms == 0 {
            self.env_req_ms = self.boot_origin.elapsed().as_millis() as u64;
        }

        let profile_dir = crate::json::app_dir().join("wv2_profile");
        let _ = std::fs::create_dir_all(&profile_dir);
        let user_data = HSTRING::from(profile_dir.to_string_lossy().as_ref());

        let mem = memopt::system_memory_info();
        let renderer_limit = memopt::recommended_renderer_limit(mem.total_phys_mb);
        let extra = std::env::var("LUMEN_WV2_EXTRA_ARGS").unwrap_or_default();
        let args = build_browser_args_for_preset(self.preset, renderer_limit, &extra);

        let ext_enabled = Self::has_desired_extensions();
        self.extensions_enabled_in_env = ext_enabled;

        let opts = CoreWebView2EnvironmentOptions::default();
        unsafe {
            opts.set_additional_browser_arguments(args);
            // Keep third-party verification iframes (such as Turnstile/OAuth) working cleanly
            opts.set_enable_tracking_prevention(false);
            opts.set_are_browser_extensions_enabled(ext_enabled);
            opts.set_is_custom_crash_reporting_enabled(true);
            opts.set_scroll_bar_style(COREWEBVIEW2_SCROLLBAR_STYLE_FLUENT_OVERLAY);
        }
        let env_opts: ICoreWebView2EnvironmentOptions = opts.into();

        let tx = self.tx.clone();
        let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
            move |hr, env| {
                let res = if hr.is_ok() {
                    env.ok_or_else(|| "Empty WebView2 environment".to_string())
                } else {
                    Err(format!("WebView2 startup error: {hr:?}"))
                };
                let _ = tx.send(WvEvent::EnvReady(res));
                crate::net::notify_ui();
                Ok(())
            },
        ));

        let hr = unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                PCWSTR(user_data.as_ptr()),
                &env_opts,
                &handler,
            )
        };
        if let Err(e) = hr {
            self.env_creating = false;
            let _ = self
                .tx
                .send(WvEvent::EnvReady(Err(format!("WebView2 startup failed: {e}"))));
        }
    }

    /// Pre-creates one hidden standby `ICoreWebView2Controller` after Tab 1 is alive
    /// (only on >= 4 GB RAM machines) so opening Tab 2 / Tab 3 avoids cold `CTRL` latency.
    #[allow(dead_code)]
    pub fn ensure_standby_controller(&mut self) {
        if self.standby.is_some()
            || self.standby_creating
            || self.tabs.is_empty()
            || self.parent.0.is_null()
        {
            return;
        }
        let Some(env) = self.env.clone() else {
            return;
        };
        if memopt::system_memory_info().total_phys_mb < 3800.0 {
            return;
        }
        self.standby_creating = true;
        let tx = self.tx.clone();
        let parent = self.parent;
        let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
            move |hr, ctrl| {
                let res = if hr.is_ok() {
                    ctrl.ok_or_else(|| "Empty standby WebView2 controller".to_string())
                } else {
                    Err(format!("Standby controller error: {hr:?}"))
                };
                let _ = tx.send(WvEvent::StandbyReady(res));
                crate::net::notify_ui();
                Ok(())
            },
        ));
        unsafe {
            if env.CreateCoreWebView2Controller(parent, &handler).is_err() {
                self.standby_creating = false;
            }
        }
    }

    /// Stores a warmed standby controller (or adopts it immediately if a tab is queued).
    #[allow(dead_code)]
    pub fn on_standby_ready(&mut self, res: Result<ICoreWebView2Controller, String>) {
        self.standby_creating = false;
        let Ok(ctrl) = res else {
            return;
        };
        unsafe {
            let _ = ctrl.SetIsVisible(false);
            set_default_bg(&ctrl, self.dark_ui);
        }
        let Ok(wv) = (unsafe { ctrl.CoreWebView2() }) else {
            unsafe {
                let _ = ctrl.Close();
            }
            return;
        };
        if let Some((tab_id, url, _activate)) = self.pending.first().cloned() {
            self.pending.remove(0);
            let _ = self.attach_tab_controller(tab_id, url, ctrl, wv);
            return;
        }
        if self.standby.is_none() {
            self.standby = Some((ctrl, wv));
        } else {
            unsafe {
                let _ = ctrl.Close();
            }
        }
    }

    pub fn open_or_navigate(&mut self, tab_id: u64, url: &str, bounds: RECT) {
        self.bounds = bounds;
        self.active_tab = Some(tab_id);
        if self.tabs.contains_key(&tab_id) {
            self.wake_tab_internal(tab_id);
            let enable_global = self.adblock_enabled.load(Ordering::Relaxed);
            if let Some(t) = self.tabs.get(&tab_id) {
                let next_host = adblock::host_from_url(url).unwrap_or_default();
                if !next_host.is_empty() {
                    if let Ok(mut g) = t.page_host.write() {
                        *g = next_host.clone();
                    }
                }
                if self.adblock_mode == AdblockMode::Cdp {
                    unsafe {
                        apply_cdp_adblock(
                            &t.webview,
                            enable_global,
                            &next_host,
                            &t.cdp_net_enabled,
                            &t.cdp_lf_subscribed,
                            &self.adblock_hits,
                        );
                    }
                }
                let u = HSTRING::from(url);
                unsafe {
                    let _ = t.webview.Navigate(PCWSTR(u.as_ptr()));
                }
            }
            self.sync_visibility(Some(tab_id));
            return;
        }
        if let Some(p) = self.pending.iter_mut().find(|(id, _, _)| *id == tab_id) {
            p.1 = url.to_string();
            p.2 = true;
            return;
        }
        if let Some((ctrl, wv)) = self.standby.take() {
            let _ = self.attach_tab_controller(tab_id, url.to_string(), ctrl, wv);
            return;
        }
        if let Some(env) = self.env.clone() {
            self.spawn_controller(&env, tab_id, url.to_string());
        } else {
            self.pending.push((tab_id, url.to_string(), true));
            self.ensure_env();
        }
    }

    /// Spawns a Pro tab controller hidden in the background without changing `active_tab`.
    #[allow(dead_code)]
    pub fn open_background_tab(&mut self, tab_id: u64, url: &str) {
        if self.tabs.contains_key(&tab_id)
            || self.pending.iter().any(|(id, _, _)| *id == tab_id)
        {
            return;
        }
        if let Some((ctrl, wv)) = self.standby.take() {
            let _ = self.attach_tab_controller(tab_id, url.to_string(), ctrl, wv);
            return;
        }
        if let Some(env) = self.env.clone() {
            self.spawn_controller(&env, tab_id, url.to_string());
        } else {
            self.pending.push((tab_id, url.to_string(), false));
            self.ensure_env();
        }
    }

    fn spawn_controller(&self, env: &ICoreWebView2Environment, tab_id: u64, url: String) {
        let tx = self.tx.clone();
        let parent = self.parent;
        let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
            move |hr, ctrl| {
                let res = if hr.is_ok() {
                    ctrl.ok_or_else(|| "Empty WebView2 controller".to_string())
                } else {
                    Err(format!("Controller error: {hr:?}"))
                };
                let _ = tx.send(WvEvent::ControllerReady {
                    tab_id,
                    url: url.clone(),
                    result: res,
                });
                crate::net::notify_ui();
                Ok(())
            },
        ));
        unsafe {
            let _ = env.CreateCoreWebView2Controller(parent, &handler);
        }
    }

    pub fn on_env_ready(&mut self, res: Result<ICoreWebView2Environment, String>) -> Option<String> {
        self.env_creating = false;
        match res {
            Ok(env) => {
                if self.env_ready_ms == 0 {
                    self.env_ready_ms = self.boot_origin.elapsed().as_millis() as u64;
                }
                self.env = Some(env.clone());
                self.refresh_pro_process_infos();
                let queued = std::mem::take(&mut self.pending);
                let has_queued = !queued.is_empty();
                if !self.parent.0.is_null() {
                    for (tid, url, _activate) in queued {
                        self.spawn_controller(&env, tid, url);
                    }
                } else {
                    self.pending = queued;
                }
                if !has_queued {
                    if let Some((dir, opts, anchor, dpi)) = self.pending_ext_ui.clone() {
                        let (tu, tt) = self.last_active_tab_info.clone();
                        let _ = self.open_extension_ui(&dir, opts, anchor, dpi, (&tu, &tt));
                    }
                }
                None
            }
            Err(e) => {
                self.pending.clear();
                self.pending_ext_ui = None;
                Some(e)
            }
        }
    }

    pub fn on_controller_ready(
        &mut self,
        tab_id: u64,
        url: String,
        res: Result<ICoreWebView2Controller, String>,
    ) -> Option<String> {
        if self.ctrl_ready_ms == 0 {
            self.ctrl_ready_ms = self.boot_origin.elapsed().as_millis() as u64;
        }
        let ctrl = match res {
            Ok(c) => c,
            Err(e) => return Some(e),
        };
        let webview = match unsafe { ctrl.CoreWebView2() } {
            Ok(w) => w,
            Err(e) => return Some(format!("CoreWebView2 error: {e}")),
        };
        self.attach_tab_controller(tab_id, url, ctrl, webview)
    }

    fn attach_tab_controller(
        &mut self,
        tab_id: u64,
        url: String,
        ctrl: ICoreWebView2Controller,
        webview: ICoreWebView2,
    ) -> Option<String> {
        let initial_host = adblock::host_from_url(&url).unwrap_or_default();
        let page_host = Arc::new(RwLock::new(initial_host.clone()));
        let cdp_net_enabled = Arc::new(AtomicBool::new(false));
        let cdp_lf_subscribed = Arc::new(AtomicBool::new(false));
        let mut adblock_token: Option<i64> = None;
        let vis = self.active_tab == Some(tab_id);

        unsafe {
            set_default_bg(&ctrl, self.dark_ui);
            let _ = ctrl.SetBounds(self.bounds);
            let _ = ctrl.SetIsVisible(vis);

            if let Ok(settings) = webview.Settings() {
                let _ = settings.SetAreDevToolsEnabled(true);
                let _ = settings.SetAreDefaultContextMenusEnabled(true);
                let _ = settings.SetIsStatusBarEnabled(true);
                let _ = settings.SetIsZoomControlEnabled(true);
                let _ = settings.SetIsBuiltInErrorPageEnabled(true);
                if let Ok(s4) = settings.cast::<ICoreWebView2Settings4>() {
                    let _ = s4.SetIsPasswordAutosaveEnabled(false);
                    let _ = s4.SetIsGeneralAutofillEnabled(false);
                }
            }

            // Security guards MUST register before Navigate starts.
            let tx3 = self.tx.clone();
            let host_nav = page_host.clone();
            let adblock_flag_nav = self.adblock_enabled.clone();
            let adblock_hits_nav = self.adblock_hits.clone();
            let cdp_net_nav = cdp_net_enabled.clone();
            let cdp_lf_nav = cdp_lf_subscribed.clone();
            let adblock_mode = self.adblock_mode;
            let mut tok = 0i64;
            let _ = webview.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |wv, args| {
                    if let Some(args) = args {
                        let mut up = PWSTR::null();
                        if args.Uri(&mut up).is_ok() {
                            let target = take_pwstr(up);
                            if !security::is_safe_webview_nav(&target, true) {
                                let _ = args.SetCancel(true);
                                let _ = tx3.send(WvEvent::ExtensionError(format!(
                                    "BLOCKED: unsafe navigation target ({target})"
                                )));
                                crate::net::notify_ui();
                                return Ok(());
                            }
                            if let Some(h) = adblock::host_from_url(&target) {
                                let changed = host_nav
                                    .write()
                                    .ok()
                                    .is_some_and(|mut g| {
                                        if *g != h {
                                            *g = h.clone();
                                            true
                                        } else {
                                            false
                                        }
                                    });
                                if changed && adblock_mode == AdblockMode::Cdp {
                                    if let Some(wv) = wv {
                                        apply_cdp_adblock(
                                            &wv,
                                            adblock_flag_nav.load(Ordering::Relaxed),
                                            &h,
                                            &cdp_net_nav,
                                            &cdp_lf_nav,
                                            &adblock_hits_nav,
                                        );
                                    }
                                }
                            }
                        }
                    }
                    let _ = tx3.send(WvEvent::Loading {
                        tab_id,
                        loading: true,
                    });
                    crate::net::notify_ui();
                    Ok(())
                })),
                &mut tok,
            );
            let _ = webview.add_FrameNavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        let mut up = PWSTR::null();
                        if args.Uri(&mut up).is_ok() {
                            let target = take_pwstr(up);
                            if !security::is_safe_webview_nav(&target, false) {
                                let _ = args.SetCancel(true);
                            }
                        }
                    }
                    Ok(())
                })),
                &mut tok,
            );
            let _ = webview.add_PermissionRequested(
                &PermissionRequestedEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        let mut kind = Default::default();
                        if args.PermissionKind(&mut kind).is_ok()
                            && matches!(
                                kind,
                                COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ
                                    | COREWEBVIEW2_PERMISSION_KIND_LOCAL_FONTS
                                    | COREWEBVIEW2_PERMISSION_KIND_FILE_READ_WRITE
                                    | COREWEBVIEW2_PERMISSION_KIND_OTHER_SENSORS
                                    | COREWEBVIEW2_PERMISSION_KIND_MIDI_SYSTEM_EXCLUSIVE_MESSAGES
                                    | COREWEBVIEW2_PERMISSION_KIND_MULTIPLE_AUTOMATIC_DOWNLOADS
                                    | COREWEBVIEW2_PERMISSION_KIND_WINDOW_MANAGEMENT
                            )
                        {
                            let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY);
                        }
                    }
                    Ok(())
                })),
                &mut tok,
            );

            // Queue native CDP Network.setBlockedURLs BEFORE Navigate (only 2 IPC calls total!)
            // so first-wave ads/trackers never race ahead.
            if self.adblock_mode == AdblockMode::Cdp && self.adblock_enabled.load(Ordering::Relaxed)
            {
                apply_cdp_adblock(
                    &webview,
                    true,
                    &initial_host,
                    &cdp_net_enabled,
                    &cdp_lf_subscribed,
                    &self.adblock_hits,
                );
            }

            // Navigate immediately so DNS + TCP + TLS + GET overlaps remaining handler setup.
            let nav_u = HSTRING::from(url.as_str());
            let _ = webview.Navigate(PCWSTR(nav_u.as_ptr()));
            if self.nav_start_ms == 0 {
                self.nav_start_ms = self.boot_origin.elapsed().as_millis() as u64;
            }

            // Legacy filter loop kept strictly for LUMEN_ADBLOCK_MODE=legacy A/B comparison.
            if self.adblock_mode == AdblockMode::Legacy
                && self.adblock_enabled.load(Ordering::Relaxed)
            {
                if let Some(env_ref) = self.env.as_ref() {
                    adblock_token = attach_adblock_filter(
                        env_ref,
                        &webview,
                        self.adblock_enabled.clone(),
                        self.adblock_hits.clone(),
                        page_host.clone(),
                    );
                }
            }

            // SourceChanged
            let tx1 = self.tx.clone();
            let host_src = page_host.clone();
            let adblock_flag_src = self.adblock_enabled.clone();
            let adblock_hits_src = self.adblock_hits.clone();
            let cdp_net_src = cdp_net_enabled.clone();
            let cdp_lf_src = cdp_lf_subscribed.clone();
            let _ = webview.add_SourceChanged(
                &SourceChangedEventHandler::create(Box::new(move |wv, _| {
                    if let Some(wv) = wv {
                        let mut p = PWSTR::null();
                        if wv.Source(&mut p).is_ok() {
                            let s = take_pwstr(p);
                            if let Some(h) = adblock::host_from_url(&s) {
                                let changed = host_src
                                    .write()
                                    .ok()
                                    .is_some_and(|mut g| {
                                        if *g != h {
                                            *g = h.clone();
                                            true
                                        } else {
                                            false
                                        }
                                    });
                                if changed && adblock_mode == AdblockMode::Cdp {
                                    apply_cdp_adblock(
                                        &wv,
                                        adblock_flag_src.load(Ordering::Relaxed),
                                        &h,
                                        &cdp_net_src,
                                        &cdp_lf_src,
                                        &adblock_hits_src,
                                    );
                                }
                            }
                            let _ = tx1.send(WvEvent::UrlChanged { tab_id, url: s });
                            crate::net::notify_ui();
                        }
                    }
                    Ok(())
                })),
                &mut tok,
            );

            // DocumentTitleChanged
            let tx2 = self.tx.clone();
            let _ = webview.add_DocumentTitleChanged(
                &DocumentTitleChangedEventHandler::create(Box::new(move |wv, _| {
                    if let Some(wv) = wv {
                        let mut p = PWSTR::null();
                        if wv.DocumentTitle(&mut p).is_ok() {
                            let s = take_pwstr(p);
                            let _ = tx2.send(WvEvent::TitleChanged { tab_id, title: s });
                            crate::net::notify_ui();
                        }
                    }
                    Ok(())
                })),
                &mut tok,
            );

            // NavigationCompleted
            let tx4 = self.tx.clone();
            let hint_nav = self.google_email_hint.clone();
            let _ = webview.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |wv, _| {
                    let _ = tx4.send(WvEvent::Loading {
                        tab_id,
                        loading: false,
                    });
                    crate::net::notify_ui();
                    if let Some(wv) = wv {
                        let mut sp = PWSTR::null();
                        let src = if wv.Source(&mut sp).is_ok() {
                            take_pwstr(sp)
                        } else {
                            String::new()
                        };

                        if src.starts_with("https://accounts.google.com/") {
                            let hint = hint_nav.lock().ok().map(|g| g.clone()).unwrap_or_default();
                            if hint.contains('@') {
                                let esc = json_escape_str(&hint);
                                let fill = format!(
                                    "(function(){{try{{var e={esc};var i=document.querySelector('input[type=\"email\"],#identifierId');if(i&&!i.value){{i.focus();i.value=e;i.dispatchEvent(new Event('input',{{bubbles:true}}));i.dispatchEvent(new Event('change',{{bubbles:true}}));}}}}catch(x){{}}}})();"
                                );
                                let fh = HSTRING::from(fill);
                                let cb = ExecuteScriptCompletedHandler::create(Box::new(|_, _| Ok(())));
                                let _ = wv.ExecuteScript(PCWSTR(fh.as_ptr()), &cb);
                            }
                        }

                        if src.contains("chromewebstore.google.com")
                            || src.contains("chrome.google.com/webstore")
                            || src.contains("addons.mozilla.org")
                        {
                            let store_js = w!("(function(){if(window.__lumenStoreHook)return;window.__lumenStoreHook=1;document.addEventListener('click',function(ev){try{var el=ev.target&&ev.target.closest?ev.target.closest('button,a'):null;if(!el)return;var href=el.getAttribute('href')||'';var txt=(el.innerText||'').toLowerCase();var isXpi=/\\.xpi(\\?|$)/i.test(href);var isDetail=/\\/detail\\/|\\/addon\\//.test(location.pathname);var isAdd=txt.indexOf('add to')>=0||txt.indexOf('install')>=0;if(isXpi||(isDetail&&isAdd)){ev.preventDefault();ev.stopPropagation();if(window.chrome&&window.chrome.webview)window.chrome.webview.postMessage('lumen_install_ext:'+(isXpi?el.href:location.href));}}catch(e){}},true);})();");
                            let cb = ExecuteScriptCompletedHandler::create(Box::new(|_, _| Ok(())));
                            let _ = wv.ExecuteScript(store_js, &cb);
                        }

                        if is_google_domain(&src) {
                            check_google_cookies_on(&wv, &tx4);
                        }
                    }
                    Ok(())
                })),
                &mut tok,
            );

            // Intercept Chrome/Firefox .crx/.xpi downloads strictly from verified stores/CDNs
            if let Ok(wv4) = webview.cast::<ICoreWebView2_4>() {
                let tx_dl = self.tx.clone();
                let _ = wv4.add_DownloadStarting(
                    &DownloadStartingEventHandler::create(Box::new(move |wv, args| {
                        if let Some(args) = args {
                            let dl_uri = args
                                .DownloadOperation()
                                .ok()
                                .and_then(|op| {
                                    let mut p = PWSTR::null();
                                    op.Uri(&mut p).ok().map(|_| take_pwstr(p))
                                })
                                .unwrap_or_default();
                            let page_uri = wv
                                .and_then(|w| {
                                    let mut p = PWSTR::null();
                                    w.Source(&mut p).ok().map(|_| take_pwstr(p))
                                })
                                .unwrap_or_default();
                            let from_verified_store =
                                security::is_trusted_extension_origin(&page_uri)
                                    || extstore::is_trusted_extension_cdn(&dl_uri);
                            let low = dl_uri.to_ascii_lowercase();
                            let is_ext_dl = low.contains(".crx")
                                || low.contains(".xpi")
                                || low.contains("clients2.google.com")
                                || low.contains("clients2.googleusercontent.com")
                                || low.contains("extensionwebstorebase")
                                || low.contains("addons.mozilla.org/firefox/downloads");
                            if is_ext_dl && from_verified_store {
                                let _ = args.SetCancel(true);
                                let _ = args.SetHandled(true);
                                let target = if extstore::detect_store_target(&page_uri).is_some() {
                                    page_uri
                                } else {
                                    dl_uri
                                };
                                let _ = tx_dl.send(WvEvent::InstallStoreUrl(target));
                            }
                        }
                        Ok(())
                    })),
                    &mut tok,
                );
            }

            let tx_msg = self.tx.clone();
            let _ = webview.add_WebMessageReceived(
                &WebMessageReceivedEventHandler::create(Box::new(move |wv, args| {
                    let src = wv
                        .and_then(|w| {
                            let mut p = PWSTR::null();
                            w.Source(&mut p).ok().map(|_| take_pwstr(p))
                        })
                        .unwrap_or_default();
                    if !security::is_trusted_extension_origin(&src) {
                        return Ok(());
                    }
                    if let Some(args) = args {
                        let mut p = PWSTR::null();
                        if args.TryGetWebMessageAsString(&mut p).is_ok() {
                            let msg = take_pwstr(p);
                            if let Some(url) = msg.strip_prefix("lumen_install_ext:") {
                                if extstore::detect_store_target(url).is_some()
                                    || extstore::is_trusted_extension_cdn(url)
                                {
                                    let _ = tx_msg.send(WvEvent::InstallStoreUrl(url.to_string()));
                                }
                            }
                        }
                    }
                    Ok(())
                })),
                &mut tok,
            );

            // NewWindowRequested (SSRF & protocol filtered)
            let tx5 = self.tx.clone();
            let _ = webview.add_NewWindowRequested(
                &NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        let mut p = PWSTR::null();
                        if args.Uri(&mut p).is_ok() {
                            let u = take_pwstr(p);
                            let _ = args.SetHandled(true);
                            if (u.starts_with("http://") || u.starts_with("https://"))
                                && security::is_safe_webview_nav(&u, true)
                            {
                                let _ = tx5.send(WvEvent::NewTab(u));
                            }
                        }
                    }
                    Ok(())
                })),
                &mut tok,
            );

            // Audio playback tracking
            if let Ok(wv8) = webview.cast::<ICoreWebView2_8>() {
                let tx6 = self.tx.clone();
                let _ = wv8.add_IsDocumentPlayingAudioChanged(
                    &IsDocumentPlayingAudioChangedEventHandler::create(Box::new(move |wv, _| {
                        if let Some(wv) = wv {
                            if let Ok(w8) = wv.cast::<ICoreWebView2_8>() {
                                let mut playing = windows_core::BOOL(0);
                                if w8.IsDocumentPlayingAudio(&mut playing).is_ok() {
                                    let _ = tx6.send(WvEvent::AudioChanged {
                                        tab_id,
                                        playing: playing.as_bool(),
                                    });
                                }
                            }
                        }
                        Ok(())
                    })),
                    &mut tok,
                );
            }

            // Accelerator key forwarding
            let tx_acc = self.tx.clone();
            let _ = ctrl.add_AcceleratorKeyPressed(
                &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        let mut kind = Default::default();
                        if args.KeyEventKind(&mut kind).is_ok()
                            && (kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                                || kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN)
                        {
                            let mut vk = 0u32;
                            if args.VirtualKey(&mut vk).is_ok() {
                                let ctrl_down = (GetKeyState(0x11) as u16 & 0x8000) != 0;
                                let shift_down = (GetKeyState(0x10) as u16 & 0x8000) != 0;
                                let alt_down = (GetKeyState(0x12) as u16 & 0x8000) != 0;
                                if should_forward_accel(vk, ctrl_down, shift_down, alt_down) {
                                    let _ = args.SetHandled(true);
                                    let _ = tx_acc.send(WvEvent::AccelKey {
                                        vk,
                                        ctrl: ctrl_down,
                                        shift: shift_down,
                                        alt: alt_down,
                                    });
                                }
                            }
                        }
                    }
                    Ok(())
                })),
                &mut tok,
            );

            // Renderer / Browser ProcessFailed (OOM fault tolerance)
            let tx_pf = self.tx.clone();
            let _ = webview.add_ProcessFailed(
                &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                    let mut out_of_memory = false;
                    let mut browser_exited = false;
                    if let Some(args) = args {
                        if args.ProcessFailedKind(&mut kind).is_ok() {
                            browser_exited =
                                kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED;
                        }
                        if let Ok(a2) = args.cast::<ICoreWebView2ProcessFailedEventArgs2>() {
                            let mut reason = COREWEBVIEW2_PROCESS_FAILED_REASON::default();
                            if a2.Reason(&mut reason).is_ok() {
                                out_of_memory =
                                    reason == COREWEBVIEW2_PROCESS_FAILED_REASON_OUT_OF_MEMORY;
                            }
                        }
                    }
                    let _ = tx_pf.send(WvEvent::ProcessFailed {
                        tab_id,
                        out_of_memory,
                        browser_exited,
                    });
                    Ok(())
                })),
                &mut tok,
            );

            // Extensions sync runs after Navigate started (and is skipped completely when disabled).
            if !self.extensions_booted {
                self.extensions_booted = true;
                self.boot_profile_extensions(&webview, None);
            }
        }

        if is_google_domain(&url) {
            check_google_cookies_on(&webview, &self.tx);
        }
        self.tabs.insert(
            tab_id,
            WvTab {
                controller: ctrl,
                webview,
                visible: vis,
                suspended: false,
                playing_audio: false,
                keep_awake: false,
                muted: false,
                hidden_since: if vis { None } else { Some(Instant::now()) },
                page_host,
                adblock_token: Mutex::new(adblock_token),
                cdp_net_enabled,
                cdp_lf_subscribed,
            },
        );
        self.refresh_pro_process_infos();
        self.sync_visibility(self.active_tab);
        None
    }

    pub fn set_bounds(&mut self, bounds: RECT) {
        if rect_eq(self.bounds, bounds) {
            return;
        }
        self.bounds = bounds;
        for t in self.tabs.values() {
            if t.visible && !t.suspended {
                unsafe {
                    let _ = t.controller.SetBounds(bounds);
                }
            }
        }
    }

    pub fn sync_visibility(&mut self, active_pro_tab: Option<u64>) {
        self.active_tab = active_pro_tab;
        if let Some(aid) = active_pro_tab {
            self.wake_tab_internal(aid);
        }
        let ids: Vec<u64> = self.tabs.keys().copied().collect();
        for id in ids {
            let want_vis = active_pro_tab == Some(id);
            if let Some(t) = self.tabs.get_mut(&id) {
                if t.visible != want_vis {
                    t.visible = want_vis;
                    unsafe {
                        let _ = t.controller.SetIsVisible(want_vis);
                    }
                    if want_vis {
                        t.hidden_since = None;
                        unsafe {
                            let _ = t.controller.SetBounds(self.bounds);
                        }
                    } else {
                        // Single lifecycle state machine: leave memory target NORMAL and let
                        // `TrySuspend()` freeze idle background tabs cleanly without mixing APIs.
                        t.hidden_since = Some(Instant::now());
                    }
                }
            }
        }
    }

    pub fn set_overlay_hidden(&mut self, hide: bool) {
        if let Some(aid) = self.active_tab {
            if let Some(t) = self.tabs.get(&aid) {
                if t.visible {
                    unsafe {
                        let _ = t.controller.SetIsVisible(!hide);
                    }
                }
            }
        }
    }

    fn wake_tab_internal(&mut self, tab_id: u64) {
        if let Some(t) = self.tabs.get_mut(&tab_id) {
            if t.suspended {
                unsafe {
                    if let Ok(wv3) = t.webview.cast::<ICoreWebView2_3>() {
                        let _ = wv3.Resume();
                    }
                }
                t.suspended = false;
            }
            unsafe {
                if let Ok(wv19) = t.webview.cast::<ICoreWebView2_19>() {
                    let _ = wv19.SetMemoryUsageTargetLevel(
                        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
                    );
                }
            }
        }
    }

    pub fn set_keep_awake(&mut self, tab_id: u64, on: bool) {
        if on {
            self.wake_tab_internal(tab_id);
        }
        if let Some(t) = self.tabs.get_mut(&tab_id) {
            t.keep_awake = on;
            if on {
                unsafe {
                    if let Ok(wv19) = t.webview.cast::<ICoreWebView2_19>() {
                        let _ = wv19.SetMemoryUsageTargetLevel(
                            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
                        );
                    }
                }
            }
        }
    }

    pub fn has_any_keep_awake(&self) -> bool {
        self.tabs.values().any(|t| t.keep_awake || t.playing_audio)
    }

    pub fn is_keep_awake(&self, tab_id: u64) -> bool {
        self.tabs.get(&tab_id).is_some_and(|t| t.keep_awake)
    }

    pub fn toggle_mute(&mut self, tab_id: u64) -> Option<bool> {
        let t = self.tabs.get_mut(&tab_id)?;
        let next = !t.muted;
        unsafe {
            if let Ok(wv8) = t.webview.cast::<ICoreWebView2_8>() {
                let _ = wv8.SetIsMuted(next);
            }
        }
        t.muted = next;
        Some(next)
    }

    pub fn is_muted(&self, tab_id: u64) -> bool {
        self.tabs.get(&tab_id).is_some_and(|t| t.muted)
    }

    pub fn cdp_purge_memory(&self, critical: bool, include_active: bool) -> usize {
        let mut purged = 0usize;
        let level = if critical {
            w!("{\"level\":\"critical\"}")
        } else {
            w!("{\"level\":\"moderate\"}")
        };
        for (id, t) in &self.tabs {
            if t.keep_awake || t.suspended || (!include_active && self.active_tab == Some(*id)) {
                continue;
            }
            unsafe {
                let h1 = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
                let _ = t.webview.CallDevToolsProtocolMethod(
                    w!("Memory.simulatePressureNotification"),
                    level,
                    &h1,
                );
                let h2 = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
                let _ = t.webview.CallDevToolsProtocolMethod(
                    w!("HeapProfiler.collectGarbage"),
                    w!("{}"),
                    &h2,
                );
                if critical {
                    let h3 =
                        CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
                    let _ = t.webview.CallDevToolsProtocolMethod(
                        w!("Network.clearBrowserCache"),
                        w!("{}"),
                        &h3,
                    );
                }
            }
            purged += 1;
        }
        purged
    }

    pub fn apply_realtime_compression(&self, relief_mode: bool) -> (usize, usize) {
        // Reserve SetMemoryUsageTargetLevel(LOW) strictly for non-suspended idle tabs
        // under compression; suspended tabs are managed solely via TrySuspend/Resume.
        for (id, t) in &self.tabs {
            if t.suspended {
                continue;
            }
            unsafe {
                if let Ok(wv19) = t.webview.cast::<ICoreWebView2_19>() {
                    let keep_normal = t.keep_awake
                        || t.playing_audio
                        || self.active_tab == Some(*id)
                        || !self.realtime_compress;
                    if keep_normal {
                        let _ = wv19.SetMemoryUsageTargetLevel(
                            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
                        );
                    } else if relief_mode {
                        let _ = wv19.SetMemoryUsageTargetLevel(
                            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
                        );
                    }
                }
            }
        }
        let known = self.pro_process_pids();
        memopt::adaptive_compress_with_roles(
            self.has_any_keep_awake() || relief_mode,
            known.as_deref(),
        )
    }

    pub fn suspend_background_tabs(&mut self, force_now: bool) -> usize {
        let mut requested = 0usize;
        let suspend_after = self.suspend_after;
        let ids: Vec<u64> = self.tabs.keys().copied().collect();
        for id in ids {
            let should = self.tabs.get(&id).is_some_and(|t| {
                !t.visible
                    && !t.suspended
                    && !t.playing_audio
                    && !t.keep_awake
                    && (force_now
                        || t.hidden_since
                            .is_some_and(|s| s.elapsed() >= suspend_after))
            });
            if should {
                if let Some(t) = self.tabs.get(&id) {
                    unsafe {
                        // Single lifecycle API: invoke TrySuspend directly (no LOW/pressure mixing).
                        if let Ok(wv3) = t.webview.cast::<ICoreWebView2_3>() {
                            let tx = self.tx.clone();
                            let h = TrySuspendCompletedHandler::create(Box::new(move |hr, ok| {
                                let _ = tx.send(WvEvent::Suspended {
                                    tab_id: id,
                                    ok: hr.is_ok() && ok,
                                });
                                Ok(())
                            }));
                            if wv3.TrySuspend(&h).is_ok() {
                                requested += 1;
                            }
                        }
                    }
                }
            }
        }
        if force_now {
            let known = self.pro_process_pids();
            let _ = memopt::adaptive_compress_with_roles(self.has_any_keep_awake(), known.as_deref());
        }
        requested
    }

    pub fn discard_idle_tabs(&mut self) -> Vec<u64> {
        let discard_after = self.discard_after;
        let to_discard: Vec<u64> = self
            .tabs
            .iter()
            .filter(|(_, t)| {
                !t.visible
                    && !t.playing_audio
                    && !t.keep_awake
                    && t.hidden_since
                        .is_some_and(|s| s.elapsed() >= discard_after)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in &to_discard {
            if let Some(t) = self.tabs.remove(id) {
                unsafe {
                    let _ = t.controller.Close();
                }
                self.discarded_count += 1;
            }
        }
        if !to_discard.is_empty() {
            self.refresh_pro_process_infos();
            let _ = self.clear_browsing_cache();
            let known = self.pro_process_pids();
            let _ = memopt::adaptive_compress_with_roles(self.has_any_keep_awake(), known.as_deref());
        }
        to_discard
    }

    pub fn on_suspended(&mut self, tab_id: u64, ok: bool) {
        if ok {
            if let Some(t) = self.tabs.get_mut(&tab_id) {
                t.suspended = true;
            }
            self.suspended_count += 1;
            let known = self.pro_process_pids();
            let _ = memopt::adaptive_compress_with_roles(self.has_any_keep_awake(), known.as_deref());
        }
    }

    pub fn on_audio_changed(&mut self, tab_id: u64, playing: bool) {
        if let Some(t) = self.tabs.get_mut(&tab_id) {
            t.playing_audio = playing;
        }
    }

    pub fn close_tab(&mut self, tab_id: u64) {
        self.pending.retain(|(id, _, _)| *id != tab_id);
        if let Some(t) = self.tabs.remove(&tab_id) {
            unsafe {
                let _ = t.controller.Close();
            }
        }
        if self.active_tab == Some(tab_id) {
            self.active_tab = None;
        }
        if self.tabs.is_empty() && self.is_booted() {
            self.close_standby();
            memopt::trim_process_tree();
        } else {
            self.refresh_pro_process_infos();
        }
    }

    pub fn go_back(&self, tab_id: u64) -> bool {
        if let Some(t) = self.tabs.get(&tab_id) {
            unsafe {
                let mut can = windows_core::BOOL(0);
                if t.webview.CanGoBack(&mut can).is_ok() && can.as_bool() {
                    let _ = t.webview.GoBack();
                    return true;
                }
            }
        }
        false
    }

    pub fn go_forward(&self, tab_id: u64) -> bool {
        if let Some(t) = self.tabs.get(&tab_id) {
            unsafe {
                let mut can = windows_core::BOOL(0);
                if t.webview.CanGoForward(&mut can).is_ok() && can.as_bool() {
                    let _ = t.webview.GoForward();
                    return true;
                }
            }
        }
        false
    }

    pub fn reload(&self, tab_id: u64) {
        if let Some(t) = self.tabs.get(&tab_id) {
            unsafe {
                let _ = t.webview.Reload();
            }
        }
    }

    pub fn set_zoom(&self, tab_id: u64, zoom_pct: i32) {
        if let Some(t) = self.tabs.get(&tab_id) {
            unsafe {
                let _ = t.controller.SetZoomFactor((zoom_pct as f64) / 100.0);
            }
        }
    }

    pub fn open_devtools(&self, tab_id: u64) -> bool {
        if let Some(t) = self.tabs.get(&tab_id) {
            unsafe {
                return t.webview.OpenDevToolsWindow().is_ok();
            }
        }
        false
    }

    pub fn execute_script(&self, tab_id: u64, tag: &str, js: &str) {
        if let Some(t) = self.tabs.get(&tab_id) {
            let tx = self.tx.clone();
            let tag_s = tag.to_string();
            let code = HSTRING::from(js);
            unsafe {
                let h = ExecuteScriptCompletedHandler::create(Box::new(move |hr, res| {
                    if hr.is_ok() {
                        let _ = tx.send(WvEvent::ScriptResult {
                            tag: tag_s.clone(),
                            json: res,
                        });
                    }
                    Ok(())
                }));
                let _ = t.webview.ExecuteScript(PCWSTR(code.as_ptr()), &h);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_presets_preserve_site_isolation_and_sanitize_extra_args() {
        for p in [
            Wv2Preset::Base,
            Wv2Preset::FastV8,
            Wv2Preset::LowRam,
            Wv2Preset::InprocGpu,
            Wv2Preset::HybridFast,
        ] {
            let args = build_browser_args_for_preset(
                p,
                3,
                "--no-sandbox --disable-sandbox --single-process --disable-site-isolation-trials --disable-web-security --ignore-certificate-errors --allow-running-insecure-content --disable-features=StrictOriginIsolation --site-per-process=0 --isolate-origins=x --enable-zero-copy",
            );
            assert!(args.contains("--site-per-process"), "{p:?} missing site-per-process");
            assert!(args.contains("StrictOriginIsolation"), "{p:?} missing StrictOriginIsolation");
            assert!(!args.contains("--no-sandbox"));
            assert!(!args.contains("--disable-sandbox"));
            assert!(!args.contains("--single-process"));
            assert!(!args.contains("--disable-site-isolation-trials"));
            assert!(!args.contains("--disable-web-security"));
            assert!(!args.contains("--ignore-certificate-errors"));
            assert!(!args.contains("--allow-running-insecure-content"));
            assert!(!args.contains("--site-per-process=0"));
            assert!(!args.contains("--isolate-origins="));
            assert!(args.contains("--enable-zero-copy"));
        }
        let hf = build_browser_args_for_preset(Wv2Preset::HybridFast, 3, "");
        assert!(hf.contains("--in-process-gpu"));
        assert!(!hf.contains("--disable-gpu-shader-disk-cache"));
        assert!(!hf.contains("PartitionAllocEventuallyZeroFreedMemory"));
        assert!(hf.contains("--disk-cache-size=67108864"));
        assert!(hf.contains("--media-cache-size=33554432"));
        assert!(hf.contains("PrivacySandboxSettings4"));
        assert!(hf.contains("--no-service-autorun"));
        assert!(!hf.contains("--optimize-for-size"));

        assert!(build_browser_args_for_preset(Wv2Preset::InprocGpu, 3, "").contains("--in-process-gpu"));
        assert!(build_browser_args_for_preset(Wv2Preset::LowRam, 3, "").contains("--enable-low-end-device-mode"));
        assert!(!build_browser_args_for_preset(Wv2Preset::FastV8, 3, "").contains("--optimize-for-size"));
    }

    #[test]
    fn cdp_blocked_urls_json_valid_and_safe() {
        let j = cdp_blocked_urls_json().to_string();
        assert!(j.starts_with("{\"urls\":["));
        assert!(j.ends_with("]}"));
        assert!(j.contains("doubleclick.net"));
        for safe in [
            "cloudflare.com",
            "cloudflareinsights.com",
            "hcaptcha.com",
            "recaptcha.net",
            "accounts.google.com",
        ] {
            assert!(!j.contains(safe), "safe host leaked into CDP JSON: {safe}");
        }
    }

    #[test]
    fn accel_forwarding_includes_new_shortcuts() {
        assert!(should_forward_accel(0x50, true, true, false)); // Ctrl+Shift+P
        assert!(should_forward_accel(0x20, true, false, false)); // Ctrl+Space
        assert!(should_forward_accel(0x4D, true, false, false)); // Ctrl+M
        assert!(should_forward_accel(0x53, true, false, false)); // Ctrl+S
        assert!(should_forward_accel(0x31, false, false, true)); // Alt+1
        assert!(should_forward_accel(0x25, true, true, false)); // Ctrl+Shift+Left
        assert!(!should_forward_accel(0x41, false, false, false)); // plain 'a'
    }

    #[test]
    fn google_domain_check_exact() {
        assert!(is_google_domain("https://accounts.google.com/v3/signin"));
        assert!(is_google_domain("https://www.youtube.com/watch?v=1"));
        assert!(!is_google_domain("https://en.wikipedia.org/wiki/Rust"));
        assert!(!is_google_domain("https://evilgoogle.com/"));
    }

    #[test]
    fn wv2_process_kind_mapping() {
        assert_eq!(map_wv2_process_kind(COREWEBVIEW2_PROCESS_KIND_BROWSER), memopt::ProcRole::Browser);
        assert_eq!(map_wv2_process_kind(COREWEBVIEW2_PROCESS_KIND_GPU), memopt::ProcRole::Gpu);
        assert_eq!(map_wv2_process_kind(COREWEBVIEW2_PROCESS_KIND_RENDERER), memopt::ProcRole::Renderer);
        assert_eq!(map_wv2_process_kind(COREWEBVIEW2_PROCESS_KIND_UTILITY), memopt::ProcRole::Utility);
        assert_eq!(map_wv2_process_kind(COREWEBVIEW2_PROCESS_KIND_SANDBOX_HELPER), memopt::ProcRole::Crashpad);
    }
}
