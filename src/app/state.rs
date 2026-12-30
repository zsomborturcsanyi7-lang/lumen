//! Application state (`Tab`, `State`, animations, font/extension caches, and metrics).

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, Sender};
use std::time::Instant;

pub static JOB_LIMIT_HIT: AtomicBool = AtomicBool::new(false);

use windows_sys::Win32::Foundation::HWND;

use crate::extstore;
use crate::html::Document;
use crate::image::DecodedImage;
use crate::internal::InternalStats;
use crate::net;
use crate::store;
use crate::theme::Theme;
use crate::ui::anim::AnimState;
use crate::ui::hit::{ContextMenu, HoverTarget, OmniSuggestion};
use crate::ui::{EngineMode, Fonts, FormBox, HrBox, ImageBox, RenderedLine, TableRowBox, host_of, search_left_x, top_h_for};
use crate::{security, webview::{WebViewManager, WvEvent}};

pub fn skip_session() -> bool {
    matches!(std::env::var("LUMEN_SKIP_ONBOARD").as_deref(), Ok(v) if v != "0")
        || std::env::var("LUMEN_METRICS_FILE").is_ok()
        || std::env::var("LUMEN_PRIVATE").is_ok()
}

pub struct Tab {
    pub id: u64,
    pub engine: EngineMode,
    pub manual_lite: bool,
    pub discarded: bool,
    pub playing_audio: bool,
    pub keep_awake: bool,
    pub private: bool,
    pub pinned: bool,
    pub muted: bool,
    pub shield_paused: bool,
    pub trackers_stripped: u32,
    pub security_warning: Option<String>,
    pub url: String,
    pub final_url: String,
    pub title: String,
    pub status: String,
    pub loading: bool,
    pub load_started: Instant,
    pub last_fetch_ms: u64,
    pub from_cache: bool,
    pub doc: Document,
    pub lines: Vec<RenderedLine>,
    pub image_boxes: Vec<ImageBox>,
    pub table_rows: Vec<TableRowBox>,
    pub form_boxes: Vec<FormBox>,
    pub hr_boxes: Vec<HrBox>,
    pub images: HashMap<String, DecodedImage>,
    pub form_values: HashMap<usize, String>,
    pub content_height: i32,
    pub layout_done: bool,
    pub scroll: i32,
    pub scroll_target: i32,
    pub scroll_f: f32,
    pub hist: Vec<String>,
    pub hist_pos: usize,
    pub nav_gen: u64,
}

impl Tab {
    pub fn new(id: u64, url: String) -> Self {
        Self {
            id,
            engine: EngineMode::Lite,
            manual_lite: false,
            discarded: false,
            playing_audio: false,
            keep_awake: false,
            private: false,
            pinned: false,
            muted: false,
            shield_paused: false,
            trackers_stripped: 0,
            security_warning: None,
            final_url: url.clone(),
            url: url.clone(),
            title: String::new(),
            status: "ready".into(),
            loading: false,
            load_started: Instant::now(),
            last_fetch_ms: 0,
            from_cache: false,
            doc: Document::default(),
            lines: Vec::new(),
            image_boxes: Vec::new(),
            table_rows: Vec::new(),
            form_boxes: Vec::new(),
            hr_boxes: Vec::new(),
            images: HashMap::new(),
            form_values: HashMap::new(),
            content_height: 0,
            layout_done: false,
            scroll: 0,
            scroll_target: 0,
            scroll_f: 0.0,
            hist: vec![url],
            hist_pos: 0,
            nav_gen: 0,
        }
    }

    pub fn is_new_tab(&self) -> bool {
        self.final_url == "about:blank"
    }

    pub fn set_scroll_immediate(&mut self, y: i32) {
        self.scroll = y;
        self.scroll_target = y;
        self.scroll_f = y as f32;
    }

    pub fn can_back(&self) -> bool {
        self.hist_pos > 0 || self.engine == EngineMode::Pro
    }

    pub fn can_forward(&self) -> bool {
        self.hist_pos + 1 < self.hist.len() || self.engine == EngineMode::Pro
    }
}

pub struct FetchMsg {
    pub tab_id: u64,
    pub nav_gen: u64,
    pub result: Result<net::PageResponse, String>,
}

pub struct ImgMsg {
    pub tab_id: u64,
    pub nav_gen: u64,
    pub src: String,
    pub bytes: Vec<u8>,
}

pub struct FavMsg {
    pub host: String,
    pub bytes: Vec<u8>,
}

pub enum ExtJobResult {
    Installed {
        name: String,
        dir: String,
    },
    SearchHits {
        query: String,
        hits: Vec<extstore::AmoHit>,
    },
    Error(String),
}

#[derive(Clone, Debug)]
pub struct ExtMenuEntry {
    pub dir: String,
    pub name: String,
    pub has_options: bool,
}

pub struct DeferredWarmup {
    pub missing_hosts: Vec<String>,
    pub search_pre_url: Option<String>,
    pub mem_tx: Sender<(f64, f64, usize)>,
    pub hist_tx: Sender<Vec<String>>,
    pub browser_tx: Sender<Vec<crate::import::BrowserSource>>,
    pub fav_tx: Sender<FavMsg>,
    pub warmup_done_tx: Sender<()>,
}

pub struct State {
    pub hwnd: HWND,
    pub dpi: i32,
    pub dpi_aware: bool,
    pub next_tab_id: u64,
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub closed_tabs: Vec<String>,
    pub settings: store::Settings,
    pub theme: Theme,
    pub wv: WebViewManager,
    pub wv_rx: Receiver<WvEvent>,
    pub url_focus: bool,
    pub url_selected_all: bool,
    pub focused_form: Option<usize>,
    pub menu_open: bool,
    pub profile_open: bool,
    pub ext_popup_open: bool,
    pub bm_overflow_open: bool,
    pub shield_popup_open: bool,
    pub palette_open: bool,
    pub palette_query: String,
    pub palette_sel: usize,
    pub toast_msg: String,
    pub toast_is_err: bool,
    pub toast_until: Option<Instant>,
    pub context_menu: Option<ContextMenu>,
    pub last_ctx_kind: &'static str,
    pub last_ctx_items: usize,
    pub tx: Sender<FetchMsg>,
    pub rx: Receiver<FetchMsg>,
    pub img_tx: Sender<ImgMsg>,
    pub img_rx: Receiver<ImgMsg>,
    pub fav_tx: Sender<FavMsg>,
    pub fav_rx: Receiver<FavMsg>,
    pub ext_tx: Sender<ExtJobResult>,
    pub ext_rx: Receiver<ExtJobResult>,
    pub browser_rx: Receiver<Vec<crate::import::BrowserSource>>,
    pub mem_rx: Receiver<(f64, f64, usize)>,
    pub history_rx: Receiver<Vec<String>>,
    pub warmup_done_rx: Receiver<()>,
    pub history_cache: Vec<String>,
    pub history_loaded: bool,
    pub deferred_warmup: Option<DeferredWarmup>,
    pub pending_extra_tabs: Vec<String>,
    pub favicons: HashMap<String, DecodedImage>,
    pub favicons_order: VecDeque<String>,
    pub fav_pending: HashSet<String>,
    pub private_mode: bool,
    pub fullscreen_origin: Option<String>,
    pub sec_prompt: Option<crate::ui::popups::SecPrompt>,
    pub size: (i32, i32),
    pub navs: u64,
    pub blocked: u64,
    pub paints: u64,
    pub ticks: u64,
    pub cache_hits: u64,
    pub zoom: i32,
    pub find_active: bool,
    pub find_query: String,
    pub find_matches: usize,
    pub find_idx: usize,
    pub bookmarks: Vec<store::Bookmark>,
    pub ext_cache: Vec<ExtMenuEntry>,
    pub fonts_cache: Option<(i32, i32, Fonts)>,
    pub backbuffer: Option<crate::ui::Backbuffer>,
    pub detected_browsers: Vec<crate::import::BrowserSource>,
    pub anim: AnimState,
    pub hit_regions: Vec<(i32, i32, i32, i32, String)>,
    pub speed_dial_rects: Vec<(i32, i32, i32, i32, String)>,
    pub newtab_pill_rects: Vec<(i32, i32, i32, i32, String)>,
    pub newtab_search_rect: Option<(i32, i32, i32, i32)>,
    pub onboard_step: usize,
    pub onboard_regions: Vec<(i32, i32, i32, i32, String)>,
    pub ticket: crate::ticket::TicketForm,
    pub ticket_regions: Vec<(i32, i32, i32, i32, String)>,
    pub omni_suggestions: Vec<OmniSuggestion>,
    pub omni_sel: Option<usize>,
    pub caret_pos: usize,
    pub blink_on: bool,
    pub blinks: u64,
    pub vertical: usize,
    pub hover: HoverTarget,
    pub hover_url: Option<String>,
    pub hover_since: Option<Instant>,
    pub prefetched: HashSet<String>,
    pub dragging_scroll: bool,
    pub scroll_drag_offset: i32,
    pub selecting: bool,
    pub sel_start_line: Option<usize>,
    pub sel_end_line: Option<usize>,
    pub last_click: (i32, i32),
    pub started: Instant,
    pub last_metric: Instant,
    pub last_sleep_check: Instant,
    pub last_ram_poll: Instant,
    pub last_rt_trim: Instant,
    pub last_cdp_purge: Instant,
    pub last_nav_done: Option<Instant>,
    pub ram_ws_mb: f64,
    pub ram_priv_mb: f64,
    pub ram_procs: usize,
    pub eco_procs: usize,
    pub rt_trims: u64,
    pub cdp_purges: u64,
    pub oom_guard: crate::memopt::OomGuard,
    pub oom_recoveries: u64,
    pub tracking_stripped: u64,
    pub homograph_blocked: u64,
    pub is_minimized: bool,
    pub ext_ui_opened: u64,
    pub google_session_active: bool,
    pub store_installed: u64,
    pub ext_store_status: String,
    pub store_hits: Vec<extstore::AmoHit>,
    pub store_query: String,
    pub import_summary: String,
    pub import_browsers_count: usize,
    pub auto_exit: Option<u64>,
    pub metrics: Option<String>,
}

impl State {
    pub fn top_h(&self) -> i32 {
        top_h_for(self.dpi, self.settings.compact_tabs)
    }

    pub fn push_toast(&mut self, msg: impl Into<String>, is_err: bool) {
        self.toast_msg = msg.into();
        self.toast_is_err = is_err;
        self.toast_until = Some(Instant::now() + std::time::Duration::from_millis(3200));
        self.anim.on_toast_push();
    }

    pub fn toast_active(&self) -> bool {
        self.toast_until.is_some_and(|u| Instant::now() < u)
    }

    pub fn ensure_history_loaded(&mut self) {
        if !self.history_loaded {
            if let Ok(list) = self.history_rx.try_recv() {
                self.history_cache = list;
                self.history_loaded = true;
            } else {
                self.history_cache = store::history();
                self.history_loaded = true;
            }
        }
    }

    pub fn record_history(&mut self, url: &str) {
        self.record_history_for_tab(self.active, url);
    }

    pub fn record_history_for_tab(&mut self, idx: usize, url: &str) {
        if self.private_mode
            || self.tabs.get(idx).is_some_and(|t| t.private)
            || url == "about:blank"
            || url.starts_with("lumen://")
            || url.is_empty()
        {
            return;
        }
        let clean = security::strip_sensitive_query_params(url);
        if clean.is_empty() {
            return;
        }
        store::add_history(&clean);
        if self.history_loaded {
            if self.history_cache.last().map(|s| s.as_str()) != Some(clean.as_str()) {
                self.history_cache.push(clean);
                if self.history_cache.len() > 1000 {
                    let drop_n = self.history_cache.len() - 1000;
                    self.history_cache.drain(..drop_n);
                }
            }
        }
    }

    pub fn clear_history_all(&mut self) {
        store::clear_history();
        self.history_cache.clear();
        self.history_loaded = true;
    }

    pub fn is_host_shield_paused(&self, host: &str) -> bool {
        let h = host.trim().to_ascii_lowercase();
        !h.is_empty() && self.settings.shield_allowlist.iter().any(|x| x == &h)
    }

    pub fn sync_tab_security(&mut self, tab_idx: usize) {
        let Some(tab) = self.tabs.get(tab_idx) else {
            return;
        };
        let u = if !tab.final_url.is_empty() && tab.final_url != "about:blank" {
            tab.final_url.clone()
        } else {
            tab.url.clone()
        };
        if !(u.starts_with("http://") || u.starts_with("https://")) {
            let t = &mut self.tabs[tab_idx];
            t.shield_paused = false;
            t.security_warning = None;
            return;
        }
        let h = host_of(&u).trim().to_ascii_lowercase();
        let paused = self.is_host_shield_paused(&h);
        let threat = security::is_known_threat_host(&h);
        let homo = self.settings.homograph_guard && security::is_suspicious_homograph(&h);
        let t = &mut self.tabs[tab_idx];
        t.shield_paused = paused;
        if threat {
            t.security_warning = Some(format!("Flagged threat domain (offline DB): {h}"));
        } else if homo {
            t.security_warning = Some(format!(
                "Suspicious look-alike domain (IDN homograph): {h}"
            ));
        } else if t
            .security_warning
            .as_deref()
            .is_some_and(|w| {
                w.starts_with("Suspicious look-alike")
                    || w.starts_with("Flagged threat domain")
            })
        {
            t.security_warning = None;
        }
    }

    pub fn insert_favicon_lru(&mut self, host: String, img: DecodedImage) {
        const MAX_FAVICONS: usize = 128;
        if let Some(pos) = self.favicons_order.iter().position(|h| h == &host) {
            self.favicons_order.remove(pos);
        }
        self.favicons_order.push_back(host.clone());
        self.favicons.insert(host, img);
        while self.favicons_order.len() > MAX_FAVICONS {
            if let Some(old) = self.favicons_order.pop_front() {
                self.favicons.remove(&old);
            }
        }
    }

    pub fn spawn_deferred_warmup(&mut self) {
        let Some(mut w) = self.deferred_warmup.take() else {
            return;
        };
        let no_fav = std::env::var("LUMEN_NO_FAVICON").is_ok();
        let on_blank = self.tabs.get(self.active).is_some_and(|t| t.is_new_tab());
        let cached_hosts: Vec<String> = self
            .bookmarks
            .iter()
            .take(6)
            .filter_map(|b| {
                let clean = host_of(&b.url).trim().to_ascii_lowercase();
                if clean.is_empty() || !clean.contains('.') || self.favicons.contains_key(&clean) {
                    None
                } else {
                    Some(clean)
                }
            })
            .collect();
        std::thread::spawn(move || {
            let m = crate::memopt::tree_memory_mb();
            let _ = w.mem_tx.send(m);
            net::notify_ui();
            let hist = store::history();
            let _ = w.hist_tx.send(hist);
            net::notify_ui();
            // Skip WinHTTP preconnect on idle about:blank (saves ~5 MB WS / ~1 MB PrivCommit DLL load).
            if !on_blank {
                if let Some(su) = w.search_pre_url {
                    net::preconnect(&su);
                }
            }
            let list = crate::import::detect_browsers();
            let _ = w.browser_tx.send(list);
            net::notify_ui();
            for clean in cached_hosts {
                if let Some(bytes) = crate::favicon::load_cached_favicon(&clean) {
                    let _ = w.fav_tx.send(FavMsg { host: clean, bytes });
                    net::notify_ui();
                    continue;
                }
                if !no_fav && !w.missing_hosts.contains(&clean) {
                    w.missing_hosts.push(clean);
                }
            }
            for clean in w.missing_hosts {
                if let Some(bytes) = crate::favicon::fetch_favicon_bytes(&clean) {
                    let _ = w.fav_tx.send(FavMsg { host: clean, bytes });
                    net::notify_ui();
                }
            }
            let _ = w.warmup_done_tx.send(());
            net::notify_ui();
        });
    }

    pub fn save_session_if_enabled(&self) {
        if !self.settings.restore_session || self.private_mode || skip_session() {
            return;
        }
        let items: Vec<(String, bool)> = self
            .tabs
            .iter()
            .filter(|t| !t.private)
            .filter_map(|t| {
                let u = if t.is_new_tab() {
                    "about:blank".to_string()
                } else if !t.final_url.is_empty() {
                    t.final_url.clone()
                } else {
                    t.url.clone()
                };
                if u.is_empty() {
                    None
                } else {
                    Some((u, t.pinned))
                }
            })
            .collect();
        if !items.is_empty() {
            store::save_session(&items);
        }
    }

    pub fn tab_idx_by_id(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    pub fn wv_bounds(&self) -> windows::Win32::Foundation::RECT {
        windows::Win32::Foundation::RECT {
            left: 0,
            top: self.top_h(),
            right: self.size.0,
            bottom: self.size.1,
        }
    }

    pub fn overlay_active(&self) -> bool {
        self.menu_open
            || self.profile_open
            || self.ext_popup_open
            || self.bm_overflow_open
            || self.shield_popup_open
            || self.palette_open
            || self.sec_prompt.is_some()
            || (self.url_focus
                && !self.omni_suggestions.is_empty()
                && (!self.tabs[self.active].is_new_tab() || !self.tabs[self.active].url.is_empty()))
            || self.context_menu.is_some()
    }

    pub fn any_floating_popup(&self) -> bool {
        self.menu_open
            || self.profile_open
            || self.ext_popup_open
            || self.bm_overflow_open
            || self.shield_popup_open
            || self.palette_open
            || self.sec_prompt.is_some()
            || self.context_menu.is_some()
    }

    pub fn close_overlays(&mut self) {
        self.menu_open = false;
        self.profile_open = false;
        self.ext_popup_open = false;
        self.bm_overflow_open = false;
        self.shield_popup_open = false;
        self.palette_open = false;
        self.context_menu = None;
    }

    pub fn hover_alpha(&self, target: &HoverTarget) -> f32 {
        if &self.hover == target {
            self.anim.hover_t
        } else if &self.anim.prev_hover == target {
            self.anim.prev_hover_t
        } else {
            0.0
        }
    }

    pub fn ensure_fonts(&mut self) {
        let need = !matches!(
            &self.fonts_cache,
            Some((z, d, _)) if *z == self.zoom && *d == self.dpi
        );
        if need {
            let f = unsafe { Fonts::new(self.zoom, self.dpi) };
            self.fonts_cache = Some((self.zoom, self.dpi, f));
        }
    }

    pub fn refresh_detected_browsers(&mut self) {
        self.detected_browsers = crate::import::detect_browsers();
        self.import_browsers_count = self.detected_browsers.len();
    }

    pub fn fonts_ref(&self) -> &Fonts {
        &self
            .fonts_cache
            .as_ref()
            .expect("ensure_fonts() must be called before painting")
            .2
    }

    pub fn refresh_ext_cache(&mut self) {
        let dirs = store::wv2_extension_dirs();
        self.ext_cache = dirs
            .into_iter()
            .map(|d| {
                let p = Path::new(&d);
                let leaf = p
                    .file_name()
                    .map(|x| x.to_string_lossy().into_owned())
                    .unwrap_or_else(|| d.clone());
                let name = extstore::read_manifest_name(p, &leaf);
                let ui = extstore::read_manifest_ui(p);
                ExtMenuEntry {
                    dir: d,
                    name,
                    has_options: ui.options.is_some(),
                }
            })
            .collect();
    }

    pub fn focus_host_window(&self) {
        if std::env::var("LUMEN_QUIET").is_ok() || std::env::var("LUMEN_OFFSCREEN").is_ok() {
            return;
        }
        unsafe {
            windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(self.hwnd);
        }
    }

    pub fn sync_webview(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let idx = self.active.min(self.tabs.len() - 1);
        self.active = idx;
        if self.tabs[idx].engine == EngineMode::Pro && self.tabs[idx].discarded {
            self.tabs[idx].discarded = false;
            self.tabs[idx].loading = true;
            self.tabs[idx].load_started = Instant::now();
            self.tabs[idx].status = "Waking hibernated tab…".into();
            let tid = self.tabs[idx].id;
            let u = self.tabs[idx].url.clone();
            let b = self.wv_bounds();
            if self.private_mode || self.tabs[idx].private {
                self.wv.open_or_navigate_private(tid, &u, b);
            } else {
                self.wv.open_or_navigate(tid, &u, b);
            }
        }
        let active_pro = if self.tabs[idx].engine == EngineMode::Pro {
            Some(self.tabs[idx].id)
        } else {
            None
        };
        self.wv.sync_visibility(active_pro);
        self.wv.set_overlay_hidden(self.overlay_active());
    }

    pub fn internal_stats(&self) -> InternalStats<'_> {
        let hist_cnt = if self.history_loaded {
            self.history_cache.len()
        } else {
            store::history_count()
        };
        let dl_cnt = store::downloads_count();
        InternalStats {
            wv2_loaded_exts: &self.wv.loaded_extensions,
            adblock_hits: self.wv.adblock_count(),
            suspended_tabs: self.wv.suspended_count,
            discarded_tabs: self.wv.discarded_count,
            pro_tabs: self.wv.active_pro_count(),
            ram_ws_mb: self.ram_ws_mb,
            ram_priv_mb: self.ram_priv_mb,
            ram_procs: self.ram_procs,
            rt_trims: self.rt_trims,
            eco_procs: self.eco_procs,
            dpi: self.dpi,
            import_summary: &self.import_summary,
            ext_store_status: &self.ext_store_status,
            store_hits: &self.store_hits,
            store_query: &self.store_query,
            trackers_stripped: self.tracking_stripped,
            homograph_blocked: self.homograph_blocked,
            blocked_navs: self.blocked,
            oom_recoveries: self.oom_recoveries,
            reading_count: store::reading_count(),
            bookmarks_count: self.bookmarks.len(),
            history_count: hist_cnt,
            gpu_sandbox_oop: self.settings.gpu_sandbox_oop,
            threat_db_entries: security::threat_db_count(),
            private_mode: self.private_mode
                || self.tabs.get(self.active).is_some_and(|t| t.private),
            downloads_count: dl_cnt,
        }
    }

    pub fn write_metrics(&self) {
        let Some(path) = &self.metrics else {
            return;
        };
        let t = &self.tabs[self.active];
        let eng = if t.engine == EngineMode::Pro {
            "pro"
        } else {
            "lite"
        };
        let metric_url = if t.is_new_tab() && t.url.is_empty() {
            "about:blank"
        } else {
            &t.url
        };
        let json = format!(
            "{{\"tabs\":{},\"active\":{},\"url\":{},\"status\":{},\"title\":{},\"navs\":{},\"blocked\":{},\"paints\":{},\"ticks\":{},\"blocks\":{},\"lines\":{},\"zoom\":{},\"find_active\":{},\"find_matches\":{},\"menu\":{},\"click\":[{},{}],\"width\":{},\"bookmarks\":{},\"extensions\":{},\"caret_on\":{},\"caret_pos\":{},\"blinks\":{},\"vertical\":{},\"results\":{},\"video_ms\":{},\"cache_hits\":{},\"images_loaded\":{},\"last_fetch_ms\":{},\"loading\":{},\"dark_mode\":{},\"closed_tabs\":{},\"forms\":{},\"downloads\":{},\"engine\":{},\"wv2_booted\":{},\"wv2_pro_tabs\":{},\"wv2_extensions\":{},\"wv2_suspended\":{},\"wv2_discarded\":{},\"wv2_preset\":{},\"wv2_env_req_ms\":{},\"wv2_env_ready_ms\":{},\"wv2_ctrl_ready_ms\":{},\"wv2_nav_start_ms\":{},\"wv2_nav_done_ms\":{},\"wv2_ext_enabled\":{},\"adblock_hits\":{},\"search_x\":{},\"profile_open\":{},\"google_signed_in\":{},\"google_session_active\":{},\"ext_marker\":{},\"ram_ws_mb\":{:.1},\"ram_priv_mb\":{:.1},\"ram_procs\":{},\"rt_trims\":{},\"cdp_purges\":{},\"ext_ui_opened\":{},\"import_browsers\":{},\"dpi\":{},\"dpi_aware\":{},\"custom_titlebar\":true,\"ext_popup\":{},\"keep_awake\":{},\"favicons_loaded\":{},\"ctx_kind\":{},\"ctx_items\":{},\"eco_procs\":{},\"store_installed\":{},\"sec\":{:.1}}}",
            self.tabs.len(),
            self.active,
            serde_string(metric_url),
            serde_string(&t.status),
            serde_string(&t.title),
            self.navs,
            self.blocked,
            self.paints,
            self.ticks,
            t.doc.blocks.len(),
            t.lines.len(),
            self.zoom,
            self.find_active,
            self.find_matches,
            self.menu_open,
            self.last_click.0,
            self.last_click.1,
            self.size.0,
            self.bookmarks.len(),
            self.ext_cache.len(),
            self.blink_on,
            self.caret_pos,
            self.blinks,
            self.vertical,
            t.doc.results.len(),
            0u32,
            self.cache_hits,
            t.images.len(),
            t.last_fetch_ms,
            t.loading,
            self.theme.dark,
            self.closed_tabs.len(),
            t.doc.forms.len(),
            store::downloads_count(),
            serde_string(eng),
            self.wv.is_booted(),
            self.wv.active_pro_count(),
            self.wv.loaded_extensions.len(),
            self.wv.suspended_count,
            self.wv.discarded_count,
            serde_string(self.wv.active_preset()),
            self.wv.env_req_ms,
            self.wv.env_ready_ms,
            self.wv.ctrl_ready_ms,
            self.wv.nav_start_ms,
            self.wv.nav_done_ms,
            self.wv.extensions_enabled_in_env(),
            self.wv.adblock_count(),
            search_left_x(self.size.0, self.dpi),
            self.profile_open,
            self.google_session_active,
            self.google_session_active,
            serde_string(&self.wv.last_ext_marker),
            self.ram_ws_mb,
            self.ram_priv_mb,
            self.ram_procs,
            self.rt_trims,
            self.cdp_purges,
            self.ext_ui_opened,
            self.import_browsers_count,
            self.dpi,
            self.dpi_aware,
            self.ext_popup_open,
            t.keep_awake,
            self.favicons.len(),
            serde_string(self.last_ctx_kind),
            self.last_ctx_items,
            self.eco_procs,
            self.store_installed,
            self.started.elapsed().as_secs_f64(),
        );
        let _ = std::fs::write(path, json);
    }
}

fn serde_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_tab_tracks_final_blank_url_while_typing() {
        let mut t = Tab::new(1, "about:blank".into());
        assert!(t.is_new_tab());
        assert!(!t.pinned);
        assert!(!t.muted);
        assert!(t.security_warning.is_none());
        t.url.clear();
        assert!(t.is_new_tab());
        t.url.push_str("rust");
        assert!(t.is_new_tab());
        t.final_url = "https://www.google.com/search?q=rust".into();
        assert!(!t.is_new_tab());
    }

    #[test]
    fn serde_string_escapes_control_chars() {
        assert_eq!(serde_string("a\"b\\c\n\r\t\x01"), "\"a\\\"b\\\\c\\n\\r\\t\\u0001\"");
    }
}
