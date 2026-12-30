//! Extension synchronization with the WebView2 profile via `wv2_staged`.
//! - Never falls back to unstaged original directories if staging fails.
//! - Matches extensions strictly by persisted `ext_id` (mapped from path hash),
//!   never by spoofable localized display names.
//! - Skips staging threads and `GetBrowserExtensions` IPC completely when no
//!   extensions are configured, keeping cold Pro startup fast and lean.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2_13, ICoreWebView2BrowserExtension, ICoreWebView2Profile7,
};
use webview2_com::{
    BrowserExtensionEnableCompletedHandler, BrowserExtensionRemoveCompletedHandler,
    ProfileAddBrowserExtensionCompletedHandler, ProfileGetBrowserExtensionsCompletedHandler,
    take_pwstr,
};
use windows_core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR};

use super::{WebViewManager, WvEvent};
use crate::extbridge;
use crate::json::{app_dir, write_atomic};
use crate::store;

static STAGE_ERRS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

fn stage_errs() -> &'static Mutex<Vec<String>> {
    STAGE_ERRS.get_or_init(|| Mutex::new(Vec::new()))
}

fn id_map_path() -> PathBuf {
    extbridge::staged_root().join("ext_ids.txt")
}

fn load_persisted_id_map() -> HashMap<String, String> {
    let mut map = HashMap::new();
    let p = id_map_path();
    let Ok(meta) = std::fs::metadata(&p) else {
        return map;
    };
    if meta.len() > 256 * 1024 {
        return map;
    }
    let Ok(raw) = std::fs::read_to_string(&p) else {
        return map;
    };
    for line in raw.lines() {
        if let Some((hash, id)) = line.split_once('\t') {
            let h = hash.trim();
            let eid = id.trim();
            if h.len() == 16 && !eid.is_empty() && eid.len() <= 128 {
                map.insert(h.to_string(), eid.to_string());
            }
        }
    }
    map
}

fn persist_ext_id(orig_dir: &str, ext_id: &str) {
    if ext_id.is_empty() || ext_id.len() > 128 || ext_id.contains(['\t', '\r', '\n']) {
        return;
    }
    let hash = extbridge::path_hash_hex(orig_dir);
    let mut map = load_persisted_id_map();
    if map.get(&hash).map(|s| s.as_str()) == Some(ext_id) {
        return;
    }
    map.insert(hash, ext_id.to_string());
    let mut lines: Vec<String> = map.iter().map(|(h, id)| format!("{h}\t{id}")).collect();
    lines.sort();
    let _ = write_atomic(&id_map_path(), lines.join("\n").as_bytes());
}

impl WebViewManager {
    pub fn record_loaded_extension(&mut self, name: &str, id: &str, dir: &str) {
        if !id.is_empty() {
            let norm_dir = dir.trim().to_ascii_lowercase();
            if !norm_dir.is_empty() {
                self.ext_dir_ids.insert(norm_dir.clone(), id.to_string());
                persist_ext_id(&norm_dir, id);
            }
            if !self.loaded_extensions.iter().any(|(_, eid)| eid == id) {
                self.loaded_extensions
                    .push((name.to_string(), id.to_string()));
            }
        }
    }

    pub fn take_matching_pending_ext_ui(
        &mut self,
        dir: &str,
    ) -> Option<(String, bool, (i32, i32), i32)> {
        let p_dir = self.pending_ext_ui.as_ref()?.0.to_ascii_lowercase();
        let d_low = dir.trim().to_ascii_lowercase();
        if p_dir == d_low || d_low.is_empty() {
            self.pending_ext_ui.take()
        } else {
            None
        }
    }

    pub(super) fn has_desired_extensions() -> bool {
        !Self::desired_extension_dirs().is_empty()
    }

    fn desired_extension_dirs() -> Vec<String> {
        let mut dirs = store::wv2_extension_dirs();
        if let Ok(env_dir) = std::env::var("LUMEN_WV2_EXT_DIR") {
            let p = Path::new(&env_dir);
            if p.is_dir() && p.join("manifest.json").exists() && !dirs.contains(&env_dir) {
                dirs.push(env_dir);
            }
        }
        dirs
    }

    /// Stages extensions into `wv2_staged`. Extensions that fail staging are rejected
    /// rather than falling back to the unstaged original directory.
    fn stage_extension_pairs(dirs: Vec<String>) -> (Vec<(String, String)>, Vec<String>) {
        let mut pairs = Vec::with_capacity(dirs.len());
        let mut errs = Vec::new();
        for orig in dirs {
            match extbridge::stage_extension(Path::new(&orig)) {
                Ok(staged) => pairs.push((orig, staged.to_string_lossy().into_owned())),
                Err(e) => {
                    errs.push(format!("Extension staging blocked ({orig}): {e}"));
                }
            }
        }
        (pairs, errs)
    }

    fn navigate_now(wv: &ICoreWebView2, url: &str) {
        let u = HSTRING::from(url);
        unsafe {
            let _ = wv.Navigate(PCWSTR(u.as_ptr()));
        }
    }

    fn add_staged_sequentially(
        prof: ICoreWebView2Profile7,
        to_add: Arc<Vec<(String, String)>>,
        idx: usize,
        tx: std::sync::mpsc::Sender<WvEvent>,
    ) {
        if idx >= to_add.len() {
            return;
        }
        let (orig_dir, staged_dir) = to_add[idx].clone();
        let path_h = HSTRING::from(staged_dir.as_str());
        let prof_next = prof.clone();
        let to_add_next = to_add.clone();
        let tx_next = tx.clone();
        let tx_cb = tx.clone();
        let add_h = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(move |hr, ext| {
            if hr.is_ok() {
                if let Some(ext) = ext {
                    unsafe {
                        let mut np = PWSTR::null();
                        let mut ip = PWSTR::null();
                        let name = if ext.Name(&mut np).is_ok() {
                            take_pwstr(np)
                        } else {
                            orig_dir.clone()
                        };
                        let id = if ext.Id(&mut ip).is_ok() {
                            take_pwstr(ip)
                        } else {
                            String::new()
                        };
                        if !id.is_empty() {
                            persist_ext_id(&orig_dir, &id);
                        }
                        let _ = tx_cb.send(WvEvent::ExtensionLoaded {
                            name,
                            id,
                            dir: orig_dir.clone(),
                        });
                    }
                }
            } else {
                let _ = tx_cb.send(WvEvent::ExtensionError(format!(
                    "Extension load error ({orig_dir}): {hr:?}"
                )));
            }
            Self::add_staged_sequentially(
                prof_next.clone(),
                to_add_next.clone(),
                idx + 1,
                tx_next.clone(),
            );
            Ok(())
        }));
        unsafe {
            if prof
                .AddBrowserExtension(PCWSTR(path_h.as_ptr()), &add_h)
                .is_err()
            {
                Self::add_staged_sequentially(prof, to_add, idx + 1, tx);
            }
        }
    }

    pub fn apply_staged_extensions(&self, desired_pairs: Vec<(String, String)>) {
        let Some(any_tab) = self.tabs.values().next() else {
            return;
        };
        let webview = &any_tab.webview;
        unsafe {
            let Ok(wv13) = webview.cast::<ICoreWebView2_13>() else {
                let _ = self
                    .tx
                    .send(WvEvent::ExtensionError("Profile API unavailable".into()));
                return;
            };
            let Ok(prof) = wv13.Profile() else {
                let _ = self
                    .tx
                    .send(WvEvent::ExtensionError("WebView2 profile error".into()));
                return;
            };
            let Ok(prof7) = prof.cast::<ICoreWebView2Profile7>() else {
                let _ = self.tx.send(WvEvent::ExtensionError(
                    "Profile7 (extensions API) unavailable".into(),
                ));
                return;
            };

            let persisted_ids = load_persisted_id_map();
            let desired_ids: Vec<Option<String>> = desired_pairs
                .iter()
                .map(|(orig, _)| {
                    let norm = orig.trim().to_ascii_lowercase();
                    self.ext_dir_ids
                        .get(&norm)
                        .cloned()
                        .or_else(|| persisted_ids.get(&extbridge::path_hash_hex(&norm)).cloned())
                })
                .collect();
            let force_reload = extbridge::needs_profile_bridge_reload();
            let prof_cb = prof7.clone();
            let tx = self.tx.clone();

            let handler = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(
                move |hr, list| {
                    let mut matched: HashSet<usize> = HashSet::new();
                    let mut to_remove: Vec<ICoreWebView2BrowserExtension> = Vec::new();
                    if hr.is_ok() {
                        if let Some(list) = list {
                            let mut count = 0u32;
                            if list.Count(&mut count).is_ok() {
                                for i in 0..count {
                                    let Ok(ext) = list.GetValueAtIndex(i) else {
                                        continue;
                                    };
                                    let mut np = PWSTR::null();
                                    let mut ip = PWSTR::null();
                                    let name = if ext.Name(&mut np).is_ok() {
                                        take_pwstr(np)
                                    } else {
                                        String::new()
                                    };
                                    let id = if ext.Id(&mut ip).is_ok() {
                                        take_pwstr(ip)
                                    } else {
                                        String::new()
                                    };
                                    if force_reload {
                                        to_remove.push(ext);
                                        continue;
                                    }
                                    // Match strictly by exact WebView2 extension ID bound to the staged path hash.
                                    let found_idx = if id.is_empty() {
                                        None
                                    } else {
                                        desired_ids.iter().enumerate().find_map(|(idx, known)| {
                                            if !matched.contains(&idx)
                                                && known.as_deref() == Some(id.as_str())
                                            {
                                                Some(idx)
                                            } else {
                                                None
                                            }
                                        })
                                    };
                                    if let Some(idx) = found_idx {
                                        matched.insert(idx);
                                        let mut enabled = BOOL(0);
                                        if ext.IsEnabled(&mut enabled).is_ok() && !enabled.as_bool()
                                        {
                                            let eh = BrowserExtensionEnableCompletedHandler::create(
                                                Box::new(|_| Ok(())),
                                            );
                                            let _ = ext.Enable(true, &eh);
                                        }
                                        let orig_dir = desired_pairs[idx].0.clone();
                                        let _ = tx.send(WvEvent::ExtensionLoaded {
                                            name,
                                            id,
                                            dir: orig_dir,
                                        });
                                    } else {
                                        to_remove.push(ext);
                                    }
                                }
                            }
                        }
                    }

                    let to_add = Arc::new(
                        desired_pairs
                            .iter()
                            .enumerate()
                            .filter(|(idx, _)| !matched.contains(idx))
                            .map(|(_, pair)| pair.clone())
                            .collect::<Vec<(String, String)>>(),
                    );

                    if to_remove.is_empty() {
                        if force_reload {
                            extbridge::mark_profile_bridge_reloaded();
                        }
                        Self::add_staged_sequentially(prof_cb.clone(), to_add, 0, tx.clone());
                        return Ok(());
                    }

                    let rem_pending = Arc::new(AtomicUsize::new(to_remove.len()));
                    for ext in to_remove {
                        let rp = rem_pending.clone();
                        let p_after = prof_cb.clone();
                        let add_after = to_add.clone();
                        let tx_after = tx.clone();
                        let finish_rem = move || {
                            if rp.fetch_sub(1, Ordering::AcqRel) == 1 {
                                if force_reload {
                                    extbridge::mark_profile_bridge_reloaded();
                                }
                                Self::add_staged_sequentially(
                                    p_after.clone(),
                                    add_after.clone(),
                                    0,
                                    tx_after.clone(),
                                );
                            }
                        };
                        let rh =
                            BrowserExtensionRemoveCompletedHandler::create(Box::new(move |_| {
                                finish_rem();
                                Ok(())
                            }));
                        if ext.Remove(&rh).is_err() {
                            if rem_pending.fetch_sub(1, Ordering::AcqRel) == 1 {
                                if force_reload {
                                    extbridge::mark_profile_bridge_reloaded();
                                }
                                Self::add_staged_sequentially(
                                    prof_cb.clone(),
                                    to_add.clone(),
                                    0,
                                    tx.clone(),
                                );
                            }
                        }
                    }
                    Ok(())
                },
            ));
            let _ = prof7.GetBrowserExtensions(&handler);
        }
    }

    pub(super) fn spawn_stage_and_sync(&self, force_when_empty: bool) {
        let dirs = Self::desired_extension_dirs();
        if dirs.is_empty() {
            if force_when_empty {
                self.apply_staged_extensions(Vec::new());
            }
            return;
        }
        let tx = self.staged_tx.clone();
        std::thread::spawn(move || {
            let (pairs, errs) = Self::stage_extension_pairs(dirs);
            if !errs.is_empty() {
                if let Ok(mut q) = stage_errs().lock() {
                    q.extend(errs);
                }
            }
            let _ = tx.send(pairs);
            crate::net::notify_ui();
        });
    }

    pub fn poll_staged_extensions(&self) {
        let drained_errs: Vec<String> = stage_errs()
            .lock()
            .ok()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default();
        for msg in drained_errs {
            let _ = self.tx.send(WvEvent::ExtensionError(msg));
        }
        while let Ok(pairs) = self.staged_rx.try_recv() {
            self.apply_staged_extensions(pairs);
        }
    }

    pub(super) fn boot_profile_extensions(
        &self,
        webview: &ICoreWebView2,
        initial_nav: Option<String>,
    ) {
        if let Some(ref u) = initial_nav {
            Self::navigate_now(webview, u);
        }
        if !self.extensions_enabled_in_env {
            return;
        }
        self.spawn_stage_and_sync(false);
    }

    pub fn sync_profile_extensions(&mut self) {
        if self.env.is_some() && !self.extensions_enabled_in_env {
            return;
        }
        let had_loaded = !self.loaded_extensions.is_empty() || !self.ext_dir_ids.is_empty();
        self.loaded_extensions.clear();
        self.ext_dir_ids.clear();
        self.spawn_stage_and_sync(had_loaded);
    }

    pub fn install_extension_now(&self, dir: &str) -> Result<(), String> {
        if !Path::new(dir).join("manifest.json").exists() {
            return Err("No manifest.json found in directory".into());
        }
        store::add_wv2_extension_dir(dir);
        if self.env.is_some() && !self.extensions_enabled_in_env {
            return Ok(());
        }
        if let Some(any_tab) = self.tabs.values().next() {
            self.load_extension_on_webview(&any_tab.webview, dir);
        }
        Ok(())
    }

    fn load_extension_on_webview(&self, webview: &ICoreWebView2, orig_dir: &str) {
        let staged_dir = match extbridge::stage_extension(Path::new(orig_dir)) {
            Ok(p) => p.to_string_lossy().into_owned(),
            Err(e) => {
                let _ = self.tx.send(WvEvent::ExtensionError(format!(
                    "Extension staging blocked ({orig_dir}): {e}"
                )));
                return;
            }
        };
        unsafe {
            let Ok(wv13) = webview.cast::<ICoreWebView2_13>() else {
                let _ = self
                    .tx
                    .send(WvEvent::ExtensionError("Profile API unavailable".into()));
                return;
            };
            let Ok(prof) = wv13.Profile() else {
                let _ = self
                    .tx
                    .send(WvEvent::ExtensionError("WebView2 profile error".into()));
                return;
            };
            let Ok(prof7) = prof.cast::<ICoreWebView2Profile7>() else {
                let _ = self.tx.send(WvEvent::ExtensionError(
                    "Profile7 (extensions API) unavailable".into(),
                ));
                return;
            };
            let path_h = HSTRING::from(staged_dir.as_str());
            let tx = self.tx.clone();
            let dir_s = orig_dir.to_string();
            let handler = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(
                move |hr, ext| {
                    if hr.is_ok() {
                        if let Some(ext) = ext {
                            let mut np = PWSTR::null();
                            let mut ip = PWSTR::null();
                            let name = if ext.Name(&mut np).is_ok() {
                                take_pwstr(np)
                            } else {
                                dir_s.clone()
                            };
                            let id = if ext.Id(&mut ip).is_ok() {
                                take_pwstr(ip)
                            } else {
                                String::new()
                            };
                            if !id.is_empty() {
                                persist_ext_id(&dir_s, &id);
                            }
                            let _ = tx.send(WvEvent::ExtensionLoaded {
                                name,
                                id,
                                dir: dir_s.clone(),
                            });
                        }
                    } else {
                        let _ = tx.send(WvEvent::ExtensionError(format!(
                            "Extension load error ({dir_s}): {hr:?}"
                        )));
                    }
                    Ok(())
                },
            ));
            let _ = prof7.AddBrowserExtension(PCWSTR(path_h.as_ptr()), &handler);
        }
    }

    pub fn create_sample_mv3_extension() -> Result<String, String> {
        let dir = app_dir().join("wv2_extensions").join("lumen_booster_mv3");
        std::fs::create_dir_all(&dir).map_err(|e| format!("directory error: {e}"))?;
        let manifest = r#"{
  "manifest_version": 3,
  "name": "LumenBooster MV3",
  "version": "1.0.0",
  "description": "Real Chrome MV3 extension for Lumen: indicates active extension engine.",
  "content_scripts": [
    {
      "matches": ["http://*/*", "https://*/*"],
      "js": ["content.js"],
      "run_at": "document_idle"
    }
  ]
}"#;
        let content_js = r#"(function(){
  try {
    document.documentElement.setAttribute('data-lumen-mv3', 'active');
  } catch(e) {}
})();"#;
        write_atomic(&dir.join("manifest.json"), manifest.as_bytes())?;
        write_atomic(&dir.join("content.js"), content_js.as_bytes())?;
        Ok(dir.to_string_lossy().into_owned())
    }
}
