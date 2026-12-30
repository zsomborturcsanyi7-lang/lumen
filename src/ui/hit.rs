//! Hit testing, UI geometry, context menu, and omnibox data structures.

use crate::app::state::{State, Tab};
use crate::extstore;
use crate::security;
use crate::store;

use super::icons::Icon;
use super::popups::{MENU_ITEMS, PROFILE_ITEMS, SHIELD_ROW_COUNT};
use super::{
    DOC_TOP_PAD, EngineMode, PAD, SCROLLBAR_W, TAB_W_DEFAULT, bar_h, contains_ascii_ci, sc,
    tab_h_for,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HoverTarget {
    None,
    Link(String),
    Button(i32),
    Tab(usize),
    TabClose(usize),
    TabMute(usize),
    NewTab,
    Bookmark(usize),
    BookmarkOverflowItem(usize),
    Form(usize),
    MenuItem(i32),
    ProfileItem(usize),
    ExtItem(usize),
    ShieldItem(usize),
    PaletteItem(usize),
    ContextItem(usize),
    OmniItem(usize),
    SpeedDial(usize),
    NewTabPill(usize),
    NewTabSearch,
    OnboardItem(usize),
    TicketItem(usize),
    PromptBtn(usize),
    Scrollbar,
}

/// Shared geometry for the floating security prompt bar (`[0]` = safe deny/dismiss, `[1]` = allow/secondary).
pub fn prompt_btn_rects(w: i32, top: i32, dpi: i32) -> [(i32, i32, i32, i32); 2] {
    let bw = sc(560, dpi).min((w - sc(32, dpi)).max(sc(300, dpi)));
    let bx = (w - bw) / 2;
    let by = top + sc(8, dpi);
    let bh = sc(44, dpi);
    let btn_h = sc(28, dpi);
    let btn_y = by + (bh - btn_h) / 2;
    let deny_r = (bx + bw - sc(100, dpi), btn_y, bx + bw - sc(12, dpi), btn_y + btn_h);
    let allow_r = (deny_r.0 - sc(96, dpi), btn_y, deny_r.0 - sc(8, dpi), btn_y + btn_h);
    [deny_r, allow_r]
}

fn safe_link_for_tab(raw: &str, tab_url: &str, final_url: &str, is_new_tab: bool) -> Option<String> {
    let allow_internal = tab_url.starts_with("lumen://") || is_new_tab;
    if allow_internal && (raw.starts_with("action:") || raw.starts_with("lumen://") || raw == "about:blank") {
        return Some(raw.to_string());
    }
    if raw.starts_with("action:") || raw.starts_with("lumen:") {
        return None;
    }
    security::safe_href(raw, final_url)
}

#[derive(Clone, Debug)]
pub struct PaletteEntry {
    pub icon: Icon,
    pub label: String,
    pub hint: &'static str,
    pub action: String,
}

#[derive(Clone)]
pub struct OmniSuggestion {
    pub icon: Icon,
    pub label: String,
    pub url: String,
}

#[derive(Clone, Debug)]
pub enum ContextTarget {
    Tab(usize),
    Bookmark(usize),
    AddressBar,
    SpeedDial(usize),
    Link(String),
    Page,
}

impl ContextTarget {
    pub fn kind_str(&self) -> &'static str {
        match self {
            ContextTarget::Tab(_) => "tab",
            ContextTarget::Bookmark(_) => "bookmark",
            ContextTarget::AddressBar => "addressbar",
            ContextTarget::SpeedDial(_) => "speeddial",
            ContextTarget::Link(_) => "link",
            ContextTarget::Page => "page",
        }
    }
}

#[derive(Clone)]
pub struct ContextMenu {
    pub x: i32,
    pub y: i32,
    pub target: ContextTarget,
    pub items: Vec<(String, &'static str)>,
}

pub fn field_rect(w: i32, dpi: i32) -> (i32, i32) {
    let field_x = sc(142, dpi);
    let right_start = w - sc(226, dpi);
    let field_w = (right_start - field_x).max(sc(96, dpi));
    (field_x, field_w)
}

pub fn pinned_tab_w(dpi: i32) -> i32 {
    sc(36, dpi)
}

/// Single source of truth for tab `(left_x, width)` across `chrome.rs` and `hit.rs`.
pub fn tab_span(tabs: &[Tab], idx: usize, win_w: i32, dpi: i32) -> (i32, i32) {
    let bx0 = sc(44, dpi);
    let win_btns_w = sc(144, dpi);
    let plus_w = sc(34, dpi);
    let pin_w = pinned_tab_w(dpi);
    let pinned_cnt = tabs.iter().filter(|t| t.pinned).count() as i32;
    let reg_cnt = (tabs.len() as i32 - pinned_cnt).max(1);
    let avail = (win_w - bx0 - win_btns_w - plus_w - 16 - pinned_cnt * pin_w).max(sc(72, dpi));
    let def_w = sc(TAB_W_DEFAULT, dpi);
    let reg_w = (avail / reg_cnt).clamp(sc(68, dpi), def_w);
    let mut x = bx0;
    for (i, t) in tabs.iter().enumerate() {
        let tw = if t.pinned { pin_w } else { reg_w };
        if i == idx {
            return (x, tw);
        }
        x += tw;
    }
    (x, reg_w)
}

pub fn new_tab_btn_x(tabs: &[Tab], win_w: i32, dpi: i32) -> i32 {
    if tabs.is_empty() {
        sc(44, dpi)
    } else {
        let (lx, lw) = tab_span(tabs, tabs.len() - 1, win_w, dpi);
        lx + lw
    }
}

pub fn tab_mute_rect(left: i32, tw: i32, th_px: i32, dpi: i32, pinned: bool) -> Option<(i32, i32, i32, i32)> {
    if pinned {
        return None;
    }
    if tw >= sc(102, dpi) {
        Some((left + tw - sc(48, dpi), sc(7, dpi), left + tw - sc(28, dpi), th_px - sc(6, dpi)))
    } else {
        Some((left + sc(6, dpi), sc(6, dpi), left + sc(28, dpi), th_px - sc(6, dpi)))
    }
}

pub fn shield_badge_rect(field_x: i32, fy: i32, fh: i32, dpi: i32) -> (i32, i32, i32, i32) {
    (field_x + sc(4, dpi), fy + sc(3, dpi), field_x + sc(34, dpi), fy + fh - sc(3, dpi))
}

pub fn shield_popup_rect(w: i32, th_px: i32, bh_px: i32, dpi: i32, field_x: i32) -> (i32, i32, i32, i32) {
    let pw = sc(312, dpi).min((w - sc(24, dpi)).max(sc(220, dpi)));
    let px = field_x.clamp(8, (w - pw - 8).max(8));
    let py = th_px + bh_px;
    let ph = sc(104, dpi) + SHIELD_ROW_COUNT as i32 * sc(32, dpi) + sc(12, dpi);
    (px, py, px + pw, py + ph)
}

pub fn palette_rect(w: i32, h: i32, dpi: i32, rows: usize) -> (i32, i32, i32, i32) {
    let pw = sc(560, dpi).min((w - sc(40, dpi)).max(sc(300, dpi)));
    let px = (w - pw) / 2;
    let py = (h / 6).clamp(sc(64, dpi), sc(140, dpi));
    let vis = rows.min(10).max(1) as i32;
    let ph = sc(56, dpi) + vis * sc(34, dpi) + sc(14, dpi);
    (px, py, px + pw, (py + ph).min(h - sc(20, dpi)))
}

fn fuzzy_match_score(label: &str, hint: &str, query_lower: &str) -> Option<i32> {
    if query_lower.is_empty() {
        return Some(1);
    }
    if contains_ascii_ci(label, query_lower) {
        return Some(100 - label.len().min(60) as i32);
    }
    if contains_ascii_ci(hint, query_lower) {
        return Some(40);
    }
    let mut qi = query_lower.bytes().peekable();
    let mut matched = 0i32;
    for b in label.bytes() {
        let bl = b.to_ascii_lowercase();
        if let Some(&q) = qi.peek() {
            if bl == q {
                qi.next();
                matched += 1;
            }
        } else {
            break;
        }
    }
    if qi.peek().is_none() { Some(10 + matched) } else { None }
}

/// Shared single source of truth for Command Palette items used by both `popups.rs` and `app/events.rs`.
pub fn palette_items(s: &State) -> Vec<PaletteEntry> {
    let q = s.palette_query.trim().to_ascii_lowercase();
    let active_tab = &s.tabs[s.active];
    let host = super::host_slice(&active_tab.url);
    let mut pool: Vec<PaletteEntry> = Vec::with_capacity(42);

    pool.push(PaletteEntry { icon: Icon::Plus, label: "New Tab".into(), hint: "Ctrl+T", action: "cmd:newtab".into() });
    pool.push(PaletteEntry { icon: Icon::ShieldCheck, label: "New Private Tab".into(), hint: "Ctrl+Shift+N", action: "action:new_private_tab".into() });
    pool.push(PaletteEntry { icon: Icon::Reload, label: "Reload Page".into(), hint: "F5", action: "cmd:reload".into() });
    pool.push(PaletteEntry { icon: Icon::Reload, label: "Hard Reload".into(), hint: "Ctrl+Shift+R", action: "cmd:hard_reload".into() });
    pool.push(PaletteEntry {
        icon: Icon::Pin,
        label: if active_tab.pinned { "Unpin Current Tab" } else { "Pin Current Tab" }.into(),
        hint: "Tab",
        action: "action:toggle_pin_active".into(),
    });
    pool.push(PaletteEntry {
        icon: if active_tab.muted { Icon::VolumeOn } else { Icon::VolumeOff },
        label: if active_tab.muted { "Unmute Current Tab" } else { "Mute Current Tab" }.into(),
        hint: "Ctrl+M",
        action: "action:toggle_mute_active".into(),
    });
    pool.push(PaletteEntry { icon: Icon::Copy, label: "Duplicate Current Tab".into(), hint: "", action: "action:duplicate_tab".into() });
    pool.push(PaletteEntry { icon: Icon::Close, label: "Close Tabs to Right".into(), hint: "", action: "action:close_tabs_right".into() });
    pool.push(PaletteEntry { icon: Icon::HistoryClock, label: "Reopen Closed Tab".into(), hint: "Ctrl+Shift+T", action: "cmd:reopen_tab".into() });
    pool.push(PaletteEntry { icon: Icon::Save, label: "Save Page (HTML)".into(), hint: "Ctrl+S", action: "action:save_page".into() });
    pool.push(PaletteEntry { icon: Icon::BookOpen, label: "Add Page to Reading List".into(), hint: "Ctrl+Shift+D", action: "action:reading_add".into() });
    pool.push(PaletteEntry { icon: Icon::ShieldCheck, label: "Security & Privacy Dashboard".into(), hint: "lumen://security", action: "lumen://security".into() });
    if active_tab.url.starts_with("http") && !host.is_empty() {
        pool.push(PaletteEntry {
            icon: if active_tab.shield_paused { Icon::ShieldCheck } else { Icon::ShieldAlert },
            label: format!(
                "{} Shield for {host}",
                if active_tab.shield_paused { "Enable" } else { "Pause" }
            ),
            hint: "Site",
            action: format!("action:toggle_site_shield:{host}"),
        });
    }
    pool.push(PaletteEntry { icon: Icon::BookOpen, label: "Open Reading List".into(), hint: "lumen://reading", action: "lumen://reading".into() });
    pool.push(PaletteEntry { icon: Icon::Bookmark, label: "Open Bookmarks".into(), hint: "Ctrl+B", action: "lumen://bookmarks".into() });
    pool.push(PaletteEntry { icon: Icon::HistoryClock, label: "Open History".into(), hint: "Ctrl+H", action: "lumen://history".into() });
    pool.push(PaletteEntry { icon: Icon::Download, label: "Open Downloads".into(), hint: "Ctrl+J", action: "lumen://downloads".into() });
    pool.push(PaletteEntry { icon: Icon::Puzzle, label: "Extensions & Store".into(), hint: "lumen://extensions", action: "lumen://extensions".into() });
    pool.push(PaletteEntry { icon: Icon::Gear, label: "Open Settings".into(), hint: "lumen://settings", action: "lumen://settings".into() });
    pool.push(PaletteEntry { icon: Icon::Import, label: "Import from Chrome / Edge".into(), hint: "lumen://import", action: "lumen://import".into() });
    pool.push(PaletteEntry { icon: Icon::Bug, label: "Report Bug / Feedback".into(), hint: "lumen://ticket", action: "lumen://ticket".into() });
    pool.push(PaletteEntry { icon: Icon::Compress, label: "Trim Memory Now".into(), hint: "RAM", action: "action:trim_mem".into() });
    pool.push(PaletteEntry { icon: Icon::Bolt, label: "Switch Engine (Pro / Lite)".into(), hint: "Tab", action: "action:toggle_engine".into() });
    pool.push(PaletteEntry { icon: Icon::Bolt, label: "Switch Active Tab to Lite (~15 MB)".into(), hint: "RAM", action: "action:switch_to_lite".into() });
    pool.push(PaletteEntry {
        icon: Icon::Shield,
        label: if s.settings.gpu_sandbox_oop {
            "Switch GPU Mode: Ultra-Light (In-Proc GPU)"
        } else {
            "Switch GPU Mode: Hardened Sandbox (OOP GPU)"
        }
        .into(),
        hint: "Restart",
        action: "action:toggle_gpu_sandbox".into(),
    });
    pool.push(PaletteEntry {
        icon: if s.theme.dark { Icon::Sun } else { Icon::Moon },
        label: if s.theme.dark { "Switch to Frosted Light Theme" } else { "Switch to Dark Obsidian Theme" }.into(),
        hint: "Theme",
        action: "action:toggle_theme".into(),
    });
    for (i, name) in crate::theme::ACCENT_NAMES_EN.iter().enumerate() {
        pool.push(PaletteEntry {
            icon: Icon::Palette,
            label: format!("Accent Color: {name}"),
            hint: "Theme",
            action: format!("action:accent:{i}"),
        });
    }
    pool.push(PaletteEntry {
        icon: Icon::Command,
        label: if s.settings.compact_tabs { "Use Standard Tab Bar Height" } else { "Use Compact Tab Bar Height" }.into(),
        hint: "View",
        action: "action:toggle_compact_tabs".into(),
    });
    pool.push(PaletteEntry {
        icon: Icon::Shield,
        label: if s.settings.adblock_enabled { "Disable Ad & Tracker Blocker" } else { "Enable Ad & Tracker Blocker" }.into(),
        hint: "Shield",
        action: "action:toggle_adblock".into(),
    });
    pool.push(PaletteEntry {
        icon: Icon::Shield,
        label: if s.settings.strip_tracking { "Disable Tracking Param Stripper" } else { "Enable Tracking Param Stripper" }.into(),
        hint: "Privacy",
        action: "action:toggle_strip_tracking".into(),
    });
    pool.push(PaletteEntry {
        icon: Icon::ShieldAlert,
        label: if s.settings.homograph_guard { "Disable Homograph Phishing Guard" } else { "Enable Homograph Phishing Guard" }.into(),
        hint: "Security",
        action: "action:toggle_homograph_guard".into(),
    });
    pool.push(PaletteEntry {
        icon: Icon::HistoryClock,
        label: if s.settings.restore_session { "Disable Session Restore on Restart" } else { "Enable Session Restore on Restart" }.into(),
        hint: "Tabs",
        action: "action:toggle_session_restore".into(),
    });
    pool.push(PaletteEntry { icon: Icon::Download, label: "Export Bookmarks (HTML)".into(), hint: "File", action: "action:export_bookmarks".into() });
    pool.push(PaletteEntry { icon: Icon::Trash, label: "Clear All Cookies & Cache".into(), hint: "Privacy", action: "action:clear_cookies".into() });
    pool.push(PaletteEntry { icon: Icon::Code, label: "Toggle Developer Tools".into(), hint: "F12", action: "cmd:devtools".into() });

    if !q.is_empty() {
        for b in s.bookmarks.iter().take(40) {
            pool.push(PaletteEntry {
                icon: Icon::Bookmark,
                label: b.label.clone(),
                hint: "Bookmark",
                action: b.url.clone(),
            });
        }
    }

    let mut scored: Vec<(i32, usize, PaletteEntry)> = pool
        .into_iter()
        .enumerate()
        .filter_map(|(idx, e)| fuzzy_match_score(&e.label, e.hint, &q).map(|sc| (sc, idx, e)))
        .collect();
    if !q.is_empty() {
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    }
    scored.into_iter().take(10).map(|(_, _, e)| e).collect()
}

pub fn tab_width(count: usize, win_w: i32, dpi: i32) -> i32 {
    let brand_w = sc(44, dpi);
    let win_btns_w = sc(144, dpi);
    let plus_w = sc(34, dpi);
    let def_w = sc(TAB_W_DEFAULT, dpi);
    if count <= 5 {
        def_w.min(
            ((win_w - brand_w - win_btns_w - plus_w - 16) / count.max(1) as i32).max(sc(76, dpi)),
        )
    } else {
        let avail = (win_w - brand_w - win_btns_w - plus_w - 16).max(sc(320, dpi));
        (avail / count as i32).clamp(sc(68, dpi), def_w)
    }
}

pub fn ext_popup_visible_count(dirs_len: usize, win_h: i32, dpi: i32) -> usize {
    let avail = (win_h - sc(180, dpi)).max(sc(160, dpi));
    let max_fit = (avail / sc(32, dpi)).clamp(4, 14) as usize;
    dirs_len.min(max_fit)
}

pub fn visible_bookmarks_count(bookmarks: &[store::Bookmark], w: i32, dpi: i32) -> usize {
    let mut bx = PAD;
    let right_reserve = sc(408, dpi);
    let mut cnt = 0usize;
    for b in bookmarks {
        let tw = sc((b.label.chars().count() as i32 * 7 + 34).min(172), dpi);
        if bx + tw > w - right_reserve {
            break;
        }
        cnt += 1;
        bx += tw + 6;
    }
    cnt
}

pub fn bookmark_bar_hit(bookmarks: &[store::Bookmark], w: i32, dpi: i32, x: i32) -> HoverTarget {
    let mut bx = PAD;
    for (i, b) in bookmarks.iter().enumerate() {
        let tw = sc((b.label.chars().count() as i32 * 7 + 34).min(172), dpi);
        if bx + tw > w - sc(408, dpi) {
            break;
        }
        if x >= bx && x < bx + tw {
            return HoverTarget::Bookmark(i);
        }
        bx += tw + 6;
    }
    if visible_bookmarks_count(bookmarks, w, dpi) < bookmarks.len()
        && x >= w - sc(402, dpi)
        && x < w - sc(370, dpi)
    {
        return HoverTarget::Button(34); // Bookmark overflow (ChevronRight)
    }
    if x >= w - sc(364, dpi) && x < w - sc(274, dpi) {
        return HoverTarget::Button(30); // RAM pill -> trim_mem
    }
    if x >= w - sc(268, dpi) && x < w - sc(190, dpi) {
        return HoverTarget::Button(31); // Import
    }
    if x >= w - sc(184, dpi) && x < w - sc(86, dpi) {
        return HoverTarget::Button(32); // Store / Extensions
    }
    if x >= w - sc(80, dpi) && x < w - sc(8, dpi) {
        return HoverTarget::Button(33); // Settings
    }
    HoverTarget::None
}

pub fn hit_test(s: &State, x: i32, y: i32) -> HoverTarget {
    let w = s.size.0;
    let h = s.size.1;
    let dpi = s.dpi;
    let th_px = tab_h_for(dpi, s.settings.compact_tabs);
    let bh_px = bar_h(dpi);
    let top = s.top_h();

    if let Some(ref prompt) = s.sec_prompt {
        let btns = prompt_btn_rects(w, top, dpi);
        if x >= btns[0].0 && x < btns[0].2 && y >= btns[0].1 && y < btns[0].3 {
            return HoverTarget::PromptBtn(0);
        }
        if !prompt.allow_label.is_empty()
            && x >= btns[1].0 && x < btns[1].2 && y >= btns[1].1 && y < btns[1].3
        {
            return HoverTarget::PromptBtn(1);
        }
    }

    if s.palette_open {
        let rows = palette_items(s).len();
        let (px0, py0, px1, py1) = palette_rect(w, h, dpi, rows);
        let row_h = sc(34, dpi);
        let list_y = py0 + sc(52, dpi);
        if x >= px0 && x < px1 && y >= list_y && y < py1 {
            let idx = ((y - list_y) / row_h).max(0) as usize;
            if idx < rows.min(10) {
                return HoverTarget::PaletteItem(idx);
            }
        }
        return HoverTarget::None;
    }

    if let Some(cm) = &s.context_menu {
        let cm_w = sc(244, dpi);
        let row_h = sc(32, dpi);
        let mh = cm.items.len() as i32 * row_h + 12;
        if x >= cm.x && x < cm.x + cm_w && y >= cm.y && y < cm.y + mh {
            let idx = ((y - cm.y - 6) / row_h).max(0) as usize;
            if idx < cm.items.len() {
                return HoverTarget::ContextItem(idx);
            }
        }
    }

    if s.shield_popup_open {
        let (field_x, _) = field_rect(w, dpi);
        let (sx0, sy0, sx1, sy1) = shield_popup_rect(w, th_px, bh_px, dpi, field_x);
        if x >= sx0 && x < sx1 && y >= sy0 && y < sy1 {
            let list_y = sy0 + sc(104, dpi);
            if y >= list_y {
                let idx = ((y - list_y) / sc(32, dpi)).max(0) as usize;
                if idx < SHIELD_ROW_COUNT {
                    return HoverTarget::ShieldItem(idx);
                }
            }
            return HoverTarget::None;
        }
    }

    if s.ext_popup_open {
        let px = w - sc(320, dpi);
        let py = th_px + bh_px;
        let rows = ext_popup_visible_count(s.ext_cache.len(), s.size.1, dpi) + 2;
        let ph = sc(64, dpi) + rows as i32 * sc(32, dpi) + 12;
        if x >= px && x < w - 8 && y >= py && y < py + ph {
            if y >= py + sc(64, dpi) {
                let idx = ((y - py - sc(64, dpi)) / sc(32, dpi)) as usize;
                if idx < rows {
                    return HoverTarget::ExtItem(idx);
                }
            }
            return HoverTarget::None;
        }
    }

    if s.profile_open {
        let px = w - sc(284, dpi);
        let py = th_px + bh_px;
        let ph = sc(84, dpi) + PROFILE_ITEMS.len() as i32 * sc(32, dpi) + 12;
        if x >= px && x < w - 8 && y >= py && y < py + ph {
            if y >= py + sc(84, dpi) {
                let idx = ((y - py - sc(84, dpi)) / sc(32, dpi)) as usize;
                if idx < PROFILE_ITEMS.len() {
                    return HoverTarget::ProfileItem(idx);
                }
            }
            return HoverTarget::None;
        }
    }

    if s.menu_open {
        let row_h = sc(32, dpi);
        let mh = MENU_ITEMS.len() as i32 * row_h + 16;
        if x >= w - sc(260, dpi) && x <= w - 8 && y >= th_px + bh_px && y < th_px + bh_px + mh {
            let idx = (y - th_px - bh_px - 8) / row_h;
            if idx >= 0 && (idx as usize) < MENU_ITEMS.len() {
                return HoverTarget::MenuItem(idx);
            }
        }
    }

    if s.bm_overflow_open {
        let vis_cnt = visible_bookmarks_count(&s.bookmarks, w, dpi);
        let extra = s.bookmarks.len().saturating_sub(vis_cnt).min(14);
        let row_h = sc(30, dpi);
        let px = (w - sc(380, dpi)).clamp(8, w - sc(260, dpi));
        let py = top;
        let ph = (extra + 1) as i32 * row_h + 12;
        if x >= px && x < px + sc(250, dpi) && y >= py && y < py + ph {
            if y >= py + 6 {
                let idx = ((y - py - 6) / row_h).max(0) as usize;
                if idx <= extra {
                    return HoverTarget::BookmarkOverflowItem(idx);
                }
            }
            return HoverTarget::None;
        }
    }

    if s.url_focus
        && !s.omni_suggestions.is_empty()
        && (!s.tabs[s.active].is_new_tab() || !s.tabs[s.active].url.is_empty())
    {
        let (field_x, field_w) = field_rect(w, dpi);
        let oy = th_px + bh_px - 4;
        let row_h = sc(30, dpi);
        let oh = s.omni_suggestions.len() as i32 * row_h + 12;
        if x >= field_x && x < field_x + field_w && y >= oy && y < oy + oh {
            let idx = ((y - oy - 6) / row_h).max(0) as usize;
            if idx < s.omni_suggestions.len() {
                return HoverTarget::OmniItem(idx);
            }
        }
    }

    if y < th_px {
        if x < sc(42, dpi) {
            return HoverTarget::Button(43);
        }
        if x >= w - sc(46, dpi) {
            return HoverTarget::Button(42);
        }
        if x >= w - sc(92, dpi) {
            return HoverTarget::Button(41);
        }
        if x >= w - sc(138, dpi) {
            return HoverTarget::Button(40);
        }
        for i in 0..s.tabs.len() {
            let (tx, tw) = tab_span(&s.tabs, i, w, dpi);
            if x >= tx && x < tx + tw {
                let t = &s.tabs[i];
                if !t.pinned && x >= tx + tw - sc(26, dpi) {
                    return HoverTarget::TabClose(i);
                }
                if t.playing_audio || t.muted || t.keep_awake {
                    if let Some((mx0, my0, mx1, my1)) = tab_mute_rect(tx, tw, th_px, dpi, t.pinned) {
                        if x >= mx0 && x < mx1 && y >= my0 && y < my1 {
                            return HoverTarget::TabMute(i);
                        }
                    }
                }
                return HoverTarget::Tab(i);
            }
        }
        let nx = new_tab_btn_x(&s.tabs, w, dpi);
        if x >= nx && x < nx + sc(34, dpi) {
            return HoverTarget::NewTab;
        }
        return HoverTarget::None;
    }

    if y < th_px + bh_px {
        let nav_sz = super::golden(bh_px);
        let nav_y = th_px + (bh_px - nav_sz) / 2;
        for (i, bx) in [10, 42, 74, 106].iter().enumerate() {
            let ix = sc(*bx, dpi);
            if x >= ix
                && x < ix + nav_sz + sc(2, dpi)
                && y >= nav_y - 2
                && y < nav_y + nav_sz + 2
            {
                return HoverTarget::Button(i as i32);
            }
        }
        let (fx, fw) = field_rect(w, dpi);
        let fy = th_px + sc(6, dpi);
        let fh = sc(32, dpi);
        let (sb0, sb1, sb2, sb3) = shield_badge_rect(fx, fy, fh, dpi);
        if x >= sb0 && x < sb2 && y >= sb1 && y < sb3 {
            return HoverTarget::Button(23); // Security & Privacy Shield popup
        }
        if x >= fx + fw - sc(32, dpi) && x < fx + fw - sc(4, dpi) {
            return HoverTarget::Button(20);
        }
        if s.tabs[s.active].url.starts_with("http")
            && x >= fx + fw - sc(100, dpi)
            && x < fx + fw - sc(34, dpi)
        {
            return HoverTarget::Button(21);
        }
        if extstore::detect_store_target(&s.tabs[s.active].url).is_some()
            && fw >= sc(280, dpi)
            && x >= fx + fw - sc(196, dpi)
            && x < fx + fw - sc(104, dpi)
        {
            return HoverTarget::Button(22);
        }
        if x >= w - sc(218, dpi) && x < w - sc(190, dpi) {
            return HoverTarget::Button(15);
        }
        if x >= w - sc(184, dpi) && x < w - sc(154, dpi) {
            return HoverTarget::Button(16);
        }
        if x >= w - sc(150, dpi) && x < w - sc(122, dpi) {
            return HoverTarget::Button(12);
        }
        if x >= w - sc(118, dpi) && x < w - sc(90, dpi) {
            return HoverTarget::Button(13);
        }
        if x >= w - sc(84, dpi) && x < w - sc(6, dpi) {
            return HoverTarget::Button(14);
        }
        return HoverTarget::None;
    }

    if y < top {
        return bookmark_bar_hit(&s.bookmarks, w, dpi, x);
    }

    if s.tabs[s.active].engine == EngineMode::Pro {
        return HoverTarget::None;
    }

    if x >= w - SCROLLBAR_W - 2 && y >= top && y < h {
        return HoverTarget::Scrollbar;
    }

    let t = &s.tabs[s.active];
    if t.is_new_tab() {
        if let Some((sx1, sy1, sx2, sy2)) = s.newtab_search_rect {
            if x >= sx1 && x < sx2 && y >= sy1 && y < sy2 {
                return HoverTarget::NewTabSearch;
            }
        }
        for (i, r) in s.speed_dial_rects.iter().enumerate() {
            if x >= r.0 && x < r.2 && y >= r.1 && y < r.3 {
                return HoverTarget::SpeedDial(i);
            }
        }
        for (i, r) in s.newtab_pill_rects.iter().enumerate() {
            if x >= r.0 && x < r.2 && y >= r.1 && y < r.3 {
                return HoverTarget::NewTabPill(i);
            }
        }
        return HoverTarget::None;
    }

    if t.url == "lumen://welcome" {
        for (i, r) in s.onboard_regions.iter().enumerate() {
            if x >= r.0 && x < r.2 && y >= r.1 && y < r.3 {
                return HoverTarget::OnboardItem(i);
            }
        }
        return HoverTarget::None;
    }

    if t.url == "lumen://ticket" {
        for (i, r) in s.ticket_regions.iter().enumerate() {
            if x >= r.0 && x < r.2 && y >= r.1 && y < r.3 {
                return HoverTarget::TicketItem(i);
            }
        }
        return HoverTarget::None;
    }

    for r in &s.hit_regions {
        if x >= r.0 && x < r.2 && y >= r.1 && y < r.3 {
            return HoverTarget::Link(r.4.clone());
        }
    }

    let py = y - top - DOC_TOP_PAD + t.scroll;
    for fb in &t.form_boxes {
        if x >= fb.x && x < fb.x + fb.w && py >= fb.y && py < fb.y + fb.h {
            return HoverTarget::Form(fb.block_idx);
        }
    }
    for ib in &t.image_boxes {
        if let Some(link) = &ib.link {
            if x >= ib.x && x < ib.x + ib.w && py >= ib.y && py < ib.y + ib.h {
                if let Some(resolved) = safe_link_for_tab(link, &t.url, &t.final_url, t.is_new_tab()) {
                    return HoverTarget::Link(resolved);
                }
            }
        }
    }
    for tr in &t.table_rows {
        if py >= tr.y && py < tr.y + tr.h {
            for (cx, cw, _, link, _) in &tr.cells {
                if let Some(l) = link {
                    if x >= *cx && x < cx + cw {
                        if let Some(resolved) = safe_link_for_tab(l, &t.url, &t.final_url, t.is_new_tab()) {
                            return HoverTarget::Link(resolved);
                        }
                    }
                }
            }
        }
    }
    for line in &t.lines {
        if py >= line.y && py < line.y + line.h {
            for run in &line.runs {
                if let Some(l) = &run.link {
                    if x >= run.x && x <= run.x + run.w + 4 {
                        if let Some(resolved) = safe_link_for_tab(l, &t.url, &t.final_url, t.is_new_tab()) {
                            return HoverTarget::Link(resolved);
                        }
                    }
                }
            }
        }
    }

    HoverTarget::None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_span_packs_pinned_tabs_cleanly() {
        let mut t1 = Tab::new(1, "https://example.com".into());
        t1.pinned = true;
        let t2 = Tab::new(2, "https://rust-lang.org".into());
        let t3 = Tab::new(3, "about:blank".into());
        let tabs = [t1, t2, t3];
        let (x0, w0) = tab_span(&tabs, 0, 1280, 96);
        let (x1, w1) = tab_span(&tabs, 1, 1280, 96);
        let (x2, w2) = tab_span(&tabs, 2, 1280, 96);
        assert_eq!(w0, pinned_tab_w(96));
        assert!(w1 > w0 && w1 == w2);
        assert_eq!(x1, x0 + w0);
        assert_eq!(x2, x1 + w1);
        assert_eq!(new_tab_btn_x(&tabs, 1280, 96), x2 + w2);
        assert!(tab_mute_rect(x0, w0, 36, 96, true).is_none());
        assert!(tab_mute_rect(x1, w1, 36, 96, false).is_some());
    }

    #[test]
    fn fuzzy_palette_score_prefers_exact_substring() {
        let s1 = fuzzy_match_score("Security & Privacy Dashboard", "lumen://security", "sec");
        let s2 = fuzzy_match_score("Use Standard Tab Bar Height", "View", "sec");
        assert!(s1.unwrap_or(0) > s2.unwrap_or(-1));
        assert!(fuzzy_match_score("New Tab", "Ctrl+T", "nt").is_some());
        assert!(fuzzy_match_score("New Tab", "Ctrl+T", "zzz").is_none());
    }

    #[test]
    fn external_pages_cannot_emit_internal_action_links() {
        assert_eq!(
            safe_link_for_tab("action:clear_all_site_data", "https://evil.example/", "https://evil.example/", false),
            None
        );
        assert_eq!(
            safe_link_for_tab("lumen://settings", "https://evil.example/", "https://evil.example/", false),
            None
        );
        assert_eq!(
            safe_link_for_tab("action:toggle_adblock", "lumen://settings", "lumen://settings", false).as_deref(),
            Some("action:toggle_adblock")
        );
        assert_eq!(
            safe_link_for_tab("/about", "https://example.com/", "https://example.com/", false).as_deref(),
            Some("https://example.com/about")
        );
    }

    #[test]
    fn narrow_window_field_rect_stays_positive() {
        let (fx, fw) = field_rect(420, 96);
        assert!(fx > 0 && fw >= 96);
    }

    #[test]
    fn bookmark_overflow_and_settings_do_not_collide() {
        let mut bms = Vec::new();
        for i in 0..16 {
            bms.push(store::Bookmark {
                label: format!("Bookmark Long Name {i}"),
                url: format!("https://example{i}.com/"),
            });
        }
        let w = 1280;
        let dpi = 96;
        assert!(visible_bookmarks_count(&bms, w, dpi) < bms.len());
        // Overflow button: Button(34), not Button(33)
        assert_eq!(bookmark_bar_hit(&bms, w, dpi, w - 386), HoverTarget::Button(34));
        // Settings button: Button(33)
        assert_eq!(bookmark_bar_hit(&bms, w, dpi, w - 40), HoverTarget::Button(33));
        assert_eq!(bookmark_bar_hit(&bms, w, dpi, w - 120), HoverTarget::Button(32));
        assert_eq!(bookmark_bar_hit(&bms, w, dpi, w - 230), HoverTarget::Button(31));
        assert_eq!(bookmark_bar_hit(&bms, w, dpi, w - 310), HoverTarget::Button(30));
    }
}
