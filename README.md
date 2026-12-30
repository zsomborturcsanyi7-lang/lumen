# Lumen

A lightweight, high-DPI Windows web browser written in Rust with a hybrid **Lite + Pro** rendering engine, real-time memory compression, a built-in Security & Privacy Shield, and Chrome & Firefox extension support.

---

## Key Features

- **Pro-First Hybrid Engine (`Pro` default / optional `Lite`)**
  - **Pro engine (default for websites):** Embedded Windows WebView2 runtime with **strict Site Isolation** (`--site-per-process` + `StrictOriginIsolation`), balanced with `--renderer-process-limit`, zero spare standby renderers, no BFCache DOM retention, GPU/font/V8 memory caps, and configurable background tab sleeping (`Aggressive 6s/45s`, `Balanced 10s/60s`, `Relaxed 30s/120s`) for full compatibility across YouTube, Spotify/DRM media, Twitch, Google sign-in, GitHub, and DevTools (`F12`).
  - **Lite engine (instant New Tab & optional mode):** Pure Win32 GDI + WinHTTP renderer powering instant New Tab (`about:blank` with unobstructed emblem, status chip, and focused search bar), built-in `lumen://` pages, and an optional low-RAM fallback toggled per tab (`Ctrl+Shift+E` / URL bar) or in `lumen://settings` (`Full Pro`, `Smart Hybrid`, `Lite Mode`).
- **Command Palette, Productivity & Tab Management**
  - **Command Palette (`Ctrl+Shift+P` / `Ctrl+Space`):** Centered fuzzy-searchable launcher over actions, open tabs, bookmarks, history, and `lumen://` pages.
  - **Pinned Tabs & Tab Audio/Mute:** Right-click to pin/unpin (pinned tabs render as compact icon-only pills protected from `Ctrl+W`, close-others/close-right, and idle discard); interactive tab mute button (`Ctrl+M` or right-click).
  - **Reading List (`Ctrl+Shift+D`, `lumen://reading`):** Save articles locally and manage them from a dedicated built-in page.
  - **Session Restore, Compact Tab Bar & Bookmark HTML Export:** Optional restart session restore, compact `30px` tab strip, save page HTML (`Ctrl+S` with Mark-of-the-Web), Netscape HTML bookmark export, and smooth toast notifications.
- **First-Run Setup & 5 Accent Themes**
  - Guided 3-step onboarding (`lumen://welcome`) with **Dark Obsidian** and **Frosted Light** modes, **5 accent colors**, search engine selection, and optional Chrome/Edge import.
- **Low-Memory Design & OOM Fault-Tolerance**
  - Post-first-paint working-set trimming (`trim_startup_working_set`), lazy in-memory history caching, `500 ms` idle timer (`1000 ms` minimized), minimized `Backbuffer` freeing, dirty-rect caret repainting, adaptive EcoQoS (`SetProcessInformation`), CDP cache/GC purges on background tabs, dynamic V8 heap scaling, and `ProcessFailed` OOM recovery with crash-loop guard.
  - Verified post-swarm measurements against Google Chrome and Microsoft Edge ([BENCHMARKS.md](BENCHMARKS.md)): **`8.9 MB`** New Tab working set (`15.2 MB` private), **`36.6–42.3 MB`** settled Pro+SI WS on Wikipedia/YouTube (vs `772.9–1065.1 MB` Chrome / `990.1–1352.6 MB` Edge), **`57–58 ms`** cold window launch (`9–10×` faster), and **`1.00 MB`** standalone binary (`1,050,112` bytes).
- **Extensions (Chrome MV2/MV3 & Firefox Add-ons)**
  - One-click download & install from the Chrome Web Store and Firefox Add-ons (AMO), or load unpacked extensions from disk.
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
| `Ctrl+T` / `Ctrl+W` / `Ctrl+Shift+T` | New tab / Close tab (pinned protected) / Reopen closed tab |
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
- `src/main.rs` — Entry point, Win32 hardening, startup trim, lazy history/warmup loading, and message loop.
- `src/app/` — State (`state.rs`), navigation/actions/shortcuts (`nav.rs`), and Win32 message/input dispatch (`events.rs`, including `LUMEN_OFFSCREEN=1` & `LUMEN_QUIET=1`).
- `src/ui/` — Title bar/toolbar/shield pill (`chrome.rs`), floating Command Palette/Shield popup/toast (`popups.rs`), New Tab & Lite document view (`page.rs`), onboarding & bug-ticket UI (`wizard.rs`), anti-aliased GDI+ helpers (`gfx.rs`), spring animations (`anim.rs`), vector icons (`icons.rs`), hit-testing & fuzzy palette (`hit.rs`), and dirty-rect buffered painting (`mod.rs`).
- `src/html/` — Zero-copy stack-tagged HTML parser (`mod.rs`) and CSS/entity helpers (`css.rs`).
- `src/webview/` — Hybrid WebView2 COM host with dynamic adblock & per-site shield bypass (`mod.rs`), origin-locked extension popup/options UI (`ext_ui.rs`), and lazy extension sync (`ext_sync.rs`).
- `src/net.rs`, `src/cache.rs`, `src/image.rs`, `src/favicon.rs`, `src/search.rs` — WinHTTP networking with strict SSRF/header validation, byte-capped LRU cache, bounded WIC image decode, RAM-cached favicons, and DuckDuckGo Lite parser.
- `src/memopt.rs`, `src/adblock.rs`, `src/security.rs`, `src/ticket.rs` — Startup/adaptive working-set trimming, EcoQoS, tracker/cryptominer blocker with per-site bypass, HTML sanitizer/homograph guard/tracking stripper, and anti-spam bug tickets.
- `src/extstore.rs`, `src/extbridge.rs`, `src/import.rs`, `src/internal.rs`, `src/store.rs`, `src/json.rs`, `src/theme.rs`, `src/clipboard.rs` — CRC-32-verified store installer, MV3 bridge (`v5`), safe Chrome/Edge importer, `lumen://` pages (`security`, `reading`, `settings`, `bookmarks`, etc.), atomic flat-file storage (`%APPDATA%\lumen`), depth-capped JSON parser, 5-accent themes, and safe Win32 clipboard helpers.

---

## Building on Windows

### Prerequisites
- Windows 10 or Windows 11 (x64)
- [Rust](https://www.rust-lang.org/tools/install) (edition 2024 toolchain, MSVC target)
- Microsoft Edge WebView2 Runtime (preinstalled on Windows 11 and most Windows 10 systems; only needed for **Pro** mode)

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
