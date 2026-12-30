//! Navigation, search, form submission, keyboard shortcuts, and internal actions (`action:...`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Gdi::InvalidateRect;
use windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow;

use crate::html::{ControlKind, Document, Kind};
use crate::theme::{Theme, to_argb};
use crate::ui::hit::OmniSuggestion;
use crate::ui::icons::Icon;
use crate::ui::{
    EngineMode, MAX_TABS, RenderedLine, SPEED_DIAL, apply_dwm_theme, host_of, sc, top_h, wide,
};
use crate::webview::WebViewManager;
use crate::{adblock, cache, clipboard, extstore, favicon, html, image, import, internal, memopt, net, search, security, store, ticket};

use super::state::{ExtJobResult, FavMsg, FetchMsg, ImgMsg, State, Tab};

pub fn push_toast(s: &mut State, msg: impl Into<String>, is_err: bool) {
    s.push_toast(msg, is_err);
}

pub fn clamp_char_boundary(s: &str, mut pos: usize) -> usize {
    pos = pos.min(s.len());
    while pos > 0 && !s.is_char_boundary(pos) {
        pos -= 1;
    }
    pos
}

fn count_query_params(url: &str) -> u32 {
    let without_frag = url.split('#').next().unwrap_or(url);
    match without_frag.split_once('?') {
        Some((_, q)) if !q.is_empty() => q.split('&').filter(|p| !p.is_empty()).count() as u32,
        _ => 0,
    }
}

fn downloads_dir() -> std::path::PathBuf {
    let dir = std::env::var_os("USERPROFILE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(crate::json::app_dir)
        .join("Downloads");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn serialize_doc_html(doc: &Document, title: &str) -> String {
    let mut out = String::from("<!doctype html><html><head><meta charset=\"utf-8\"><title>");
    for c in title.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out.push_str("</title></head><body>\n");
    for b in &doc.blocks {
        let tag = match b.kind {
            Kind::Heading(1) => "h1",
            Kind::Heading(2) => "h2",
            Kind::Heading(3) => "h3",
            Kind::Heading(_) => "h4",
            Kind::CodeBlock => "pre",
            _ => "p",
        };
        out.push('<');
        out.push_str(tag);
        out.push('>');
        for sp in &b.spans {
            for c in sp.text.chars() {
                match c {
                    '<' => out.push_str("&lt;"),
                    '>' => out.push_str("&gt;"),
                    '&' => out.push_str("&amp;"),
                    _ => out.push(c),
                }
            }
        }
        out.push_str("</");
        out.push_str(tag);
        out.push_str(">\n");
    }
    out.push_str("</body></html>\n");
    out
}

pub fn request_favicon(s: &mut State, host: &str) {
    if std::env::var("LUMEN_NO_FAVICON").is_ok() {
        return;
    }
    let clean = host.trim().to_ascii_lowercase();
    if clean.is_empty()
        || !clean.contains('.')
        || s.favicons.contains_key(&clean)
        || s.fav_pending.contains(&clean)
        || s.fav_pending.len() >= 12
    {
        return;
    }
    s.fav_pending.insert(clean.clone());
    let tx = s.fav_tx.clone();
    std::thread::spawn(move || {
        if let Some(bytes) = favicon::fetch_favicon_bytes(&clean) {
            let _ = tx.send(FavMsg { host: clean, bytes });
            net::notify_ui();
        }
    });
}

pub fn spawn_store_install(s: &mut State, kind: extstore::StoreKind, id_or_slug: String) {
    s.ext_store_status = format!("Downloading and unpacking extension: {id_or_slug}…");
    s.tabs[s.active].status = s.ext_store_status.clone();
    refresh_internal_if_needed(s);
    let tx = s.ext_tx.clone();
    std::thread::spawn(move || {
        let res = match kind {
            extstore::StoreKind::Chrome => extstore::install_from_chrome(&id_or_slug),
            extstore::StoreKind::Firefox => extstore::install_from_firefox(&id_or_slug),
        };
        match res {
            Ok((name, dir)) => {
                let _ = tx.send(ExtJobResult::Installed {
                    name,
                    dir: dir.to_string_lossy().into_owned(),
                });
            }
            Err(e) => {
                let _ = tx.send(ExtJobResult::Error(e));
            }
        }
        net::notify_ui();
    });
}

pub fn spawn_store_url(s: &mut State, url: String) {
    s.ext_store_status = "Downloading extension from store…".into();
    s.tabs[s.active].status = s.ext_store_status.clone();
    refresh_internal_if_needed(s);
    let tx = s.ext_tx.clone();
    std::thread::spawn(move || {
        match extstore::install_from_direct_url(&url) {
            Ok((name, dir)) => {
                let _ = tx.send(ExtJobResult::Installed {
                    name,
                    dir: dir.to_string_lossy().into_owned(),
                });
            }
            Err(e) => {
                let _ = tx.send(ExtJobResult::Error(e));
            }
        }
        net::notify_ui();
    });
}

pub fn spawn_firefox_search(s: &mut State, query: String) {
    s.store_query = query.clone();
    s.ext_store_status = format!("Searching Firefox Add-ons store: \"{query}\"…");
    s.tabs[s.active].status = s.ext_store_status.clone();
    refresh_internal_if_needed(s);
    let tx = s.ext_tx.clone();
    std::thread::spawn(move || {
        match extstore::search_firefox_addons(&query) {
            Ok(hits) => {
                let _ = tx.send(ExtJobResult::SearchHits { query, hits });
            }
            Err(e) => {
                let _ = tx.send(ExtJobResult::Error(e));
            }
        }
        net::notify_ui();
    });
}

pub fn count_find(lines: &[RenderedLine], query: &str) -> usize {
    if query.is_empty() {
        return 0;
    }
    let q = query.to_ascii_lowercase();
    lines
        .iter()
        .filter(|l| l.plain.to_ascii_lowercase().contains(&q))
        .count()
}

pub fn jump_to_find(s: &mut State, delta: isize) {
    let q = s.find_query.to_ascii_lowercase();
    if q.is_empty() {
        s.find_matches = 0;
        s.find_idx = 0;
        return;
    }
    let top = s.top_h();
    let t = &mut s.tabs[s.active];
    let matching: Vec<i32> = t
        .lines
        .iter()
        .filter(|l| l.plain.to_ascii_lowercase().contains(&q))
        .map(|l| l.y)
        .collect();
    s.find_matches = matching.len();
    if matching.is_empty() {
        s.find_idx = 0;
        return;
    }
    let n = matching.len() as isize;
    let next = ((s.find_idx as isize + delta) % n + n) % n;
    s.find_idx = next as usize;
    let target_y = matching[s.find_idx];
    let max_scroll = (t.content_height - (s.size.1 - top - 40)).max(0);
    t.scroll = (target_y - 120).clamp(0, max_scroll);
}

pub fn search_url(query: &str, engine_idx: usize) -> String {
    let (_, base) = store::SEARCH_ENGINES
        .get(engine_idx)
        .copied()
        .unwrap_or(store::SEARCH_ENGINES[0]);
    format!("{base}{}", net::url_encode(query))
}

pub fn normalize(input: &str, engine_idx: usize) -> Result<security::Target, String> {
    let s = input.trim();
    let has_scheme = s.find(':').is_some_and(|i| {
        i > 0 && s[..i].bytes().all(|b| b.is_ascii_alphabetic())
    });
    let candidate = if has_scheme
        || s.contains("://")
        || s.eq_ignore_ascii_case("about:blank")
        || s.eq_ignore_ascii_case("about:newtab")
    {
        s.to_string()
    } else if s.contains('.') && !s.contains(' ') {
        format!("https://{s}")
    } else if s.is_empty() {
        "about:blank".to_string()
    } else {
        search_url(s, engine_idx)
    };
    security::classify(&candidate)
}

pub fn build_omnibox(s: &mut State) {
    s.omni_suggestions.clear();
    let q = s.tabs[s.active].url.trim().to_string();
    let ql = q.to_ascii_lowercase();
    let mut seen = HashSet::new();

    for (name, _, url, _) in SPEED_DIAL {
        if !q.is_empty()
            && (name.to_ascii_lowercase().contains(&ql) || url.to_ascii_lowercase().contains(&ql))
            && seen.insert(url.to_string())
        {
            s.omni_suggestions.push(OmniSuggestion {
                icon: Icon::Globe,
                label: format!("{name} — {url}"),
                url: url.to_string(),
            });
        }
        if s.omni_suggestions.len() >= 2 {
            break;
        }
    }

    for b in &s.bookmarks {
        if q.is_empty()
            || b.label.to_ascii_lowercase().contains(&ql)
            || b.url.to_ascii_lowercase().contains(&ql)
        {
            if seen.insert(b.url.clone()) {
                s.omni_suggestions.push(OmniSuggestion {
                    icon: Icon::StarFilled,
                    label: format!("{} — {}", b.label, b.url),
                    url: b.url.clone(),
                });
            }
        }
        if s.omni_suggestions.len() >= 4 {
            break;
        }
    }

    for u in s.history_cache.iter().rev() {
        if q.is_empty() || u.to_ascii_lowercase().contains(&ql) {
            if seen.insert(u.clone()) {
                s.omni_suggestions.push(OmniSuggestion {
                    icon: Icon::HistoryClock,
                    label: u.clone(),
                    url: u.clone(),
                });
            }
        }
        if s.omni_suggestions.len() >= 5 {
            break;
        }
    }

    if ql.starts_with("lumen") {
        for (lbl, u) in [
            ("Welcome Setup", "lumen://welcome"),
            ("Security & Privacy", "lumen://security"),
            ("Reading List", "lumen://reading"),
            ("Import", "lumen://import"),
            ("Extensions", "lumen://extensions"),
            ("Settings", "lumen://settings"),
            ("Report Bug / Ticket", "lumen://ticket"),
            ("History", "lumen://history"),
            ("Bookmarks", "lumen://bookmarks"),
            ("Downloads", "lumen://downloads"),
        ] {
            if u.contains(&ql) && seen.insert(u.to_string()) && s.omni_suggestions.len() < 6 {
                s.omni_suggestions.push(OmniSuggestion {
                    icon: Icon::Gear,
                    label: format!("{lbl} ({u})"),
                    url: u.to_string(),
                });
            }
        }
    }

    if !q.is_empty()
        && !q.starts_with("http://")
        && !q.starts_with("https://")
        && !q.starts_with("lumen://")
        && !q.starts_with("about:")
    {
        let eng = store::SEARCH_ENGINES
            .get(s.settings.search_engine)
            .unwrap_or(&store::SEARCH_ENGINES[0])
            .0;
        s.omni_suggestions.push(OmniSuggestion {
            icon: Icon::Search,
            label: format!("Search: \"{q}\" ({eng})"),
            url: search_url(&q, s.settings.search_engine),
        });
    }
    if let Some(sel) = s.omni_sel {
        if sel >= s.omni_suggestions.len() {
            s.omni_sel = None;
        }
    }
}

pub fn apply_import_report(s: &mut State, rep: import::ImportReport) {
    for dir in &rep.extension_dirs {
        let _ = s.wv.install_extension_now(dir);
    }
    s.refresh_ext_cache();
    if let Some(acc) = &rep.account_set {
        if s.settings.google_account.is_empty() {
            s.settings.google_account = acc.clone();
            store::save_settings(&s.settings);
            s.wv.set_google_email_hint(&s.settings.google_account);
        }
    }
    s.bookmarks = store::bookmarks();
    s.import_summary = format!(
        "{} imported: +{} bookmarks, +{} history, +{} new extensions",
        rep.browser_name, rep.bookmarks_added, rep.history_added, rep.extensions_added
    );
    s.tabs[s.active].status = s.import_summary.clone();
    if rep.extensions_added > 0 && s.wv.is_booted() && !s.wv.extensions_enabled_in_env() {
        push_toast(
            s,
            "Extension installed — restart Lumen to activate in Pro engine",
            false,
        );
    }
}

pub fn handle_action(s: &mut State, action: &str) -> bool {
    if action == "action:toggle_theme" {
        s.settings.dark_mode = !s.settings.dark_mode;
        s.theme = Theme::for_theme(s.settings.dark_mode, s.settings.accent_color);
        s.wv.dark_ui = s.settings.dark_mode;
        store::save_settings(&s.settings);
        unsafe { apply_dwm_theme(s.hwnd, &s.theme) };
        refresh_internal_if_needed(s);
        return true;
    }
    if let Some(rest) = action.strip_prefix("action:accent:") {
        if let Ok(idx) = rest.parse::<usize>() {
            s.settings.accent_color = idx % crate::theme::ACCENT_COUNT;
            s.theme = Theme::for_theme(s.settings.dark_mode, s.settings.accent_color);
            store::save_settings(&s.settings);
            unsafe { apply_dwm_theme(s.hwnd, &s.theme) };
            refresh_internal_if_needed(s);
        }
        return true;
    }
    if action == "action:toggle_images" {
        s.settings.images_enabled = !s.settings.images_enabled;
        store::save_settings(&s.settings);
        refresh_internal_if_needed(s);
        return true;
    }
    if action == "action:toggle_adblock" {
        s.settings.adblock_enabled = !s.settings.adblock_enabled;
        s.wv.set_adblock(s.settings.adblock_enabled);
        store::save_settings(&s.settings);
        push_toast(
            s,
            if s.settings.adblock_enabled {
                "Ad & tracker shield enabled"
            } else {
                "Ad & tracker shield paused"
            },
            false,
        );
        refresh_internal_if_needed(s);
        return true;
    }
    if action == "action:toggle_strip_tracking" {
        s.settings.strip_tracking = !s.settings.strip_tracking;
        store::save_settings(&s.settings);
        push_toast(
            s,
            if s.settings.strip_tracking {
                "Tracking parameter stripper enabled"
            } else {
                "Tracking parameter stripper disabled"
            },
            false,
        );
        refresh_internal_if_needed(s);
        return true;
    }
    if action == "action:toggle_homograph_guard" {
        s.settings.homograph_guard = !s.settings.homograph_guard;
        store::save_settings(&s.settings);
        for i in 0..s.tabs.len() {
            s.sync_tab_security(i);
        }
        push_toast(
            s,
            if s.settings.homograph_guard {
                "Homograph phishing guard enabled"
            } else {
                "Homograph phishing guard disabled"
            },
            false,
        );
        refresh_internal_if_needed(s);
        return true;
    }
    if action == "action:toggle_session_restore" {
        s.settings.restore_session = !s.settings.restore_session;
        if !s.settings.restore_session {
            store::clear_session();
        }
        store::save_settings(&s.settings);
        push_toast(
            s,
            if s.settings.restore_session {
                "Session restore enabled"
            } else {
                "Session restore disabled"
            },
            false,
        );
        refresh_internal_if_needed(s);
        return true;
    }
    if action == "action:toggle_compact_tabs" {
        s.settings.compact_tabs = !s.settings.compact_tabs;
        store::save_settings(&s.settings);
        for t in &mut s.tabs {
            t.layout_done = false;
        }
        let b = s.wv_bounds();
        s.wv.set_bounds(b);
        push_toast(
            s,
            if s.settings.compact_tabs {
                "Compact tab bar enabled"
            } else {
                "Standard tab bar enabled"
            },
            false,
        );
        refresh_internal_if_needed(s);
        return true;
    }
    if let Some(rest) = action.strip_prefix("action:sleep_profile:") {
        let (susp, disc, lbl) = match rest.trim() {
            "0" => (6, 45, "Aggressive (6s / 45s)"),
            "2" => (30, 120, "Relaxed (30s / 120s)"),
            _ => (10, 60, "Balanced (10s / 60s)"),
        };
        s.settings.sleep_secs = susp;
        s.settings.discard_secs = disc;
        s.wv.set_sleep_timings(susp, disc);
        store::save_settings(&s.settings);
        push_toast(s, format!("Tab sleep profile: {lbl}"), false);
        refresh_internal_if_needed(s);
        return true;
    }
    if action == "action:toggle_site_shield" || action.starts_with("action:toggle_site_shield:") {
        let raw_host = action
            .strip_prefix("action:toggle_site_shield:")
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .map(|h| h.to_ascii_lowercase())
            .unwrap_or_else(|| host_of(&s.tabs[s.active].final_url).trim().to_ascii_lowercase());
        if raw_host.is_empty() || !raw_host.contains('.') {
            push_toast(s, "No site host on this page", true);
            return true;
        }
        let paused = if let Some(pos) = s.settings.shield_allowlist.iter().position(|x| x == &raw_host) {
            s.settings.shield_allowlist.remove(pos);
            false
        } else {
            s.settings.shield_allowlist.push(raw_host.clone());
            true
        };
        s.wv.set_shield_disabled_hosts(&s.settings.shield_allowlist);
        store::save_settings(&s.settings);
        for i in 0..s.tabs.len() {
            s.sync_tab_security(i);
        }
        push_toast(
            s,
            if paused {
                format!("Shield paused on {raw_host}")
            } else {
                format!("Shield active on {raw_host}")
            },
            false,
        );
        refresh_internal_if_needed(s);
        return true;
    }
    if let Some(h) = action.strip_prefix("action:remove_shield_allow:") {
        let clean = h.trim().to_ascii_lowercase();
        s.settings.shield_allowlist.retain(|x| x != &clean);
        s.wv.set_shield_disabled_hosts(&s.settings.shield_allowlist);
        store::save_settings(&s.settings);
        for i in 0..s.tabs.len() {
            s.sync_tab_security(i);
        }
        push_toast(s, format!("Shield re-enabled on {clean}"), false);
        refresh_internal_if_needed(s);
        return true;
    }
    if action == "action:open_palette" {
        let open = !s.palette_open;
        s.close_overlays();
        s.palette_open = open;
        s.palette_query.clear();
        s.palette_sel = 0;
        if open {
            s.url_focus = false;
            s.focused_form = None;
            s.ensure_history_loaded();
            s.anim.on_palette_open();
        }
        return true;
    }
    if action == "action:open_shield" {
        let open = !s.shield_popup_open;
        s.close_overlays();
        s.shield_popup_open = open;
        if open {
            s.anim.on_shield_open();
        }
        return true;
    }
    if action == "action:reading_add" {
        let t = &s.tabs[s.active];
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
        return true;
    }
    if let Some(u) = action.strip_prefix("action:reading_del:") {
        store::remove_reading_item(u);
        push_toast(s, "Removed from Reading List", false);
        refresh_internal_if_needed(s);
        return true;
    }
    if action == "action:reading_clear" {
        store::clear_reading();
        push_toast(s, "Reading List cleared", false);
        refresh_internal_if_needed(s);
        return true;
    }
    if action == "action:save_page" {
        let idx = s.active;
        if s.tabs[idx].engine == EngineMode::Pro {
            push_toast(s, "Pro page: use Ctrl+P / Save As inside the page", false);
            return true;
        }
        let u = if !s.tabs[idx].final_url.is_empty() {
            s.tabs[idx].final_url.clone()
        } else {
            s.tabs[idx].url.clone()
        };
        let html_body = if let Some(hit) = cache::get_page(&u) {
            hit.body
        } else {
            serialize_doc_html(&s.tabs[idx].doc, &s.tabs[idx].title)
        };
        let save_url = if u.starts_with("http://") || u.starts_with("https://") {
            if u.ends_with(".html") || u.ends_with(".htm") {
                u.clone()
            } else {
                let h = host_of(&u);
                let slug = if h.is_empty() { "page" } else { &h };
                format!("https://{slug}/{slug}.html")
            }
        } else {
            "https://local.lumen/saved_page.html".to_string()
        };
        match net::save_download(&save_url, html_body.as_bytes()) {
            Ok((name, path)) => {
                let kb = (html_body.len() / 1024).max(1);
                store::add_download(&name, &path.to_string_lossy(), &u, kb);
                push_toast(s, format!("Saved {name} to Downloads"), false);
            }
            Err(e) => {
                push_toast(s, format!("Save failed: {e}"), true);
            }
        }
        return true;
    }
    if action == "action:export_bookmarks" {
        let dir = downloads_dir();
        let mut out_path = dir.join("lumen_bookmarks.html");
        if out_path.exists() {
            for idx in 1..=999u32 {
                let candidate = dir.join(format!("lumen_bookmarks_{idx}.html"));
                if !candidate.exists() {
                    out_path = candidate;
                    break;
                }
            }
        }
        match store::export_bookmarks_html(&out_path) {
            Ok(n) => {
                let fname = out_path
                    .file_name()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "lumen_bookmarks.html".into());
                push_toast(s, format!("Exported {n} bookmarks ({fname})"), false);
                s.tabs[s.active].status =
                    format!("Exported {n} bookmarks to {}", out_path.to_string_lossy());
            }
            Err(e) => {
                push_toast(s, format!("Bookmark export failed: {e}"), true);
            }
        }
        return true;
    }
    if action == "action:toggle_pin_active" {
        let idx = s.active;
        let next = !s.tabs[idx].pinned;
        s.tabs[idx].pinned = next;
        let tid = s.tabs[idx].id;
        let keep = s.tabs[idx].keep_awake || next;
        s.wv.set_keep_awake(tid, keep);
        sync_tab_pill_anim(s);
        push_toast(
            s,
            if next { "Tab pinned" } else { "Tab unpinned" },
            false,
        );
        return true;
    }
    if action == "action:toggle_mute_active" {
        let idx = s.active;
        let tid = s.tabs[idx].id;
        let muted = if s.tabs[idx].engine == EngineMode::Pro {
            s.wv.toggle_mute(tid).unwrap_or(!s.tabs[idx].muted)
        } else {
            !s.tabs[idx].muted
        };
        s.tabs[idx].muted = muted;
        push_toast(s, if muted { "Tab muted" } else { "Tab unmuted" }, false);
        return true;
    }
    if action == "action:duplicate_tab" {
        let u = if s.tabs[s.active].is_new_tab() {
            "about:blank".to_string()
        } else {
            s.tabs[s.active].url.clone()
        };
        new_tab_with_url(s, &u, true);
        return true;
    }
    if action == "action:close_tabs_right" {
        let a = s.active;
        let to_close: Vec<usize> = ((a + 1)..s.tabs.len())
            .filter(|&i| !s.tabs[i].pinned)
            .rev()
            .collect();
        let closed = to_close.len();
        for i in to_close {
            close_tab(s, i);
        }
        if closed > 0 {
            push_toast(s, format!("Closed {closed} tab(s) to the right"), false);
        }
        return true;
    }
    if action == "action:toggle_sleep" {
        s.settings.sleep_tabs_enabled = !s.settings.sleep_tabs_enabled;
        store::save_settings(&s.settings);
        refresh_internal_if_needed(s);
        return true;
    }
    if action == "action:toggle_realtime_compress" {
        s.settings.realtime_compress = !s.settings.realtime_compress;
        s.wv.set_realtime_compress(s.settings.realtime_compress);
        store::save_settings(&s.settings);
        refresh_internal_if_needed(s);
        return true;
    }
    if action == "action:toggle_keep_awake" {
        let idx = s.active;
        let next = !s.tabs[idx].keep_awake;
        s.tabs[idx].keep_awake = next;
        let tid = s.tabs[idx].id;
        s.wv.set_keep_awake(tid, next);
        s.tabs[idx].status = if next {
            "Tab kept awake (audio/video will not sleep)".into()
        } else {
            "Keep awake disabled".into()
        };
        return true;
    }
    if let Some(id) = action.strip_prefix("action:install_cws:") {
        spawn_store_install(s, extstore::StoreKind::Chrome, id.trim().to_string());
        return true;
    }
    if let Some(slug) = action.strip_prefix("action:install_amo:") {
        spawn_store_install(s, extstore::StoreKind::Firefox, slug.trim().to_string());
        return true;
    }
    if action == "action:trim_mem" {
        let susp = s.wv.suspend_background_tabs(true);
        let (_, ws, priv_u) = memopt::trim_working_set_aggressive();
        s.ram_ws_mb = ws;
        s.ram_priv_mb = priv_u;
        s.rt_trims += 1;
        s.tabs[s.active].status = format!(
            "memory trimmed ({ws:.1} MB working set, {susp} background tabs suspended)"
        );
        push_toast(s, format!("RAM trimmed ({ws:.1} MB WS)"), false);
        refresh_internal_if_needed(s);
        return true;
    }
    if let Some(rest) = action.strip_prefix("action:import_all:") {
        if let Ok(idx) = rest.parse::<usize>() {
            if s.detected_browsers.is_empty() {
                s.refresh_detected_browsers();
            }
            if let Some(src) = s.detected_browsers.get(idx).cloned() {
                let rep = import::import_all(&src);
                apply_import_report(s, rep);
                refresh_internal_if_needed(s);
            }
        }
        return true;
    }
    if let Some(rest) = action.strip_prefix("action:import_bm:") {
        if let Ok(idx) = rest.parse::<usize>() {
            if s.detected_browsers.is_empty() {
                s.refresh_detected_browsers();
            }
            if let Some(src) = s.detected_browsers.get(idx).cloned() {
                let rep = import::import_bookmarks(&src);
                apply_import_report(s, rep);
                refresh_internal_if_needed(s);
            }
        }
        return true;
    }
    if let Some(rest) = action.strip_prefix("action:import_hist:") {
        if let Ok(idx) = rest.parse::<usize>() {
            if s.detected_browsers.is_empty() {
                s.refresh_detected_browsers();
            }
            if let Some(src) = s.detected_browsers.get(idx).cloned() {
                let rep = import::import_history(&src);
                apply_import_report(s, rep);
                refresh_internal_if_needed(s);
            }
        }
        return true;
    }
    if let Some(rest) = action.strip_prefix("action:import_ext:") {
        if let Ok(idx) = rest.parse::<usize>() {
            if s.detected_browsers.is_empty() {
                s.refresh_detected_browsers();
            }
            if let Some(src) = s.detected_browsers.get(idx).cloned() {
                let rep = import::import_extensions(&src);
                apply_import_report(s, rep);
                refresh_internal_if_needed(s);
            }
        }
        return true;
    }
    if let Some(rest) = action.strip_prefix("action:policy:") {
        if let Ok(idx) = rest.parse::<usize>() {
            if idx <= 2 {
                s.settings.engine_policy = idx;
                store::save_settings(&s.settings);
                refresh_internal_if_needed(s);
            }
        }
        return true;
    }
    if let Some(rest) = action.strip_prefix("action:engine:") {
        if let Ok(idx) = rest.parse::<usize>() {
            if idx < store::SEARCH_ENGINES.len() {
                s.settings.search_engine = idx;
                store::save_settings(&s.settings);
                s.tabs[s.active].status =
                    format!("Search engine: {}", store::SEARCH_ENGINES[idx].0);
                refresh_internal_if_needed(s);
            }
        }
        return true;
    }
    if action == "action:google_signin" {
        s.profile_open = false;
        let url = if s.settings.google_account.contains('@') {
            format!(
                "https://accounts.google.com/AccountChooser?Email={}&continue=https://myaccount.google.com/",
                net::url_encode(&s.settings.google_account)
            )
        } else {
            "https://accounts.google.com/ServiceLogin?continue=https://myaccount.google.com/"
                .to_string()
        };
        navigate_mode(s, &url, true, Some(EngineMode::Pro));
        return true;
    }
    if action == "action:google_signout" {
        s.settings.google_account.clear();
        s.google_session_active = false;
        s.wv.set_google_email_hint("");
        store::save_settings(&s.settings);
        refresh_internal_if_needed(s);
        return true;
    }
    if action == "action:switch_to_pro" {
        let u = s.tabs[s.active].url.clone();
        if u.starts_with("http://") || u.starts_with("https://") {
            navigate_mode(s, &u, false, Some(EngineMode::Pro));
        }
        return true;
    }
    if action == "action:switch_to_lite" {
        let u = s.tabs[s.active].url.clone();
        if u.starts_with("http://") || u.starts_with("https://") {
            navigate_mode(s, &u, false, Some(EngineMode::Lite));
            push_toast(s, "Switched tab to Lite mode", false);
        }
        return true;
    }
    if action == "action:new_private_tab" {
        if s.tabs.len() >= MAX_TABS {
            push_toast(s, "Maximum tab limit reached", true);
            return true;
        }
        let id = s.next_tab_id;
        s.next_tab_id += 1;
        let idx = s.tabs.len();
        let mut tab = Tab::new(id, "about:blank".into());
        tab.private = true;
        tab.url.clear();
        tab.title = "Private Tab".into();
        tab.status = "private (no history/session saved)".into();
        s.tabs.push(tab);
        s.active = idx;
        focus_url_for_new_tab(s);
        sync_tab_pill_anim(s);
        push_toast(s, "Private tab opened", false);
        return true;
    }
    if action == "action:toggle_gpu_sandbox" {
        s.settings.gpu_sandbox_oop = !s.settings.gpu_sandbox_oop;
        s.wv.set_gpu_sandbox_oop(s.settings.gpu_sandbox_oop);
        store::save_settings(&s.settings);
        push_toast(
            s,
            if s.settings.gpu_sandbox_oop {
                "Hardened OOP GPU enabled — restart Lumen to apply"
            } else {
                "Ultra-Light In-Proc GPU enabled — restart Lumen to apply"
            },
            false,
        );
        refresh_internal_if_needed(s);
        return true;
    }
    if action == "action:dismiss_prompt" {
        s.sec_prompt = None;
        s.sync_webview();
        return true;
    }
    if action == "action:open_downloads" {
        navigate(s, "lumen://downloads", true);
        return true;
    }
    if action == "action:clear_downloads" {
        store::clear_downloads();
        push_toast(s, "Download history cleared", false);
        refresh_internal_if_needed(s);
        return true;
    }
    if action == "action:warning_back" {
        go_history(s, -1);
        return true;
    }
    if action == "action:warning_home" {
        navigate(s, "about:blank", true);
        return true;
    }
    if let Some(d) = action.strip_prefix("action:open_ext_ui:") {
        let dpi = s.dpi;
        let anchor = (s.size.0 - sc(150, dpi), top_h(dpi));
        let u = s.tabs[s.active].url.clone();
        let t = s.tabs[s.active].title.clone();
        match s.wv.open_extension_ui(d, false, anchor, dpi, (&u, &t)) {
            Ok(msg) => {
                s.ext_ui_opened += 1;
                s.tabs[s.active].status = msg;
            }
            Err(e) => s.tabs[s.active].status = e,
        }
        return true;
    }
    if let Some(d) = action.strip_prefix("action:open_ext_opts:") {
        let dpi = s.dpi;
        let anchor = (s.size.0 - sc(150, dpi), top_h(dpi));
        let u = s.tabs[s.active].url.clone();
        let t = s.tabs[s.active].title.clone();
        match s.wv.open_extension_ui(d, true, anchor, dpi, (&u, &t)) {
            Ok(msg) => {
                s.ext_ui_opened += 1;
                s.tabs[s.active].status = msg;
            }
            Err(e) => s.tabs[s.active].status = e,
        }
        return true;
    }
    if action == "action:install_sample_ext" {
        match WebViewManager::create_sample_mv3_extension() {
            Ok(dir) => match s.wv.install_extension_now(&dir) {
                Ok(()) => {
                    s.refresh_ext_cache();
                    if s.wv.is_booted() && !s.wv.extensions_enabled_in_env() {
                        s.tabs[s.active].status =
                            "Extension installed — restart Lumen to activate in Pro engine".into();
                        push_toast(
                            s,
                            "Extension installed — restart Lumen to activate in Pro engine",
                            false,
                        );
                    } else {
                        s.tabs[s.active].status =
                            "Installed LumenBooster MV3 extension (active in Pro engine)".into();
                    }
                }
                Err(e) => s.tabs[s.active].status = format!("error: extension: {e}"),
            },
            Err(e) => s.tabs[s.active].status = format!("error: extension: {e}"),
        }
        refresh_internal_if_needed(s);
        return true;
    }
    if action == "action:cleanup_exts" {
        let removed = store::cleanup_wv2_extensions();
        s.refresh_ext_cache();
        s.wv.sync_profile_extensions();
        s.ext_store_status =
            format!("Cleanup done: {removed} duplicate / built-in system extensions removed.");
        s.tabs[s.active].status = s.ext_store_status.clone();
        refresh_internal_if_needed(s);
        return true;
    }
    if let Some(d) = action.strip_prefix("action:del_ext:") {
        store::remove_wv2_extension_dir(d);
        s.refresh_ext_cache();
        s.wv.sync_profile_extensions();
        refresh_internal_if_needed(s);
        return true;
    }
    if action == "action:clear_cookies" {
        net::clear_cookies();
        let pro_ok = s.wv.clear_browsing_cookies();
        let msg = if pro_ok {
            "All cookies cleared (Lite + Pro)"
        } else {
            "Lite cookies cleared (Pro engine not booted)"
        };
        s.tabs[s.active].status = msg.into();
        push_toast(s, msg, false);
        refresh_internal_if_needed(s);
        return true;
    }
    if action == "action:clear_all_site_data" {
        cache::clear_all();
        net::clear_cookies();
        let _ = s.wv.clear_browsing_data_all();
        s.clear_history_all();
        store::clear_downloads();
        store::clear_session();
        s.closed_tabs.clear();
        s.favicons.clear();
        s.favicons_order.clear();
        let fav_dir = crate::json::app_dir().join("favicons");
        if fav_dir.is_dir() {
            let _ = std::fs::remove_dir_all(&fav_dir);
        }
        for t in &mut s.tabs {
            let keep = if t.is_new_tab() {
                "about:blank".to_string()
            } else {
                t.url.clone()
            };
            t.hist.clear();
            t.hist.push(keep);
            t.hist_pos = 0;
        }
        s.prefetched.clear();
        s.tabs[s.active].status = "all browsing data cleared".into();
        push_toast(s, "All browsing data cleared", false);
        refresh_internal_if_needed(s);
        return true;
    }
    if action == "action:clear_cache" {
        cache::clear_all();
        net::clear_cookies();
        let _ = s.wv.clear_browsing_cookies();
        let _ = s.wv.clear_browsing_cache();
        s.prefetched.clear();
        s.tabs[s.active].status = "cache and cookies cleared".into();
        push_toast(s, "Cache and cookies cleared", false);
        refresh_internal_if_needed(s);
        return true;
    }
    if action == "action:clear_history" {
        s.clear_history_all();
        push_toast(s, "Browsing history cleared", false);
        refresh_internal_if_needed(s);
        return true;
    }
    if let Some(u) = action.strip_prefix("action:del_bm:") {
        store::remove_bookmark(u);
        s.bookmarks = store::bookmarks();
        refresh_internal_if_needed(s);
        return true;
    }
    false
}

pub fn refresh_internal_if_needed(s: &mut State) {
    let cur = s.tabs[s.active].url.clone();
    if let Some(page) = cur.strip_prefix("lumen://") {
        let doc = internal::build_internal(page, &s.settings, &s.internal_stats());
        let t = &mut s.tabs[s.active];
        t.title = doc.title.clone();
        t.doc = doc;
        t.layout_done = false;
    }
}

pub fn navigate(s: &mut State, input: &str, push: bool) {
    navigate_full(s, input, push, true, None, None, true);
}

pub fn navigate_from_web(s: &mut State, input: &str, push: bool) {
    let trimmed = input.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("action:") || lower.starts_with("lumen:") {
        s.blocked += 1;
        push_toast(s, "Blocked internal link from web page", true);
        return;
    }
    navigate_full(s, trimmed, push, true, None, None, false);
}

pub fn navigate_mode(s: &mut State, input: &str, push: bool, forced: Option<EngineMode>) {
    navigate_full(s, input, push, true, None, forced, true);
}

pub fn navigate_full(
    s: &mut State,
    input: &str,
    push: bool,
    allow_cache: bool,
    post_body: Option<String>,
    forced_mode: Option<EngineMode>,
    allow_internal_actions: bool,
) {
    if input.trim_start().len() >= 7
        && input.trim_start()[..7].eq_ignore_ascii_case("action:")
    {
        if !allow_internal_actions {
            s.blocked += 1;
            push_toast(s, "Blocked privileged action from web content", true);
            return;
        }
        if handle_action(s, input) {
            s.sync_webview();
            unsafe { InvalidateRect(s.hwnd, std::ptr::null(), 0) };
            return;
        }
    }
    s.close_overlays();
    s.omni_sel = None;
    s.focused_form = None;
    s.sel_start_line = None;
    s.sel_end_line = None;

    let target = match normalize(input, s.settings.search_engine) {
        Ok(t) => t,
        Err(e) => {
            s.tabs[s.active].status = format!("BLOCKED: {e}");
            s.tabs[s.active].security_warning = Some(format!("BLOCKED: {e}"));
            s.blocked += 1;
            push_toast(s, format!("Blocked unsafe URL: {e}"), true);
            s.sync_webview();
            unsafe { InvalidateRect(s.hwnd, std::ptr::null(), 0) };
            return;
        }
    };

    match target {
        security::Target::Blank => {
            let tab = &mut s.tabs[s.active];
            if push && tab.hist.get(tab.hist_pos).map(|s| s.as_str()) != Some("about:blank") {
                tab.hist.truncate(tab.hist_pos + 1);
                tab.hist.push("about:blank".into());
                tab.hist_pos = tab.hist.len() - 1;
            }
            tab.engine = EngineMode::Lite;
            tab.discarded = false;
            tab.shield_paused = false;
            tab.trackers_stripped = 0;
            tab.security_warning = None;
            tab.nav_gen += 1;
            tab.url.clear();
            tab.final_url = "about:blank".into();
            tab.status = "ready (new tab)".into();
            tab.loading = false;
            tab.doc = Document::default();
            tab.lines.clear();
            tab.image_boxes.clear();
            tab.table_rows.clear();
            tab.form_boxes.clear();
            tab.hr_boxes.clear();
            tab.images.clear();
            tab.form_values.clear();
            tab.title = "New Tab".into();
            tab.layout_done = false;
            tab.set_scroll_immediate(0);
            s.navs += 1;
            focus_url_for_new_tab(s);
            s.sync_webview();
            unsafe { InvalidateRect(s.hwnd, std::ptr::null(), 0) };
        }
        security::Target::Internal(page) => {
            let full = format!("lumen://{page}");
            let doc = internal::build_internal(&page, &s.settings, &s.internal_stats());
            let tab = &mut s.tabs[s.active];
            if push && tab.hist.get(tab.hist_pos) != Some(&full) {
                tab.hist.truncate(tab.hist_pos + 1);
                tab.hist.push(full.clone());
                tab.hist_pos = tab.hist.len() - 1;
            }
            tab.engine = EngineMode::Lite;
            tab.discarded = false;
            tab.shield_paused = false;
            tab.trackers_stripped = 0;
            tab.security_warning = None;
            tab.nav_gen += 1;
            tab.url = full.clone();
            tab.final_url = full;
            tab.title = doc.title.clone();
            tab.status = format!("ready · {}", tab.title);
            tab.loading = false;
            tab.last_fetch_ms = 0;
            tab.from_cache = true;
            tab.doc = doc;
            tab.images.clear();
            tab.form_values.clear();
            tab.layout_done = false;
            tab.set_scroll_immediate(0);
            let cp = tab.url.len();
            if page == "welcome" {
                s.onboard_step = 0;
                s.anim.onboard_slide.snap(0.0);
            } else if page == "ticket" {
                s.ticket.opened_at = Instant::now();
            }
            s.navs += 1;
            s.url_focus = false;
            s.url_selected_all = false;
            s.caret_pos = cp;
            s.sync_webview();
            unsafe { InvalidateRect(s.hwnd, std::ptr::null(), 0) };
        }
        security::Target::Web(raw_url) => {
            let (url, stripped_cnt) = if s.settings.strip_tracking {
                let cleaned = security::strip_tracking_params(&raw_url);
                let diff = if cleaned != raw_url {
                    count_query_params(&raw_url).saturating_sub(count_query_params(&cleaned)).max(1)
                } else {
                    0
                };
                (cleaned, diff)
            } else {
                (raw_url, 0)
            };
            let h_fav = host_of(&url);
            let h_clean = h_fav.trim().to_ascii_lowercase();
            let threat_hit = security::is_known_threat_host(&h_clean);
            let homo_warn = s.settings.homograph_guard && security::is_suspicious_homograph(&h_clean);
            let shield_paused = s.is_host_shield_paused(&h_clean);

            if threat_hit {
                s.blocked += 1;
                s.homograph_blocked += 1;
                let doc = internal::build_internal("warning", &s.settings, &s.internal_stats());
                let t = &mut s.tabs[s.active];
                t.engine = EngineMode::Lite;
                t.loading = false;
                t.url = url.clone();
                t.final_url = "lumen://warning".into();
                t.title = "Security Warning".into();
                t.status = format!("BLOCKED: flagged threat domain ({h_clean})");
                t.security_warning = Some(format!(
                    "Blocked known phishing/malware host: {h_clean}"
                ));
                t.doc = doc;
                t.layout_done = false;
                push_toast(s, format!("Blocked dangerous site: {h_clean}"), true);
                s.sync_webview();
                unsafe { InvalidateRect(s.hwnd, std::ptr::null(), 0) };
                return;
            }

            let use_pro = match forced_mode {
                Some(EngineMode::Pro) => true,
                Some(EngineMode::Lite) => false,
                None => adblock::needs_pro_engine(&url, s.settings.engine_policy),
            };

            let idx = s.active;
            let tab_id = s.tabs[idx].id;
            {
                let tab = &mut s.tabs[idx];
                tab.manual_lite = forced_mode == Some(EngineMode::Lite);
                if push && tab.hist.get(tab.hist_pos) != Some(&url) {
                    tab.hist.truncate(tab.hist_pos + 1);
                    tab.hist.push(url.clone());
                    tab.hist_pos = tab.hist.len() - 1;
                }
                tab.nav_gen += 1;
                tab.discarded = false;
                tab.shield_paused = shield_paused;
                tab.trackers_stripped = stripped_cnt;
                tab.security_warning = if homo_warn {
                    Some(format!("Suspicious look-alike domain (IDN homograph): {h_clean}"))
                } else {
                    None
                };
                tab.url = url.clone();
                tab.final_url = url.clone();
                tab.loading = true;
                tab.load_started = Instant::now();
                tab.from_cache = false;
            }
            if stripped_cnt > 0 {
                s.tracking_stripped += stripped_cnt as u64;
            }
            if homo_warn {
                s.homograph_blocked += 1;
                push_toast(s, format!("Warning: look-alike domain {h_clean}"), true);
            }
            s.navs += 1;
            s.url_focus = false;
            s.url_selected_all = false;
            s.caret_pos = url.len();
            s.record_history(&url);
            if s.deferred_warmup.is_none() {
                request_favicon(s, &h_fav);
            }

            if use_pro {
                let bounds = s.wv_bounds();
                {
                    let tab = &mut s.tabs[idx];
                    tab.engine = EngineMode::Pro;
                    tab.status = "Starting Pro engine…".into();
                    tab.doc = Document::default();
                    tab.lines.clear();
                    tab.images.clear();
                }
                if s.private_mode || s.tabs[idx].private {
                    s.wv.open_or_navigate_private(tab_id, &url, bounds);
                } else {
                    s.wv.open_or_navigate(tab_id, &url, bounds);
                }
                s.sync_webview();
                unsafe { InvalidateRect(s.hwnd, std::ptr::null(), 0) };
                return;
            }

            let nav_gen = s.tabs[idx].nav_gen;
            {
                let tab = &mut s.tabs[idx];
                tab.engine = EngineMode::Lite;
                tab.status = "loading…".into();
                tab.doc = Document::default();
                tab.lines.clear();
                tab.image_boxes.clear();
                tab.table_rows.clear();
                tab.form_boxes.clear();
                tab.hr_boxes.clear();
                tab.images.clear();
                tab.form_values.clear();
                tab.title.clear();
                tab.layout_done = false;
                tab.set_scroll_immediate(0);
            }
            s.sync_webview();

            if allow_cache && post_body.is_none() {
                if let Some(hit) = cache::get_page(&url) {
                    let resp = net::PageResponse {
                        status: hit.status,
                        final_url: hit.final_url,
                        body: hit.body,
                        raw_bytes: Vec::new(),
                        is_download: false,
                        elapsed_ms: 0,
                        from_cache: true,
                    };
                    apply_page_response(s, tab_id, nav_gen, resp);
                    unsafe { InvalidateRect(s.hwnd, std::ptr::null(), 0) };
                    return;
                }
            }

            unsafe { InvalidateRect(s.hwnd, std::ptr::null(), 0) };
            let tx = s.tx.clone();
            std::thread::spawn(move || {
                let r = net::fetch_page(&url, allow_cache, post_body.as_deref());
                let _ = tx.send(FetchMsg {
                    tab_id,
                    nav_gen,
                    result: r,
                });
                net::notify_ui();
            });
        }
    }
}

pub fn apply_page_response(s: &mut State, tab_id: u64, nav_gen: u64, resp: net::PageResponse) {
    let Some(tab_idx) = s.tab_idx_by_id(tab_id) else {
        return;
    };
    if s.tabs[tab_idx].nav_gen != nav_gen || s.tabs[tab_idx].engine != EngineMode::Lite {
        return;
    }

    if resp.is_download {
        match net::save_download(&resp.final_url, &resp.raw_bytes) {
            Ok((name, path)) => {
                let kb = (resp.raw_bytes.len() / 1024).max(1);
                store::add_download(&name, &path.to_string_lossy(), &resp.final_url, kb);
                let doc = internal::build_internal("downloads", &s.settings, &s.internal_stats());
                let t = &mut s.tabs[tab_idx];
                t.loading = false;
                t.status = format!("downloaded: {name} ({kb} KB) -> Downloads");
                t.doc = doc;
                t.title = format!("Downloaded: {name}");
                t.layout_done = false;
            }
            Err(e) => {
                s.tabs[tab_idx].loading = false;
                s.tabs[tab_idx].status = format!("error: download: {e}");
            }
        }
        return;
    }

    if resp.from_cache {
        s.cache_hits += 1;
    }

    let clean = security::sanitize_html(&resp.body);
    let mut doc = html::parse(&clean);
    let ddg_host = host_of(&resp.final_url).to_ascii_lowercase();
    if ddg_host == "lite.duckduckgo.com" || ddg_host == "html.duckduckgo.com" {
        if let Some(hits) = search::parse(&clean) {
            doc.blocks.clear();
            doc.results = hits;
        }
    }

    if s.settings.engine_policy == 1
        && !s.tabs[tab_idx].manual_lite
        && doc.results.is_empty()
        && doc.forms.is_empty()
        && resp.body.len() < 1_000_000
        && security::has_script_hint(&resp.body)
    {
        let word_cnt: usize = doc
            .blocks
            .iter()
            .map(|b| {
                b.spans
                    .iter()
                    .map(|sp| sp.text.split_whitespace().count())
                    .sum::<usize>()
            })
            .sum();
        if word_cnt < 5 && tab_idx == s.active {
            let u = resp.final_url.clone();
            navigate_mode(s, &u, false, Some(EngineMode::Pro));
            s.tabs[tab_idx].status = "JS app detected — opened in Pro mode".into();
            return;
        }
    }

    let mut img_urls: Vec<String> = Vec::new();
    let mut seen_img = HashSet::new();
    let base_url = resp.final_url.clone();
    if s.settings.images_enabled {
        for b in &doc.blocks {
            if let Kind::Image { src, .. } = &b.kind {
                if let Some(full) = security::safe_href(src, &base_url) {
                    if seen_img.insert(full.clone()) {
                        img_urls.push(full);
                        if img_urls.len() >= 14 {
                            break;
                        }
                    }
                }
            }
        }
    }

    let mut fvals = HashMap::new();
    for (bi, b) in doc.blocks.iter().enumerate() {
        if let Kind::FormControl {
            kind: ControlKind::TextInput | ControlKind::Password,
            value,
            ..
        } = &b.kind
        {
            fvals.insert(bi, value.clone());
        }
    }

    let kb = resp.body.len() / 1024;
    let cache_tag = if resp.from_cache { " · cache" } else { "" };
    let title = doc.title.clone();
    let mut status = format!(
        "ready ({}, {} KB, {} ms{cache_tag})",
        resp.status, kb, resp.elapsed_ms
    );
    if !title.is_empty() {
        status.push_str(&format!(" · {title}"));
    }

    let final_h = {
        let t = &mut s.tabs[tab_idx];
        t.final_url = resp.final_url;
        t.loading = false;
        t.last_fetch_ms = resp.elapsed_ms;
        t.from_cache = resp.from_cache;
        t.doc = doc;
        t.form_values = fvals;
        t.status = status;
        t.title = title;
        t.lines.clear();
        t.layout_done = false;
        host_of(&t.final_url)
    };
    s.sync_tab_security(tab_idx);
    request_favicon(s, &final_h);

    if !resp.raw_bytes.is_empty() && !img_urls.is_empty() {
        if let Some(dec) =
            image::decode_to_bitmap(&resp.raw_bytes, 660, 440, to_argb(s.theme.main_bg))
        {
            s.tabs[tab_idx].images.insert(img_urls[0].clone(), dec);
        }
        return;
    }

    if !img_urls.is_empty() {
        let workers = img_urls.len().min(4);
        let list = Arc::new(img_urls);
        let cursor = Arc::new(AtomicUsize::new(0));
        for _ in 0..workers {
            let list_c = list.clone();
            let cur_c = cursor.clone();
            let img_tx = s.img_tx.clone();
            std::thread::spawn(move || {
                loop {
                    let i = cur_c.fetch_add(1, Ordering::Relaxed);
                    let Some(src) = list_c.get(i) else {
                        break;
                    };
                    if let Ok(bytes) = net::fetch_image_bytes(src) {
                        if img_tx
                            .send(ImgMsg {
                                tab_id,
                                nav_gen,
                                src: src.clone(),
                                bytes,
                            })
                            .is_err()
                        {
                            break;
                        }
                        net::notify_ui();
                    }
                }
            });
        }
    }
}

pub fn submit_form(s: &mut State, form_id: usize) {
    let tab = &s.tabs[s.active];
    let Some(fdef) = tab.doc.forms.get(form_id).cloned() else {
        return;
    };
    let mut pairs: Vec<(String, String)> = fdef.hidden.clone();
    for (bi, b) in tab.doc.blocks.iter().enumerate() {
        if let Kind::FormControl {
            form_id: fid,
            kind: ControlKind::TextInput | ControlKind::Password,
            name,
            ..
        } = &b.kind
        {
            if *fid == form_id && !name.is_empty() {
                let val = tab.form_values.get(&bi).cloned().unwrap_or_default();
                pairs.push((name.clone(), val));
            }
        }
    }
    let query = pairs
        .iter()
        .map(|(k, v)| format!("{}={}", net::url_encode(k), net::url_encode(v)))
        .collect::<Vec<_>>()
        .join("&");

    let base = tab.final_url.clone();
    if fdef.action == "action:store_search" && base.starts_with("lumen://") {
        let q_raw = pairs
            .first()
            .map(|(_, v)| v.trim().to_string())
            .unwrap_or_default();
        if q_raw.is_empty() {
            return;
        }
        if let Some((kind, id)) = extstore::detect_store_target(&q_raw) {
            spawn_store_install(s, kind, id);
        } else {
            spawn_firefox_search(s, q_raw);
        }
        s.sync_webview();
        unsafe { InvalidateRect(s.hwnd, std::ptr::null(), 0) };
        return;
    }
    let target = if fdef.action.is_empty() {
        base
    } else {
        match security::safe_href(&fdef.action, &base) {
            Some(u) => u,
            None => {
                s.tabs[s.active].status = "BLOCKED: unsafe form target".into();
                s.blocked += 1;
                return;
            }
        }
    };

    if fdef.method == "POST" {
        navigate_full(s, &target, true, false, Some(query), None, false);
    } else {
        let sep = if target.contains('?') { '&' } else { '?' };
        let full = if query.is_empty() {
            target
        } else {
            format!("{target}{sep}{query}")
        };
        navigate_full(s, &full, true, false, None, None, false);
    }
}

pub fn toggle_active_engine(s: &mut State) {
    let cur = s.tabs[s.active].url.clone();
    if !cur.starts_with("http://") && !cur.starts_with("https://") {
        return;
    }
    let next = if s.tabs[s.active].engine == EngineMode::Lite {
        EngineMode::Pro
    } else {
        EngineMode::Lite
    };
    navigate_mode(s, &cur, false, Some(next));
}

pub fn go_history(s: &mut State, delta: isize) {
    let tab = &mut s.tabs[s.active];
    if tab.engine == EngineMode::Pro {
        let tid = tab.id;
        let handled = if delta < 0 {
            s.wv.go_back(tid)
        } else {
            s.wv.go_forward(tid)
        };
        if handled {
            return;
        }
    }
    let tab = &mut s.tabs[s.active];
    let new_pos = tab.hist_pos as isize + delta;
    if new_pos < 0 || new_pos >= tab.hist.len() as isize {
        return;
    }
    tab.hist_pos = new_pos as usize;
    let url = tab.hist[tab.hist_pos].clone();
    navigate(s, &url, false);
}

pub fn sync_tab_pill_anim(s: &mut State) {
    s.fullscreen_origin = None;
    let tw = crate::ui::hit::tab_width(s.tabs.len(), s.size.0, s.dpi);
    let x = sc(44, s.dpi) + s.active as i32 * tw;
    s.anim.tab_pill_x.set_target(x as f32);
    s.anim.tab_pill_w.set_target(tw as f32);
}

pub fn handle_onboard_click(s: &mut State, cmd: &str) {
    if cmd == "onboard:theme:dark" {
        s.settings.dark_mode = true;
        s.theme = Theme::for_theme(true, s.settings.accent_color);
        s.wv.dark_ui = true;
        store::save_settings(&s.settings);
        unsafe { apply_dwm_theme(s.hwnd, &s.theme) };
    } else if cmd == "onboard:theme:light" {
        s.settings.dark_mode = false;
        s.theme = Theme::for_theme(false, s.settings.accent_color);
        s.wv.dark_ui = false;
        store::save_settings(&s.settings);
        unsafe { apply_dwm_theme(s.hwnd, &s.theme) };
    } else if let Some(rest) = cmd.strip_prefix("onboard:accent:") {
        if let Ok(idx) = rest.parse::<usize>() {
            s.settings.accent_color = idx % crate::theme::ACCENT_COUNT;
            s.theme = Theme::for_theme(s.settings.dark_mode, s.settings.accent_color);
            store::save_settings(&s.settings);
            unsafe { apply_dwm_theme(s.hwnd, &s.theme) };
        }
    } else if let Some(rest) = cmd.strip_prefix("onboard:engine:") {
        if let Ok(idx) = rest.parse::<usize>() {
            if idx < store::SEARCH_ENGINES.len() {
                s.settings.search_engine = idx;
                store::save_settings(&s.settings);
            }
        }
    } else if let Some(rest) = cmd.strip_prefix("onboard:step:") {
        if let Ok(next) = rest.parse::<usize>() {
            let next = next.min(2);
            if next != s.onboard_step {
                let offset = if next > s.onboard_step { 220.0 } else { -220.0 };
                s.onboard_step = next;
                s.anim.onboard_slide.snap(offset);
                s.anim.onboard_slide.set_target(0.0);
                if next == 2 {
                    s.refresh_detected_browsers();
                }
            }
        }
    } else if let Some(rest) = cmd.strip_prefix("onboard:import:") {
        if let Ok(idx) = rest.parse::<usize>() {
            if s.detected_browsers.is_empty() {
                s.refresh_detected_browsers();
            }
            if let Some(src) = s.detected_browsers.get(idx).cloned() {
                let rep = import::import_all(&src);
                apply_import_report(s, rep);
            }
        }
    } else if cmd == "onboard:finish" {
        s.settings.onboarded = true;
        store::save_settings(&s.settings);
        navigate(s, "about:blank", false);
    }
}

fn open_mailto_shell(hwnd: HWND, uri: &str) {
    type FnShellExecuteW = unsafe extern "system" fn(
        HWND,
        *const u16,
        *const u16,
        *const u16,
        *const u16,
        i32,
    ) -> isize;
    static SHELL_EXEC: OnceLock<Option<usize>> = OnceLock::new();
    if !uri.starts_with("mailto:") {
        return;
    }
    let Some(addr) = *SHELL_EXEC.get_or_init(|| unsafe {
        let lib_w = wide("shell32.dll");
        let h = windows_sys::Win32::System::LibraryLoader::LoadLibraryW(lib_w.as_ptr());
        if h.is_null() {
            return None;
        }
        windows_sys::Win32::System::LibraryLoader::GetProcAddress(h, b"ShellExecuteW\0".as_ptr())
            .map(|p| p as usize)
    }) else {
        return;
    };
    unsafe {
        let f: FnShellExecuteW = std::mem::transmute(addr);
        let op = wide("open");
        let file = wide(uri);
        let _ = f(hwnd, op.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), 1);
    }
}

pub fn handle_ticket_click(s: &mut State, hwnd: HWND, cmd: &str) {
    if let Some(rest) = cmd.strip_prefix("ticket:cat:") {
        if let Ok(idx) = rest.parse::<usize>() {
            if idx < ticket::CATEGORIES_EN.len() {
                s.ticket.category = idx;
            }
        }
    } else if let Some(rest) = cmd.strip_prefix("ticket:field:") {
        if let Ok(fid) = rest.parse::<usize>() {
            s.ticket.active_field = fid.min(3);
            s.url_focus = false;
            s.focused_form = None;
            s.blink_on = true;
        }
    } else if cmd == "ticket:toggle_diag" {
        s.ticket.include_diag = !s.ticket.include_diag;
    } else if cmd == "ticket:copy" {
        if let Some(txt) = &s.ticket.last_report_text {
            clipboard::copy_text(hwnd, txt);
            s.ticket.status_ok = true;
            s.ticket.status_msg = "Ticket copied to clipboard.".into();
        }
    } else if cmd == "ticket:mailto" {
        if let Some(uri) = &s.ticket.last_mailto {
            open_mailto_shell(hwnd, uri);
        }
    } else if cmd == "ticket:submit" {
        let elapsed = s.ticket.opened_at.elapsed().as_secs_f32();
        let cooldown = s
            .ticket
            .last_submit
            .map(|t| t.elapsed().as_secs_f32())
            .unwrap_or(999.0);
        let inp = ticket::TicketInput {
            category: s.ticket.category,
            from_email: &s.ticket.from_email,
            title: &s.ticket.title,
            description: &s.ticket.description,
            honeypot: &s.ticket.honeypot,
            challenge_expected: s.ticket.math_a + s.ticket.math_b,
            challenge_answer: &s.ticket.math_answer,
            elapsed_secs: elapsed,
            keystrokes: s.ticket.keystrokes,
            cooldown_secs: cooldown,
            seen_hashes: &s.ticket.seen_hashes,
        };
        match ticket::validate_ticket(&inp) {
            Ok(h) => {
                let cat = ticket::CATEGORIES_EN
                    .get(s.ticket.category)
                    .copied()
                    .unwrap_or("Other");
                let diag = if s.ticket.include_diag {
                    Some(format!(
                        "Version: Lumen 0.1.0\nWorking Set: {:.1} MB ({} procs)\nPrivate RAM: {:.1} MB\nDPI: {}\nOOM Recoveries: {}",
                        s.ram_ws_mb, s.ram_procs, s.ram_priv_mb, s.dpi, s.oom_recoveries
                    ))
                } else {
                    None
                };
                let body = ticket::format_ticket_report(
                    cat,
                    &s.ticket.from_email,
                    &s.ticket.title,
                    &s.ticket.description,
                    diag.as_deref(),
                );
                let mailto = ticket::build_mailto_uri(cat, &s.ticket.title, &body);
                match ticket::save_ticket_locally(&body) {
                    Ok(path) => {
                        s.ticket.seen_hashes.insert(h);
                        s.ticket.last_submit = Some(Instant::now());
                        s.ticket.saved_path = Some(path.clone());
                        s.ticket.last_mailto = Some(mailto);
                        s.ticket.last_report_text = Some(body);
                        s.ticket.refresh_challenge();
                        s.ticket.status_ok = true;
                        s.ticket.status_msg = format!(
                            "Verified & saved locally ({path}). Automated background email delivery is currently paused — click 'Open in Mail App' to send to {}.",
                            ticket::SUPPORT_EMAIL
                        );
                    }
                    Err(e) => {
                        s.ticket.status_ok = false;
                        s.ticket.status_msg = format!("error saving ticket: {e}");
                    }
                }
            }
            Err(reason) => {
                s.ticket.status_ok = false;
                s.ticket.status_msg = reason.message_en().into();
            }
        }
    }
}

fn focus_url_for_new_tab(s: &mut State) {
    let tab = &mut s.tabs[s.active];
    tab.final_url = "about:blank".into();
    tab.url.clear();
    if tab.title.is_empty() {
        tab.title = "New Tab".into();
    }
    s.url_focus = true;
    s.url_selected_all = false;
    s.caret_pos = 0;
    s.blink_on = true;
    s.omni_sel = None;
    s.focused_form = None;
    s.find_active = false;
    s.close_overlays();
    // Keep New Tab emblem clean until the user types or clicks the address bar.
    s.omni_suggestions.clear();
    s.focus_host_window();
}

pub fn new_tab_with_url(s: &mut State, url: &str, switch: bool) {
    if s.tabs.len() >= MAX_TABS {
        return;
    }
    let id = s.next_tab_id;
    s.next_tab_id += 1;
    let idx = s.tabs.len();
    let mut tab = Tab::new(id, "about:blank".into());
    if url == "about:blank" {
        tab.url.clear();
        tab.title = "New Tab".into();
        tab.status = "ready (new tab)".into();
    }
    s.tabs.push(tab);
    let prev = s.active;
    s.active = idx;
    s.url_focus = false;
    if url != "about:blank" {
        navigate(s, url, false);
    }
    if !switch {
        s.active = prev;
    } else if url == "about:blank" {
        focus_url_for_new_tab(s);
    }
    sync_tab_pill_anim(s);
    s.sync_webview();
    unsafe { InvalidateRect(s.hwnd, std::ptr::null(), 0) };
}

pub fn new_tab(s: &mut State) {
    new_tab_with_url(s, "about:blank", true);
}

pub fn open_background_pro_tab(s: &mut State, url: &str) {
    if s.tabs.len() >= MAX_TABS {
        return;
    }
    let Ok(security::Target::Web(clean)) = security::classify(url) else {
        return;
    };
    let id = s.next_tab_id;
    s.next_tab_id += 1;
    let idx = s.tabs.len();
    let mut tab = Tab::new(id, clean.clone());
    tab.engine = EngineMode::Pro;
    tab.loading = true;
    tab.load_started = Instant::now();
    tab.status = "Pro background loading…".into();
    s.tabs.push(tab);
    s.sync_tab_security(idx);
    s.wv.open_background_tab(id, &clean);
}

pub fn new_private_tab_with_url(s: &mut State, url: &str, switch: bool) {
    if s.tabs.len() >= MAX_TABS {
        return;
    }
    let id = s.next_tab_id;
    s.next_tab_id += 1;
    let idx = s.tabs.len();
    let mut tab = Tab::new(id, "about:blank".into());
    tab.private = true;
    if url == "about:blank" {
        tab.url.clear();
        tab.title = "Private Tab".into();
        tab.status = "private (no history/session saved)".into();
    }
    s.tabs.push(tab);
    let prev = s.active;
    s.active = idx;
    s.url_focus = false;
    if url != "about:blank" {
        navigate(s, url, false);
    }
    if !switch {
        s.active = prev;
    } else if url == "about:blank" {
        focus_url_for_new_tab(s);
    }
    sync_tab_pill_anim(s);
    s.sync_webview();
    unsafe { InvalidateRect(s.hwnd, std::ptr::null(), 0) };
}

pub fn close_tab(s: &mut State, idx: usize) {
    if s.tabs.len() <= 1 || idx >= s.tabs.len() {
        return;
    }
    let closed_id = s.tabs[idx].id;
    let was_private = s.private_mode || s.tabs[idx].private;
    let closed_url = if s.tabs[idx].is_new_tab() {
        "about:blank".to_string()
    } else {
        s.tabs[idx].url.clone()
    };
    s.wv.close_tab(closed_id);
    if !was_private && closed_url != "about:blank" {
        s.closed_tabs.push(closed_url);
        if s.closed_tabs.len() > 20 {
            s.closed_tabs.remove(0);
        }
    }
    s.tabs.remove(idx);
    if idx < s.active {
        s.active -= 1;
    } else if s.active >= s.tabs.len() {
        s.active = s.tabs.len() - 1;
    }
    if s.tabs[s.active].is_new_tab() && s.tabs[s.active].url.is_empty() {
        focus_url_for_new_tab(s);
    } else {
        s.url_focus = false;
        if s.tabs[s.active].engine == EngineMode::Lite {
            s.focus_host_window();
        }
    }
    sync_tab_pill_anim(s);
    s.sync_webview();
    unsafe { InvalidateRect(s.hwnd, std::ptr::null(), 0) };
}

pub fn reload_tab(s: &mut State, idx: usize, hard: bool) {
    let Some(tab) = s.tabs.get(idx) else {
        return;
    };
    let tid = tab.id;
    if tab.engine == EngineMode::Pro {
        s.wv.reload(tid);
        if hard {
            push_toast(s, "Reloaded tab", false);
        }
        return;
    }
    let u = tab.url.clone();
    if !(u.starts_with("http://") || u.starts_with("https://")) {
        if idx == s.active {
            navigate_full(s, &u, false, false, None, None, true);
        }
        return;
    }
    let nav_gen = {
        let t = &mut s.tabs[idx];
        t.nav_gen += 1;
        t.loading = true;
        t.load_started = Instant::now();
        t.status = if hard { "hard reloading…" } else { "reloading…" }.into();
        t.nav_gen
    };
    let tx = s.tx.clone();
    std::thread::spawn(move || {
        let r = net::fetch_page(&u, !hard, None);
        let _ = tx.send(FetchMsg {
            tab_id: tid,
            nav_gen,
            result: r,
        });
        net::notify_ui();
    });
    if idx == s.active {
        unsafe { InvalidateRect(s.hwnd, std::ptr::null(), 0) };
    }
}

pub fn reopen_closed_tab(s: &mut State) {
    if let Some(u) = s.closed_tabs.pop() {
        new_tab_with_url(s, &u, true);
    }
}

pub fn open_devtools_for_active(s: &mut State) {
    let tid = s.tabs[s.active].id;
    if s.tabs[s.active].engine == EngineMode::Pro {
        if s.wv.open_devtools(tid) {
            s.tabs[s.active].status = "DevTools opened (F12)".into();
        }
    } else {
        let u = s.tabs[s.active].url.clone();
        if u.starts_with("http://") || u.starts_with("https://") {
            navigate_mode(s, &u, false, Some(EngineMode::Pro));
            s.tabs[s.active].status = "Switched to Pro mode — press F12 for DevTools".into();
        } else {
            s.tabs[s.active].status = "DevTools is available on web pages (F12)".into();
        }
    }
}

pub fn selected_text(s: &State) -> String {
    let (Some(a), Some(b)) = (s.sel_start_line, s.sel_end_line) else {
        return String::new();
    };
    let (lo, hi) = (a.min(b), a.max(b));
    let lines = &s.tabs[s.active].lines;
    if lines.is_empty() {
        return String::new();
    }
    lines[lo..=hi.min(lines.len() - 1)]
        .iter()
        .map(|l| l.plain.as_str())
        .collect::<Vec<_>>()
        .join("\r\n")
}

pub fn execute_menu_item(s: &mut State, idx: i32, hwnd: HWND) {
    match idx {
        0 => new_tab(s),
        1 => {
            if s.tabs[s.active].engine == EngineMode::Pro {
                let tid = s.tabs[s.active].id;
                s.wv.reload(tid);
            } else {
                let u = s.tabs[s.active].url.clone();
                navigate_full(s, &u, false, false, None, None, true);
            }
        }
        2 => {
            s.zoom = (s.zoom + 10).min(200);
            let tid = s.tabs[s.active].id;
            if s.tabs[s.active].engine == EngineMode::Pro {
                s.wv.set_zoom(tid, s.zoom);
            }
            for t in &mut s.tabs {
                t.layout_done = false;
            }
        }
        3 => {
            s.zoom = (s.zoom - 10).max(50);
            let tid = s.tabs[s.active].id;
            if s.tabs[s.active].engine == EngineMode::Pro {
                s.wv.set_zoom(tid, s.zoom);
            }
            for t in &mut s.tabs {
                t.layout_done = false;
            }
        }
        4 => reopen_closed_tab(s),
        5 => navigate(s, "lumen://import", true),
        6 => toggle_active_engine(s),
        7 => navigate(s, "lumen://extensions", true),
        8 => open_devtools_for_active(s),
        9 => {
            handle_action(s, "action:trim_mem");
        }
        10 => navigate(s, "lumen://history", true),
        11 => navigate(s, "lumen://bookmarks", true),
        12 => navigate(s, "lumen://downloads", true),
        13 => navigate(s, "lumen://ticket", true),
        14 => navigate(s, "lumen://settings", true),
        15 => unsafe {
            DestroyWindow(hwnd);
        },
        _ => {}
    }
}

pub fn handle_shortcut(
    s: &mut State,
    hwnd: HWND,
    vk: u32,
    ctrl: bool,
    shift: bool,
    alt: bool,
) -> bool {
    let url = s.tabs[s.active].url.clone();
    if ctrl {
        match vk {
            0x4E if shift => {
                handle_action(s, "action:new_private_tab");
            }
            0x50 if shift => {
                handle_action(s, "action:open_palette");
            }
            0x20 if !alt => {
                handle_action(s, "action:open_palette");
            }
            0x44 if shift => {
                handle_action(s, "action:reading_add");
            }
            0x53 if !shift => {
                handle_action(s, "action:save_page");
            }
            0x4D if !shift => {
                handle_action(s, "action:toggle_mute_active");
            }
            0x54 if shift => reopen_closed_tab(s),
            0x45 if shift => toggle_active_engine(s),
            0x49 if shift => open_devtools_for_active(s),
            0x54 => new_tab(s),
            0x57 => {
                let a = s.active;
                if s.tabs[a].pinned {
                    push_toast(s, "Pinned tab protected — unpin to close", true);
                } else {
                    close_tab(s, a);
                }
            }
            0x4C | 0x4B => {
                s.ensure_history_loaded();
                s.url_focus = true;
                s.url_selected_all = !s.tabs[s.active].url.is_empty();
                s.focused_form = None;
                s.caret_pos = s.tabs[s.active].url.len();
                s.blink_on = true;
                build_omnibox(s);
                s.focus_host_window();
                s.sync_webview();
            }
            0x52 => {
                let a = s.active;
                reload_tab(s, a, shift);
            }
            0x46 => {
                s.find_active = true;
                s.url_focus = false;
                s.focused_form = None;
                s.find_idx = 0;
                s.find_matches = count_find(&s.tabs[s.active].lines, &s.find_query);
            }
            0x48 => navigate(s, "lumen://history", true),
            0x42 => navigate(s, "lumen://bookmarks", true),
            0x4A => navigate(s, "lumen://downloads", true),
            0x41 => {
                if s.url_focus {
                    s.url_selected_all = true;
                } else if !s.tabs[s.active].lines.is_empty() {
                    s.sel_start_line = Some(0);
                    s.sel_end_line = Some(s.tabs[s.active].lines.len() - 1);
                }
            }
            0x43 => {
                if s.url_focus {
                    clipboard::copy_text(hwnd, &s.tabs[s.active].url);
                } else if s.find_active {
                    clipboard::copy_text(hwnd, &s.find_query);
                } else if let Some(bi) = s.focused_form {
                    let is_pw = s.tabs[s.active]
                        .form_boxes
                        .iter()
                        .any(|f| f.block_idx == bi && f.kind == ControlKind::Password);
                    if !is_pw {
                        if let Some(val) = s.tabs[s.active].form_values.get(&bi) {
                            clipboard::copy_text(hwnd, val);
                        }
                    } else {
                        push_toast(s, "Copying password field is blocked", true);
                    }
                } else {
                    let txt = selected_text(s);
                    if !txt.is_empty() {
                        clipboard::copy_text(hwnd, &txt);
                        s.tabs[s.active].status = "selection copied to clipboard".into();
                    }
                }
            }
            0x58 => {
                if s.url_focus {
                    let u = s.tabs[s.active].url.clone();
                    clipboard::copy_text(hwnd, &u);
                    s.tabs[s.active].url.clear();
                    s.caret_pos = 0;
                    s.url_selected_all = false;
                    s.omni_sel = None;
                    build_omnibox(s);
                    s.sync_webview();
                } else if s.find_active {
                    let q = s.find_query.clone();
                    clipboard::copy_text(hwnd, &q);
                    s.find_query.clear();
                    s.find_idx = 0;
                    s.find_matches = count_find(&s.tabs[s.active].lines, &s.find_query);
                } else if let Some(bi) = s.focused_form {
                    let is_pw = s.tabs[s.active]
                        .form_boxes
                        .iter()
                        .any(|f| f.block_idx == bi && f.kind == ControlKind::Password);
                    if !is_pw {
                        if let Some(val) = s.tabs[s.active].form_values.get_mut(&bi) {
                            let copied = val.clone();
                            val.clear();
                            clipboard::copy_text(hwnd, &copied);
                        }
                    }
                }
            }
            0x56 => {
                if let Some(pasted) = clipboard::paste_text(hwnd) {
                    let clean = pasted.replace(['\r', '\n'], " ");
                    if s.url_focus {
                        if s.url_selected_all {
                            s.tabs[s.active].url.clear();
                            s.caret_pos = 0;
                            s.url_selected_all = false;
                        }
                        let u = &mut s.tabs[s.active].url;
                        let avail = 2048usize.saturating_sub(u.len());
                        let cut = clamp_char_boundary(&clean, avail);
                        let slice = &clean[..cut];
                        let cp = clamp_char_boundary(u, s.caret_pos);
                        u.insert_str(cp, slice);
                        s.caret_pos = cp + slice.len();
                        build_omnibox(s);
                    } else if let Some(bi) = s.focused_form {
                        let entry = s.tabs[s.active].form_values.entry(bi).or_default();
                        let avail = 4096usize.saturating_sub(entry.len());
                        let cut = clamp_char_boundary(&clean, avail);
                        entry.push_str(&clean[..cut]);
                    } else if s.tabs[s.active].url == "lumen://ticket" {
                        match s.ticket.active_field {
                            0 if s.ticket.title.len() + clean.len() <= 120 => {
                                s.ticket.title.push_str(&clean)
                            }
                            1 if s.ticket.description.len() + clean.len() <= 1500 => {
                                s.ticket.description.push_str(&clean)
                            }
                            2 if s.ticket.from_email.len() + clean.len() <= 120 => {
                                s.ticket.from_email.push_str(&clean)
                            }
                            3 => {
                                let digits: String = clean
                                    .chars()
                                    .filter(|c| c.is_ascii_digit())
                                    .take(6usize.saturating_sub(s.ticket.math_answer.len()))
                                    .collect();
                                s.ticket.math_answer.push_str(&digits);
                            }
                            _ => {}
                        }
                    } else if s.find_active {
                        s.find_query.push_str(&clean);
                        s.find_matches = count_find(&s.tabs[s.active].lines, &s.find_query);
                    }
                }
            }
            0xBB | 0x6B => {
                s.zoom = (s.zoom + 10).min(200);
                let tid = s.tabs[s.active].id;
                if s.tabs[s.active].engine == EngineMode::Pro {
                    s.wv.set_zoom(tid, s.zoom);
                }
                for t in &mut s.tabs {
                    t.layout_done = false;
                }
            }
            0xBD | 0x6D => {
                s.zoom = (s.zoom - 10).max(50);
                let tid = s.tabs[s.active].id;
                if s.tabs[s.active].engine == EngineMode::Pro {
                    s.wv.set_zoom(tid, s.zoom);
                }
                for t in &mut s.tabs {
                    t.layout_done = false;
                }
            }
            0x30 | 0x60 => {
                s.zoom = 100;
                let tid = s.tabs[s.active].id;
                if s.tabs[s.active].engine == EngineMode::Pro {
                    s.wv.set_zoom(tid, 100);
                }
                for t in &mut s.tabs {
                    t.layout_done = false;
                }
            }
            0x09 => {
                let n = s.tabs.len();
                if n > 1 {
                    s.active = if shift {
                        (s.active + n - 1) % n
                    } else {
                        (s.active + 1) % n
                    };
                    if s.tabs[s.active].is_new_tab() && s.tabs[s.active].url.is_empty() {
                        focus_url_for_new_tab(s);
                    } else {
                        s.url_focus = false;
                    }
                    sync_tab_pill_anim(s);
                    s.sync_webview();
                }
            }
            0x25 if shift && !s.url_focus => {
                let n = s.tabs.len();
                if n > 1 {
                    s.active = (s.active + n - 1) % n;
                    if s.tabs[s.active].is_new_tab() && s.tabs[s.active].url.is_empty() {
                        focus_url_for_new_tab(s);
                    } else {
                        s.url_focus = false;
                        if s.tabs[s.active].engine == EngineMode::Lite {
                            s.focus_host_window();
                        }
                    }
                    sync_tab_pill_anim(s);
                    s.sync_webview();
                }
            }
            0x27 if shift && !s.url_focus => {
                let n = s.tabs.len();
                if n > 1 {
                    s.active = (s.active + 1) % n;
                    if s.tabs[s.active].is_new_tab() && s.tabs[s.active].url.is_empty() {
                        focus_url_for_new_tab(s);
                    } else {
                        s.url_focus = false;
                        if s.tabs[s.active].engine == EngineMode::Lite {
                            s.focus_host_window();
                        }
                    }
                    sync_tab_pill_anim(s);
                    s.sync_webview();
                }
            }
            0x31..=0x39 => {
                let i = (vk - 0x31) as usize;
                if i < s.tabs.len() {
                    s.active = i;
                    if s.tabs[s.active].is_new_tab() && s.tabs[s.active].url.is_empty() {
                        focus_url_for_new_tab(s);
                    } else {
                        s.url_focus = false;
                        if s.tabs[s.active].engine == EngineMode::Lite {
                            s.focus_host_window();
                        }
                    }
                    sync_tab_pill_anim(s);
                    s.sync_webview();
                }
            }
            _ => return false,
        }
        return true;
    }
    if alt {
        match vk {
            0x25 => go_history(s, -1),
            0x27 => go_history(s, 1),
            0x31..=0x39 => {
                let i = (vk - 0x31) as usize;
                if i < s.tabs.len() {
                    s.active = i;
                    if s.tabs[s.active].is_new_tab() && s.tabs[s.active].url.is_empty() {
                        focus_url_for_new_tab(s);
                    } else {
                        s.url_focus = false;
                        if s.tabs[s.active].engine == EngineMode::Lite {
                            s.focus_host_window();
                        }
                    }
                    sync_tab_pill_anim(s);
                    s.sync_webview();
                }
            }
            0x44 => {
                s.ensure_history_loaded();
                s.url_focus = true;
                s.url_selected_all = !s.tabs[s.active].url.is_empty();
                s.caret_pos = s.tabs[s.active].url.len();
                s.blink_on = true;
                build_omnibox(s);
                s.focus_host_window();
                s.sync_webview();
            }
            _ => return false,
        }
        return true;
    }
    match vk {
        0x7B => open_devtools_for_active(s),
        0x72 => {
            if s.find_active && !s.find_query.is_empty() {
                jump_to_find(s, if shift { -1 } else { 1 });
            } else {
                s.find_active = true;
                s.find_matches = count_find(&s.tabs[s.active].lines, &s.find_query);
            }
        }
        0x74 => {
            if s.tabs[s.active].engine == EngineMode::Pro {
                let tid = s.tabs[s.active].id;
                s.wv.reload(tid);
            } else {
                navigate_full(s, &url, false, false, None, None, true);
            }
        }
        0x75 => {
            s.ensure_history_loaded();
            s.url_focus = true;
            s.url_selected_all = !s.tabs[s.active].url.is_empty();
            s.focused_form = None;
            s.caret_pos = s.tabs[s.active].url.len();
            s.blink_on = true;
            build_omnibox(s);
            s.focus_host_window();
            s.sync_webview();
        }
        0x1B => {
            s.find_active = false;
            s.url_focus = false;
            s.url_selected_all = false;
            s.focused_form = None;
            s.sec_prompt = None;
            if s.tabs[s.active].is_new_tab() {
                s.tabs[s.active].url.clear();
                s.caret_pos = 0;
            }
            s.close_overlays();
            s.omni_sel = None;
            s.sync_webview();
        }
        _ => return false,
    }
    true
}
