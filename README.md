# Lumen

A lightweight, high-DPI Windows web browser written in Rust with a **Pro-first WebView2** rendering engine (strict Site Isolation, chrome-strip `Backbuffer`, zero-buffer CDP ad/tracker blocking, optional Hardened OOP GPU sandbox), comprehensive dangerous-site defenses, true Private Mode, real-time OS memory guardrails, and Chrome & Firefox extension support.

---

## Key Features

- **Pro-First Hybrid Engine (`Pro` default / optional `Lite`)**
  - **Pro engine (default for websites):** Embedded Windows WebView2 runtime tuned with **`hybrid_fast`** (`--site-per-process`, `StrictOriginIsolation`, `--in-process-gpu`, `--renderer-process-limit=2`, `--js-flags="--memory-reducer"`, `64 / 32 MB` disk/media caches, GPU shader disk cache enabled, `2` raster threads, `PartitionAllocMemoryReclaimer`, `--no-service-autorun`, dead Edge/PrivacySandbox feature disables, `5 s / 30 s` background tab sleep, Fluent overlay scrollbars, custom crash reporting), **T=0 environment + OS DNS pre-warm**, **navigate-first** controller boot, **zero-buffer CDP `Network.setBlockedURLs`** (2 IPC calls vs 245, `0 B` response buffers), and **lazy extension runtime loading** (enabled only when extensions are installed). Full compatibility across YouTube, Spotify/DRM media, Twitch, Google sign-in, CAPTCHA/Turnstile, and DevTools (`F12`).
  - **Lite engine (instant New Tab & optional fallback):** Pure Win32 GDI + pure-Rust PNG/JPEG/GIF/BMP/ICO header-checked renderer powering instant New Tab (`about:blank`, `11.6 MB` TaskMgr `PrivWS` / `14.4 MB` private commit), built-in `lumen://` pages, and an optional `< 40 MB` reading fallback toggled per tab (`Ctrl+Shift+E` / URL bar) or in `lumen://settings` (`Full Pro`, `Smart Hybrid`, `Lite Mode`). Zero `google.com/s2` favicon leaks (origin `/favicon.ico` only).
- **Command Palette, Productivity & Tab Management**
  - **Command Palette (`Ctrl+Shift+P` / `Ctrl+Space`):** Centered fuzzy-searchable launcher over actions, open tabs, bookmarks, history, and `lumen://` pages.
  - **Pinned Tabs & Tab Audio/Mute:** Right-click to pin/unpin (compact icon-only pills protected from `Ctrl+W`, close-others/close-right, and idle discard); interactive tab mute button (`Ctrl+M` or right-click).
  - **Reading List (`Ctrl+Shift+D`, `lumen://reading`):** Save articles locally and manage them from a dedicated built-in page.
  - **Session Restore, Compact Tab Bar & Bookmark HTML Export:** Optional restart session restore, compact `30px` tab strip, save page HTML (`Ctrl+S` with Mark-of-the-Web), collision-numbered Netscape HTML bookmark export, and smooth toast notifications.
- **First-Run Setup & 5 Accent Themes**
  - Guided 3-step onboarding (`lumen://welcome`) with **Dark Obsidian** and **Frosted Light** modes, **5 accent colors**, search engine selection, and optional Chrome/Edge import.
- **Dangerous-Site Protection & Private Mode (Sprint 4 Hardened)**
  - **Host-level WebView2 guards:** Default-deny external URI schemes (`LaunchingExternalUriScheme`: blocks `ms-msdt:`, `search-ms:`, `shell:`, `cmd:`, `file:`), fail-closed TLS errors (`ServerCertificateErrorDetected`), default-deny permissions (`Camera`, `Microphone`, `Geolocation`, `Notifications`, `ScreenCapture`), `BasicAuth` anti-spoof guard, `ScriptDialogOpening` alert-loop throttling (`2/10 s`), `NewWindowRequested` user-gesture/rate-limit (`1/s`, `noopener`), persistent anti-spoof fullscreen origin overlay (`ContainsFullScreenElementChanged`), `SetAreHostObjectsAllowed(false)`, and safe `ProcessFailed` recovery (`lumen://warning`, no crash loops).
  - **Downloads, Extensions & Phishing Defense:** Executable/double-extension (`.pdf.exe`) blocking, BiDi/reserved-name (`COM0-9`/`LPT0-9`)/ADS filename sanitization, enforced Mark-of-the-Web (`:Zone.Identifier`), download rate limit (`3/10 s`), exact `clients2.googleusercontent.com` allowlist + post-redirect check, in-memory-only extension bridge (`v6`), zero-telemetry offline SHA-256 `LMNTDB01` threat DB (`lumen://warning`), and 1-click **Hardened Sandbox (OOP GPU)** toggle in `lumen://security`.
  - **True Private Mode (`Ctrl+Shift+N`) & Complete Clear Data:** Ephemeral `IsInPrivateModeEnabled(true)` tabs with zero history/session/`closed_tabs`/Google-badge persistence, plus full `ClearBrowsingDataAll` (including favicons, history, downloads, session, and `pending_wv2_wipe` marker when Pro is closed).
- **Low-Memory Design & OOM Fault-Tolerance**
  - Chrome-strip `Backbuffer` behind Pro tabs (`-5.28 MB` real `PrivBytes`), minimized `WM_PAINT` skip, honest 1-syscall Task Manager **`PrivWS`** RAM pill, tiered `ProcessMemoryPriority` + `IGNORE_TIMER_RESOLUTION`, **Job Object soft-limit notification** (hibernates idle tabs before OOM, never hard-kills), `128`-entry LRU favicon cap, and `500 ms` idle timer (`1000 ms` minimized).
  - Verified **Pro + Site Isolation** measurements vs Google Chrome and Microsoft Edge ([BENCHMARKS.md](BENCHMARKS.md)):
    - **`example.com`:** **`75.5 MB` TaskMgr `PrivWS`** / `127.7 MB` priv (`6` procs, `2.41 s` CPU) vs Chrome `190.4 / 267.0 MB` (`15` procs) & Edge `285.0 / 441.7 MB` (`18` procs); `728 ms` cold load vs `717 / 903 ms`.
    - **`Wikipedia`:** **`146.3 MB` `PrivWS`** / `201.3 MB` priv (`6` procs, `4.28 s` CPU) vs Chrome `265.4 / 378.8 MB` & Edge `335.4 / 494.4 MB`; `1225 ms` cold load vs `1740 / 1832 ms`.
    - **`YouTube`:** **`329.2 MB` `PrivWS`** / `427.8 MB` priv (`8` procs, `11.86 s` CPU) vs Chrome `425.1 / 581.0 MB` & Edge `553.9 / 775.9 MB`; `2117 ms` cold load vs `11483 / 5601 ms` (`2/3`).
    - **3-Tab Multi-Tab:** **`347.8 MB` `PrivWS`** / `453.7 MB` priv (`10` procs, `12.52 s` CPU) vs Chrome `464.2 / 635.9 MB` & Edge `538.9 / 759.9 MB`.
    - **Idle New Tab (`about:blank`):** **`11.6 MB` `PrivWS`** / `14.4 MB` priv (`1` proc, `61.3 ms` launch) vs Chrome `188.3 MB` & Edge `289.2 MB`.
    - **Reliability:** **`20/20`** fresh-profile stress runs (`0` stalls), **`10/10`** major-site smoke test, **`1.13 MB`** (`1,189,888` B) standalone binary.
- **Extensions (Chrome MV2/MV3 & Firefox Add-ons)**
  - One-click download & install from the Chrome Web Store and Firefox Add-ons (AMO), or load unpacked extensions from disk. (When extensions were lazily disabled at WebView2 boot on a clean profile, installing one prompts a restart to activate.)
  - Origin-locked extension popup/options host window (`chrome-extension://`) and bundled optional **LumenBooster** MV3 starter extension (`action:install_sample_ext`).
- **Security & Privacy Shield**
  - **Binary & Loader Hardening:** Verified PE flags — Control Flow Guard (`GUARD_CF`), ASLR (`HIGH_ENTROPY_VA`, `DYNAMICBASE`), DEP (`NXCOMPAT`), `DependentLoadFlags=0x0800` (`.cargo/config.toml`), and `SetDllDirectoryW("")`.
  - **Address-Bar Shield Pill & Popup (`lumen://security`):** Live green/amber/red status badge showing TLS 1.2/1.3, Site Isolation, blocked tracker counts, per-site Shield toggle, query-tracking stripper toggle, and one-click cookie/cache clearing.
  - **Pure-Rust Network, Archive, HTML & Download Shield:** IEEE **CRC-32** verification + Unix symlink/local-header mismatch rejection on CRX/ZIP/XPI extraction, atomic JSON/storage writes with nesting-depth cap (`MAX_DEPTH=64`), RFC 3492 Punycode **homograph phishing guard**, OAuth-safe **query-tracking parameter stripper** (`utm_*`, `fbclid`, `gclid`, `msclkid`, etc.), TLS 1.2/1.3 enforcement, per-hop SSRF/downgrade redirect validation (including IPv6/obfuscated IPs & CRLF header checks), zero-alloc HTML sanitization (including `/onclick` & unclosed comment defenses), sensitive WebView2 permission denials, and Mark-of-the-Web (`:Zone.Identifier`) tagging on saved/downloaded files. Zero telemetry.
- **Built-In Bug Report & Anti-Spam Ticket (`lumen://ticket`)**
  - Native feedback form with honeypot, dwell/keystroke checks, math challenge, cooldown, entropy/link filtering, local ticket storage, clipboard copy, and optional `mailto:` handoff.

---

## Keyboard Shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+Shift+P` / `Ctrl+Space` | Open Command Palette |
| `Ctrl+L` / `Ctrl+K` / Click Address Bar | Focus and select entire URL bar |
| `Ctrl+T` / `Ctrl+Shift+N` / `Ctrl+W` / `Ctrl+Shift+T` | New tab / New Private tab / Close tab (pinned protected) / Reopen closed tab |
| `Ctrl+M` | Mute / unmute active tab |
| `Ctrl+Shift+D` | Add current page to Reading List |
| `Ctrl+S` | Save current page HTML (with Mark-of-the-Web) |
| `Ctrl+R` / `Ctrl+Shift+R` / `F5` | Reload / hard reload active tab |
| `Ctrl+Shift+E` | Toggle active tab between Pro and Lite engine |
| `Ctrl+F` | Find in page |
| `Ctrl+H` / `Ctrl+B` / `Ctrl+J` | History / Bookmarks / Downloads |
| `Ctrl+Shift+I` / `F12` | Open Developer Tools |
| `Ctrl+A` / `Ctrl+C` / `Ctrl+X` | Select all / Copy / Cut |

---

## Architecture (`src/`)

- `.cargo/config.toml` — Windows MSVC exploit mitigation flags (CFG, ASLR, DEP, `DEPENDENTLOADFLAG:0x800`).
- `src/main.rs` — Entry point, Win32 hardening, `T=0` WebView2 env + OS DNS pre-warm, startup trim, lazy history/warmup loading, `LUMEN_PRO_EXTRA_TABS`, and message loop.
- `src/app/` — State (`state.rs`), navigation/actions/shortcuts (`nav.rs`), and Win32 message/input dispatch (`events.rs`, including `LUMEN_OFFSCREEN=1` & `LUMEN_QUIET=1`, pressure-gated memory management, and lazy standby hook).
- `src/ui/` — Title bar/toolbar/shield pill (`chrome.rs`), floating Command Palette/Shield popup/toast (`popups.rs`), New Tab & Lite document view (`page.rs`), onboarding & bug-ticket UI (`wizard.rs`), anti-aliased GDI+ helpers (`gfx.rs`), spring animations (`anim.rs`), vector icons (`icons.rs`), hit-testing & fuzzy palette (`hit.rs`), and dirty-rect buffered painting (`mod.rs`).
- `src/html/` — Zero-copy stack-tagged HTML parser (`mod.rs`) and CSS/entity helpers (`css.rs`).
- `src/webview/` — Hybrid WebView2 COM host with `hybrid_fast` / `--in-process-gpu`, zero-buffer CDP `Network.setBlockedURLs`, navigate-first boot, `GetProcessExtendedInfos` cache, opt-in standby controller, phase profiling & per-site shield bypass (`mod.rs`), origin-locked extension popup/options UI (`ext_ui.rs`), and lazy extension sync (`ext_sync.rs`).
- `src/net.rs`, `src/cache.rs`, `src/image.rs`, `src/favicon.rs`, `src/search.rs` — WinHTTP networking with strict SSRF/header validation, byte-capped LRU cache, bounded WIC image decode, RAM-cached favicons, and DuckDuckGo Lite parser.
- `src/memopt.rs`, `src/adblock.rs`, `src/security.rs`, `src/ticket.rs` — Role-aware working-set trimming, EcoQoS, targeted CDP/filter adblock patterns with per-site bypass, HTML sanitizer/homograph guard/tracking stripper, and anti-spam bug tickets.
- `src/extstore.rs`, `src/extbridge.rs`, `src/import.rs`, `src/internal.rs`, `src/store.rs`, `src/json.rs`, `src/theme.rs`, `src/clipboard.rs` — CRC-32-verified store installer, MV3 bridge (`v5`), safe Chrome/Edge importer, `lumen://` pages (`security`, `reading`, `settings`, `bookmarks`, etc.), atomic flat-file storage (`%APPDATA%\lumen`), depth-capped JSON parser, 5-accent themes, and safe Win32 clipboard helpers.

---

## Building on Windows

### Prerequisites
- Windows 10 or Windows 11 (x64)
- [Rust](https://www.rust-lang.org/tools/install) (edition 2024 toolchain, MSVC target)
- Microsoft Edge WebView2 Runtime (preinstalled on Windows 11 and most Windows 10 systems)

### Build, Test & Run
```powershell
cargo test
cargo build --release
.\target\release\lumen.exe
```

User data (settings, bookmarks, reading list, history, downloads, and extensions) is stored locally under `%APPDATA%\lumen`.

---

## License

Released under the [MIT License](LICENSE).
