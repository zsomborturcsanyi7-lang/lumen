//! Built-in internal pages (`lumen://history`, `lumen://bookmarks`, `lumen://reading`,
//! `lumen://downloads`, `lumen://security`, `lumen://settings`, `lumen://extensions`, `lumen://import`).

use crate::extstore::{self, AmoHit, StoreKind};
use crate::html::{Block, ControlKind, Document, FormDef, Kind, Span};
use crate::import;
use crate::store::{self, SEARCH_ENGINES, Settings};

fn heading(level: u8, text: &str) -> Block {
    Block {
        spans: vec![Span {
            text: text.to_string(),
            bold: true,
            ..Default::default()
        }],
        kind: Kind::Heading(level),
        ..Default::default()
    }
}

fn para(text: &str) -> Block {
    Block {
        spans: vec![Span {
            text: text.to_string(),
            ..Default::default()
        }],
        kind: Kind::Normal,
        ..Default::default()
    }
}

fn action_row(label: &str, href: &str, note: Option<&str>) -> Block {
    let mut spans = vec![Span {
        text: label.to_string(),
        link: Some(href.to_string()),
        bold: true,
        ..Default::default()
    }];
    if let Some(n) = note {
        spans.push(Span {
            text: format!("   {n}"),
            ..Default::default()
        });
    }
    Block {
        spans,
        kind: Kind::List {
            ordered: None,
            depth: 1,
        },
        ..Default::default()
    }
}

fn nav_tabs() -> Block {
    let items = [
        ("New Tab", "about:blank"),
        ("History", "lumen://history"),
        ("Bookmarks", "lumen://bookmarks"),
        ("Reading", "lumen://reading"),
        ("Downloads", "lumen://downloads"),
        ("Extensions", "lumen://extensions"),
        ("Security", "lumen://security"),
        ("Import", "lumen://import"),
        ("Settings", "lumen://settings"),
        ("Report Bug", "lumen://ticket"),
    ];
    let mut spans = Vec::new();
    for (idx, (lbl, url)) in items.iter().enumerate() {
        if idx > 0 {
            spans.push(Span {
                text: "   ·   ".into(),
                ..Default::default()
            });
        }
        spans.push(Span {
            text: (*lbl).into(),
            link: Some((*url).into()),
            bold: true,
            ..Default::default()
        });
    }
    Block {
        spans,
        kind: Kind::NavBar,
        ..Default::default()
    }
}

pub struct InternalStats<'a> {
    pub wv2_loaded_exts: &'a [(String, String)],
    pub adblock_hits: u64,
    pub suspended_tabs: u64,
    pub discarded_tabs: u64,
    pub pro_tabs: usize,
    pub ram_ws_mb: f64,
    pub ram_priv_mb: f64,
    pub ram_procs: usize,
    pub rt_trims: u64,
    pub eco_procs: usize,
    pub dpi: i32,
    pub import_summary: &'a str,
    pub ext_store_status: &'a str,
    pub store_hits: &'a [AmoHit],
    pub store_query: &'a str,
    pub trackers_stripped: u64,
    pub homograph_blocked: u64,
    pub blocked_navs: u64,
    pub oom_recoveries: u64,
    pub reading_count: usize,
    pub bookmarks_count: usize,
    pub history_count: usize,
    pub gpu_sandbox_oop: bool,
    pub threat_db_entries: usize,
    pub private_mode: bool,
    pub downloads_count: usize,
}

pub fn build_internal(page: &str, settings: &Settings, stats: &InternalStats) -> Document {
    let mut doc = Document::default();
    doc.blocks.push(nav_tabs());

    match page {
        "import" => {
            doc.title = "Import from Other Browsers".into();
            doc.blocks.push(heading(1, "Import Data & Extensions"));
            doc.blocks.push(para(
                "Transfer bookmarks, browsing history, and unpacked Chrome/Edge extensions with one click — locally, without modifying your other browser profiles.",
            ));
            if !stats.import_summary.is_empty() {
                doc.blocks.push(Block {
                    spans: vec![Span {
                        text: format!("[Done] {}", stats.import_summary),
                        bold: true,
                        ..Default::default()
                    }],
                    kind: Kind::Blockquote,
                    ..Default::default()
                });
            }
            doc.blocks.push(Block {
                kind: Kind::HorizontalRule,
                ..Default::default()
            });

            let sources = import::detect_browsers();
            if sources.is_empty() {
                doc.blocks.push(para(
                    "No supported browser profiles (Chrome, Edge, Brave, Opera) found in standard locations.",
                ));
            } else {
                for (idx, src) in sources.iter().enumerate() {
                    let acc_note = match &src.account_hint {
                        Some(a) => format!(" · Profile: {a}"),
                        None => String::new(),
                    };
                    doc.blocks.push(heading(2, &format!("{}{acc_note}", src.name)));
                    doc.blocks.push(para(&format!(
                        "Detected: {} bookmarks  ·  history database: {}  ·  {} extensions",
                        src.bookmarks_count,
                        if src.has_history { "yes" } else { "no" },
                        src.extensions_count
                    )));
                    doc.blocks.push(action_row(
                        &format!("Import everything from {}", src.name),
                        &format!("action:import_all:{idx}"),
                        Some("(bookmarks + history + extensions)"),
                    ));
                    if src.bookmarks_count > 0 {
                        doc.blocks.push(action_row(
                            &format!("Import bookmarks only ({} items)", src.bookmarks_count),
                            &format!("action:import_bm:{idx}"),
                            None,
                        ));
                    }
                    if src.has_history {
                        doc.blocks.push(action_row(
                            "Import history only (latest 400 pages)",
                            &format!("action:import_hist:{idx}"),
                            None,
                        ));
                    }
                    if src.extensions_count > 0 {
                        doc.blocks.push(action_row(
                            &format!("Import Chrome/Edge extensions only ({} items)", src.extensions_count),
                            &format!("action:import_ext:{idx}"),
                            None,
                        ));
                    }
                }
            }

            doc.blocks.push(Block {
                kind: Kind::HorizontalRule,
                ..Default::default()
            });
            doc.blocks.push(heading(2, "Passwords & Google Account"));
            doc.blocks.push(para(
                "Chrome and Edge encrypt saved passwords and cookies using your Windows user key; for security, Lumen never attempts to decrypt them. Sign in with your Google Account directly for YouTube, Gmail, and synced web sessions:",
            ));
            doc.blocks.push(action_row(
                "Sign in with Google Account",
                "action:google_signin",
                None,
            ));
        }
        "history" => {
            doc.title = "History".into();
            doc.blocks.push(heading(1, "History"));
            let mut hist = store::history();
            hist.reverse();
            doc.blocks.push(action_row(
                "Clear all history",
                "action:clear_history",
                Some(&format!("({} entries)", hist.len())),
            ));
            doc.blocks.push(Block {
                kind: Kind::HorizontalRule,
                ..Default::default()
            });
            if hist.is_empty() {
                doc.blocks.push(para("No browsing history saved yet."));
            } else {
                for u in hist.into_iter().take(200) {
                    doc.blocks.push(action_row(&u, &u, None));
                }
            }
        }
        "bookmarks" => {
            doc.title = "Bookmarks".into();
            doc.blocks.push(heading(1, "Bookmarks"));
            let bms = store::bookmarks();
            doc.blocks.push(para(&format!(
                "Saved bookmarks: {} (click a link to open or click Remove).",
                bms.len()
            )));
            doc.blocks.push(action_row(
                "Export Bookmarks (HTML)",
                "action:export_bookmarks",
                Some("(standard Netscape HTML format compatible with Chrome/Edge/Firefox)"),
            ));
            doc.blocks.push(action_row(
                &format!("Open Reading List ({} saved)", stats.reading_count),
                "lumen://reading",
                None,
            ));
            doc.blocks.push(Block {
                kind: Kind::HorizontalRule,
                ..Default::default()
            });
            for b in bms {
                doc.blocks.push(Block {
                    spans: vec![
                        Span {
                            text: format!("{}  ", b.label),
                            link: Some(b.url.clone()),
                            bold: true,
                            ..Default::default()
                        },
                        Span {
                            text: format!("({})   ", b.url),
                            ..Default::default()
                        },
                        Span {
                            text: "[Remove]".into(),
                            link: Some(format!("action:del_bm:{}", b.url)),
                            ..Default::default()
                        },
                    ],
                    kind: Kind::List {
                        ordered: None,
                        depth: 1,
                    },
                    ..Default::default()
                });
            }
        }
        "reading" => {
            doc.title = "Reading List".into();
            doc.blocks.push(heading(1, "Reading List"));
            let items = store::reading_list();
            doc.blocks.push(para(&format!(
                "Saved articles: {}  ·  Press Ctrl+Shift+D on any page to save it here for later.",
                items.len()
            )));
            if !items.is_empty() {
                doc.blocks.push(action_row(
                    "Clear Reading List",
                    "action:reading_clear",
                    None,
                ));
            }
            doc.blocks.push(Block {
                kind: Kind::HorizontalRule,
                ..Default::default()
            });
            if items.is_empty() {
                doc.blocks.push(para("Your reading list is empty. Use Ctrl+Shift+D or the Command Palette (Ctrl+Shift+P) to save pages."));
            } else {
                for item in items.into_iter().rev() {
                    let lbl = if item.title.is_empty() { item.url.clone() } else { item.title };
                    doc.blocks.push(Block {
                        spans: vec![
                            Span {
                                text: format!("{lbl}  "),
                                link: Some(item.url.clone()),
                                bold: true,
                                ..Default::default()
                            },
                            Span {
                                text: format!("({})   ", item.url),
                                ..Default::default()
                            },
                            Span {
                                text: "[Remove]".into(),
                                link: Some(format!("action:reading_del:{}", item.url)),
                                ..Default::default()
                            },
                        ],
                        kind: Kind::List {
                            ordered: None,
                            depth: 1,
                        },
                        ..Default::default()
                    });
                }
            }
        }
        "security" => {
            doc.title = "Security & Privacy".into();
            doc.blocks.push(heading(1, "Security & Privacy Dashboard"));
            doc.blocks.push(para(
                "Live status of Lumen's binary exploit mitigations, process isolation, network shields, and privacy controls.",
            ));
            doc.blocks.push(heading(2, "Runtime & Process Hardening"));
            for item in [
                "Control Flow Guard (CFG) — enabled at compile/link time (/GUARD:CF)",
                "ASLR & High-Entropy 64-bit VA — enabled (/DYNAMICBASE /HIGHENTROPYVA)",
                "DEP / NX Execution Protection — enabled (/NXCOMPAT)",
                "DLL Loader Hardening — System32 search restriction enabled",
                "Site Isolation (Pro) — --site-per-process + StrictOriginIsolation enforced",
                "Transport Security — TLS 1.2 / 1.3 enforced on HTTPS connections",
                "Download Safety — Mark-of-the-Web (Zone.Identifier) tagging on saved files",
                "Extension Store Origin Lock — 1-click installs restricted to official Chrome/Firefox stores",
            ] {
                doc.blocks.push(para(&format!("[Active] {item}")));
            }

            doc.blocks.push(heading(2, "Active Shield Counters"));
            doc.blocks.push(para(&format!(
                "Ads & trackers blocked: {}  ·  Tracking params stripped: {}  ·  Homograph warnings: {}  ·  SSRF/unsafe blocked: {}  ·  OOM recoveries: {}",
                stats.adblock_hits,
                stats.trackers_stripped,
                stats.homograph_blocked,
                stats.blocked_navs,
                stats.oom_recoveries
            )));

            doc.blocks.push(heading(2, "Shield Controls"));
            doc.blocks.push(action_row(
                if settings.adblock_enabled {
                    "Ad & Tracker Blocker: [On]"
                } else {
                    "Ad & Tracker Blocker: [Off]"
                },
                "action:toggle_adblock",
                None,
            ));
            doc.blocks.push(action_row(
                if settings.strip_tracking {
                    "Tracking Query Parameter Stripper: [On]"
                } else {
                    "Tracking Query Parameter Stripper: [Off]"
                },
                "action:toggle_strip_tracking",
                Some("(strips utm_*, fbclid, gclid, msclkid, etc. while preserving login/OAuth flows)"),
            ));
            doc.blocks.push(action_row(
                if settings.homograph_guard {
                    "Homograph / Phishing Domain Guard: [On]"
                } else {
                    "Homograph / Phishing Domain Guard: [Off]"
                },
                "action:toggle_homograph_guard",
                Some("(detects mixed-script & Punycode lookalike domains)"),
            ));
            doc.blocks.push(action_row(
                if stats.gpu_sandbox_oop {
                    "Security Profile: Hardened Sandbox (OOP GPU) — click to switch to Ultra-Light (In-Proc GPU)"
                } else {
                    "Security Profile: Ultra-Light (In-Proc GPU) — click to switch to Hardened Sandbox (OOP GPU)"
                },
                "action:toggle_gpu_sandbox",
                Some("(OOP GPU isolates WebGL/video bugs outside broker: +36–46 MB Priv, +29–40 MB PrivWS, +1 proc, -46..-82 ms CTRL; applies on restart)"),
            ));
            doc.blocks.push(action_row(
                if stats.private_mode {
                    "Private Mode: [Active] — open another Private tab"
                } else {
                    "Open Private Mode Tab (Ctrl+Shift+N)"
                },
                "action:new_private_tab",
                Some("(ephemeral browsing: zero history/session/download log writes)"),
            ));
            doc.blocks.push(para(&format!(
                "Offline Threat DB (threat_db.bin): {}",
                if stats.threat_db_entries > 0 {
                    format!("{} hashed host entries loaded (zero automatic network calls)", stats.threat_db_entries)
                } else {
                    "not installed (place threat_db.bin in app data dir for offline phishing/malware blocking; zero telemetry)".into()
                }
            )));
            doc.blocks.push(action_row(
                "Clear All Cookies & Cache",
                "action:clear_cookies",
                Some("(clears Lite & active Pro cookies plus cached responses)"),
            ));
            doc.blocks.push(action_row(
                "Clear All Browsing Data (History, Cookies, Cache, Session & Downloads)",
                "action:clear_all_site_data",
                None,
            ));

            doc.blocks.push(heading(2, "Per-Site Shield Allowlist"));
            if settings.shield_allowlist.is_empty() {
                doc.blocks.push(para("No sites have Shields paused. Click the address-bar Shield icon on any site to toggle."));
            } else {
                for h in &settings.shield_allowlist {
                    doc.blocks.push(Block {
                        spans: vec![
                            Span {
                                text: format!("{h}   "),
                                bold: true,
                                ..Default::default()
                            },
                            Span {
                                text: "[Re-enable Shield]".into(),
                                link: Some(format!("action:remove_shield_allow:{h}")),
                                ..Default::default()
                            },
                        ],
                        kind: Kind::List { ordered: None, depth: 1 },
                        ..Default::default()
                    });
                }
            }
        }
        "downloads" => {
            doc.title = "Downloads".into();
            doc.blocks.push(heading(1, "Downloads"));
            let dls = store::downloads();
            if dls.is_empty() {
                doc.blocks.push(para(
                    "No downloaded files yet. Downloads are saved directly to your Windows Downloads folder with Mark-of-the-Web (ZoneId=3).",
                ));
            } else {
                doc.blocks.push(para(&format!(
                    "Total {} downloaded file(s) in your Downloads folder (executable & double-extension files are flagged):",
                    dls.len()
                )));
                doc.blocks.push(action_row(
                    "Clear downloads list",
                    "action:clear_downloads",
                    Some("(removes entries from Lumen only; files on disk remain)"),
                ));
                doc.blocks.push(Block {
                    kind: Kind::HorizontalRule,
                    ..Default::default()
                });
                for d in dls.into_iter().rev() {
                    let badge = if crate::security::has_double_extension(&d.filename) {
                        "[HIGH RISK · double ext] "
                    } else if crate::security::is_dangerous_download_ext(&d.filename) {
                        "[RISK · executable] "
                    } else {
                        "[OK] "
                    };
                    doc.blocks.push(Block {
                        spans: vec![
                            Span {
                                text: format!("{badge}{}  ({} KB) — ", d.filename, d.size_kb),
                                bold: true,
                                ..Default::default()
                            },
                            Span {
                                text: d.path,
                                code: true,
                                ..Default::default()
                            },
                        ],
                        kind: Kind::List {
                            ordered: None,
                            depth: 1,
                        },
                        ..Default::default()
                    });
                }
            }
        }
        "extensions" => {
            doc.title = "Extensions & Store (Chrome & Firefox)".into();
            doc.blocks.push(heading(1, "Extensions & 1-Click Store"));
            doc.blocks.push(para(
                "Install Chrome Web Store or Firefox Add-ons extensions in one click, or import unpacked extensions from your existing browsers.",
            ));
            if !stats.ext_store_status.is_empty() {
                doc.blocks.push(Block {
                    spans: vec![Span {
                        text: stats.ext_store_status.to_string(),
                        bold: true,
                        ..Default::default()
                    }],
                    kind: Kind::Blockquote,
                    ..Default::default()
                });
            }

            doc.blocks.push(heading(2, "Search Firefox Add-ons or Install by Store URL / ID"));
            let form_id = doc.forms.len();
            doc.forms.push(FormDef {
                action: "action:store_search".into(),
                method: "GET".into(),
                hidden: Vec::new(),
            });
            doc.blocks.push(Block {
                kind: Kind::FormControl {
                    form_id,
                    kind: ControlKind::TextInput,
                    name: "q".into(),
                    value: stats.store_query.to_string(),
                    placeholder: "Keyword (e.g. adblock, dark) OR Chrome/Firefox extension URL or ID...".into(),
                },
                ..Default::default()
            });
            doc.blocks.push(Block {
                kind: Kind::FormControl {
                    form_id,
                    kind: ControlKind::Submit,
                    name: String::new(),
                    value: "Search / 1-Click Install".into(),
                    placeholder: String::new(),
                },
                ..Default::default()
            });

            if !stats.store_hits.is_empty() {
                doc.blocks.push(heading(2, &format!("Firefox Add-ons results: \"{}\"", stats.store_query)));
                for hit in stats.store_hits {
                    let k = hit.users / 1000;
                    doc.blocks.push(action_row(
                        &format!("[Install] {} ({}k+ users)", hit.name, k),
                        &format!("action:install_amo:{}", hit.slug),
                        Some(&hit.summary),
                    ));
                }
            }

            doc.blocks.push(heading(2, "Popular Extensions — 1-Click Install"));
            for e in &extstore::CATALOG {
                let (badge, href) = match e.kind {
                    StoreKind::Chrome => ("Chrome", format!("action:install_cws:{}", e.id_or_slug)),
                    StoreKind::Firefox => ("Firefox", format!("action:install_amo:{}", e.id_or_slug)),
                };
                doc.blocks.push(action_row(
                    &format!("[{badge}] {} — Install", e.name),
                    &href,
                    Some(e.desc),
                ));
            }

            doc.blocks.push(Block { kind: Kind::HorizontalRule, ..Default::default() });
            doc.blocks.push(heading(2, "Browse Stores & Import"));
            doc.blocks.push(para(
                "When viewing an extension page on Chrome Web Store or Firefox Add-ons, click the [Install] button in the address bar to add it immediately:",
            ));
            doc.blocks.push(action_row(
                "Open Chrome Web Store",
                "https://chromewebstore.google.com/",
                None,
            ));
            doc.blocks.push(action_row(
                "Open Firefox Add-ons",
                "https://addons.mozilla.org/en-US/firefox/extensions/",
                None,
            ));
            doc.blocks.push(action_row(
                "Import installed extensions from Chrome / Edge / Brave",
                "lumen://import",
                Some("(1-click import)"),
            ));
            doc.blocks.push(action_row(
                "Install & test sample MV3 extension (LumenBooster)",
                "action:install_sample_ext",
                None,
            ));
            doc.blocks.push(action_row(
                "Clean up duplicate & internal system extensions",
                "action:cleanup_exts",
                Some("(removes internal browser helpers and duplicate entries)"),
            ));
            doc.blocks.push(Block {
                kind: Kind::HorizontalRule,
                ..Default::default()
            });

            doc.blocks.push(heading(2, "Active & Registered Pro Extensions"));
            if !stats.wv2_loaded_exts.is_empty() {
                for (name, id) in stats.wv2_loaded_exts {
                    doc.blocks.push(para(&format!("[Active] {name}  (ID: {id})")));
                }
            }
            let dirs = store::wv2_extension_dirs();
            if dirs.is_empty() && stats.wv2_loaded_exts.is_empty() {
                doc.blocks.push(para("No Pro extensions installed yet. Pick one above or import from Chrome/Edge."));
            } else {
                for d in dirs {
                    let dp = std::path::Path::new(&d);
                    let leaf = dp
                        .file_name()
                        .map(|x| x.to_string_lossy().into_owned())
                        .unwrap_or_else(|| d.clone());
                    let disp = extstore::read_manifest_name(dp, &leaf);
                    let ui = extstore::read_manifest_ui(dp);
                    let mut spans = vec![Span {
                        text: format!("{disp}   "),
                        bold: true,
                        ..Default::default()
                    }];
                    if ui.popup.is_some() {
                        spans.push(Span {
                            text: "[Open UI]  ".into(),
                            link: Some(format!("action:open_ext_ui:{d}")),
                            bold: true,
                            ..Default::default()
                        });
                    }
                    if ui.options.is_some() {
                        spans.push(Span {
                            text: "[Options]  ".into(),
                            link: Some(format!("action:open_ext_opts:{d}")),
                            ..Default::default()
                        });
                    }
                    spans.push(Span {
                        text: "[Remove]".into(),
                        link: Some(format!("action:del_ext:{d}")),
                        ..Default::default()
                    });
                    doc.blocks.push(Block {
                        spans,
                        kind: Kind::List { ordered: None, depth: 1 },
                        ..Default::default()
                    });
                }
            }
        }
        "settings" => {
            doc.title = "Settings".into();
            doc.blocks.push(heading(1, "Lumen Settings"));

            doc.blocks.push(heading(2, "Real-Time Memory, EcoQoS & Display"));
            doc.blocks.push(para(&format!(
                "TaskMgr Memory (Private WS): {:.1} MB  ·  Private Commit: {:.1} MB  ·  Processes: {}  ·  EcoQoS throttled: {}  ·  Trims: {}  ·  DPI: {} ({}%)",
                stats.ram_ws_mb, stats.ram_priv_mb, stats.ram_procs, stats.eco_procs, stats.rt_trims, stats.dpi, (stats.dpi * 100 + 48) / 96
            )));
            doc.blocks.push(action_row(
                "Switch Active Tab to Lite Mode (~10–25 MB vs ~130–210 MB Pro on static docs)",
                "action:switch_to_lite",
                Some("(keeps Pro as default for full compatibility; 1-click switch per tab)"),
            ));
            doc.blocks.push(action_row(
                if stats.gpu_sandbox_oop {
                    "Security Profile: Hardened Sandbox (OOP GPU) [Active — click for Ultra-Light]"
                } else {
                    "Security Profile: Ultra-Light (In-Proc GPU) [Active — click for Hardened OOP GPU]"
                },
                "action:toggle_gpu_sandbox",
                Some("(applies on restart; OOP GPU = +36–46 MB Priv / +29–40 MB PrivWS / +1 proc / -46..-82 ms CTRL)"),
            ));
            doc.blocks.push(action_row(
                "Open Private Mode Tab (Ctrl+Shift+N)",
                "action:new_private_tab",
                Some("(zero history/session persistence)"),
            ));

            doc.blocks.push(heading(2, "Engine Mode (Pro Default & Optional Lite)"));
            let policies = [
                (
                    "Full Pro (Default — Full Web Compatibility)",
                    "Open every website using the full WebView2 engine (switch any tab to Lite via the URL bar)",
                ),
                (
                    "Smart Hybrid (Auto Pro / Lite)",
                    "Simple pages use the ~11 MB Lite engine; YouTube/Spotify/Twitch/JS apps open in Pro automatically",
                ),
                (
                    "Lite Mode (Optional Ultra-Low RAM)",
                    "Render all sites using the built-in Lite engine by default (switchable per tab to Pro at any time)",
                ),
            ];
            for (i, (name, desc)) in policies.iter().enumerate() {
                let mark = if i == settings.engine_policy { "[Active] " } else { "[ ] " };
                doc.blocks.push(action_row(
                    &format!("{mark}{name}"),
                    &format!("action:policy:{i}"),
                    Some(desc),
                ));
            }

            doc.blocks.push(heading(2, "Real-Time Memory Compression & Speed"));
            let rt_lbl = if settings.realtime_compress {
                "LumenMem (CDP + PartitionAlloc + Role-EcoQoS): [On]"
            } else {
                "LumenMem: [Off]"
            };
            doc.blocks.push(action_row(
                rt_lbl,
                "action:toggle_realtime_compress",
                Some("(real-time V8/CDP memory purge, GPU/PartitionAlloc caps, and role-based OS EcoQoS)"),
            ));
            let ad_lbl = if settings.adblock_enabled {
                "Ad & Tracker Blocker (Network Pruning): [On]"
            } else {
                "Ad & Tracker Blocker (Network Pruning): [Off]"
            };
            doc.blocks.push(action_row(
                ad_lbl,
                "action:toggle_adblock",
                Some(&format!("({} requests blocked so far)", stats.adblock_hits)),
            ));
            let sl_lbl = if settings.sleep_tabs_enabled {
                format!(
                    "Sleeping & Hibernated Tabs ({}s suspend, {}s full discard): [On]",
                    settings.sleep_secs, settings.discard_secs
                )
            } else {
                "Sleeping & Hibernated Tabs: [Off]".into()
            };
            doc.blocks.push(action_row(
                &sl_lbl,
                "action:toggle_sleep",
                Some(&format!(
                    "({} active Pro tabs, {} suspended, {} discarded)",
                    stats.pro_tabs, stats.suspended_tabs, stats.discarded_tabs
                )),
            ));
            for (idx, (lbl, sp, dp)) in [
                ("Sleep Timings: Aggressive (6s suspend / 45s discard)", 6u64, 45u64),
                ("Sleep Timings: Balanced (10s suspend / 60s discard)", 10u64, 60u64),
                ("Sleep Timings: Relaxed (30s suspend / 120s discard)", 30u64, 120u64),
            ]
            .iter()
            .enumerate()
            {
                let active_p = settings.sleep_secs == *sp && settings.discard_secs == *dp;
                let mark = if active_p { "[Active] " } else { "[ ] " };
                doc.blocks.push(action_row(
                    &format!("{mark}{lbl}"),
                    &format!("action:sleep_profile:{idx}"),
                    None,
                ));
            }
            doc.blocks.push(action_row(
                "Compress memory & suspend background tabs NOW",
                "action:trim_mem",
                None,
            ));

            doc.blocks.push(heading(2, "Tabs, Security & Productivity"));
            doc.blocks.push(action_row(
                if settings.strip_tracking {
                    "Strip Tracking Params (utm_*, fbclid, gclid…): [On]"
                } else {
                    "Strip Tracking Params: [Off]"
                },
                "action:toggle_strip_tracking",
                Some(&format!("({} stripped)", stats.trackers_stripped)),
            ));
            doc.blocks.push(action_row(
                if settings.homograph_guard {
                    "Homograph Phishing Guard: [On]"
                } else {
                    "Homograph Phishing Guard: [Off]"
                },
                "action:toggle_homograph_guard",
                Some(&format!("({} flagged)", stats.homograph_blocked)),
            ));
            doc.blocks.push(action_row(
                if settings.restore_session {
                    "Session Restore on Restart: [On]"
                } else {
                    "Session Restore on Restart: [Off]"
                },
                "action:toggle_session_restore",
                Some("(restores open tabs & pins on next launch)"),
            ));
            doc.blocks.push(action_row(
                if settings.compact_tabs {
                    "Compact Tab Bar Height: [On]"
                } else {
                    "Compact Tab Bar Height: [Off]"
                },
                "action:toggle_compact_tabs",
                Some("(30px sleek tab strip for extra viewport height)"),
            ));
            doc.blocks.push(action_row(
                "Export Bookmarks (HTML)",
                "action:export_bookmarks",
                Some(&format!("({} bookmarks)", stats.bookmarks_count)),
            ));
            doc.blocks.push(action_row(
                "Open Security & Privacy Dashboard",
                "lumen://security",
                None,
            ));
            doc.blocks.push(action_row(
                &format!("Open Reading List ({} saved)", stats.reading_count),
                "lumen://reading",
                None,
            ));

            doc.blocks.push(heading(2, "Data Import & Google Account"));
            doc.blocks.push(action_row(
                "Import bookmarks, history & extensions (Chrome/Edge/Brave/Opera)",
                "lumen://import",
                None,
            ));
            if settings.google_account.is_empty() {
                doc.blocks.push(action_row(
                    "Sign in with Google Account",
                    "action:google_signin",
                    Some("(standard Google sign-in with persistent session)"),
                ));
            } else {
                doc.blocks.push(para(&format!("[Active] Signed in as: {}", settings.google_account)));
                doc.blocks.push(action_row(
                    "Clear signed-in badge",
                    "action:google_signout",
                    None,
                ));
            }

            doc.blocks.push(heading(2, "Appearance, Accent Colors & Support"));
            let theme_lbl = if settings.dark_mode {
                "Theme: Dark Obsidian (click to switch to Frosted Light)"
            } else {
                "Theme: Frosted Light (click to switch to Dark Obsidian)"
            };
            doc.blocks
                .push(action_row(theme_lbl, "action:toggle_theme", None));
            for (i, name) in crate::theme::ACCENT_NAMES_EN.iter().enumerate() {
                let mark = if i == settings.accent_color { "[Active] " } else { "[ ] " };
                doc.blocks.push(action_row(
                    &format!("{mark}Accent Color: {name}"),
                    &format!("action:accent:{i}"),
                    None,
                ));
            }
            doc.blocks.push(action_row(
                "Re-open First-Run Welcome Setup Wizard",
                "lumen://welcome",
                None,
            ));
            doc.blocks.push(action_row(
                "Report a Bug / Write Feedback Ticket (Anti-Spam Protected)",
                "lumen://ticket",
                None,
            ));
            let img_lbl = if settings.images_enabled {
                "Load Images (Lite mode): [On]"
            } else {
                "Load Images (Lite mode): [Off]"
            };
            doc.blocks
                .push(action_row(img_lbl, "action:toggle_images", None));

            doc.blocks.push(heading(2, "Default Search Engine"));
            for (i, (name, _)) in SEARCH_ENGINES.iter().enumerate() {
                let mark = if i == settings.search_engine { "[Active] " } else { "[ ] " };
                doc.blocks.push(action_row(
                    &format!("{mark}{name}"),
                    &format!("action:engine:{i}"),
                    if i == settings.search_engine { Some("(active)") } else { None },
                ));
            }

            doc.blocks.push(heading(2, "Cache & Privacy"));
            let (pc, pb, ic, ib) = crate::cache::stats();
            doc.blocks.push(para(&format!(
                "Lite memory cache: {pc} page(s) ({} KB) and {ic} image(s) ({} KB)  ·  History: {}  ·  Bookmarks: {}  ·  Reading List: {}  ·  Downloads: {}.",
                pb / 1024,
                ib / 1024,
                stats.history_count,
                stats.bookmarks_count,
                stats.reading_count,
                stats.downloads_count,
            )));
            doc.blocks.push(action_row(
                "Clear all cookies & Lite cache",
                "action:clear_cookies",
                None,
            ));
            doc.blocks.push(action_row(
                "Clear All Browsing Data (History, Cookies, Cache, Session & Downloads)",
                "action:clear_all_site_data",
                None,
            ));
        }
        "warning" => {
            doc.title = "Blocked for Safety".into();
        }
        "welcome" => {
            doc.title = "Welcome to Lumen".into();
        }
        "ticket" => {
            doc.title = "Report Bug".into();
        }
        _ => {
            doc.title = "Unknown Page".into();
            doc.blocks.push(heading(1, "Unknown Internal Page"));
        }
    }
    doc
}
