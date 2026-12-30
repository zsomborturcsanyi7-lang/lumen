# Lumen

A lightweight, high-DPI Windows web browser written in Rust with a **Pro-first WebView2** rendering engine (strict Site Isolation + in-process GPU tuning), targeted zero-IPC ad/tracker filtering, real-time memory compression, a built-in Security & Privacy Shield, and Chrome & Firefox extension support.

---

## Key Features

- **Pro-First Hybrid Engine (`Pro` default / optional `Lite`)**
  - **Pro engine (default for websites):** Embedded Windows WebView2 runtime tuned with **`hybrid_fast`** (`--site-per-process`, `StrictOriginIsolation`, `--in-process-gpu`, `--renderer-process-limit=2`, `--js-flags="--memory-reducer"`, `16 / 8 MB` disk/media caches, `2` raster threads, `--disable-gpu-shader-disk-cache`, `PartitionAllocEventuallyZeroFreedMemory`, `5 s / 30 s` background tab sleep), **navigate-first** controller boot (DNS/TLS/GET overlaps setup), **targeted `AddWebResourceRequestedFilter` globs** (~95%+ of site requests stay 100% in Chromium C++ with zero COM IPC), and **lazy extension runtime loading** (enabled only when extensions are installed). Full compatibility across YouTube, Spotify/DRM media, Twitch, Google sign-in, CAPTCHA/Turnstile, and DevTools (`F12`).
  - **Lite engine (instant New Tab & optional fallback):** Pure Win32 GDI + WinHTTP renderer powering instant New Tab (`about:blank`, `8.9 MB` WS / `15.0 MB` private), built-in `lumen://` pages, and an optional low-RAM reading fallback toggled per tab (`Ctrl+Shift+E` / URL bar) or in `lumen://settings` (`Full Pro`, `Smart Hybrid`, `Lite Mode`).
- **Command Palette, Productivity & Tab Management**
  - **Command Palette (`Ctrl+Shift+P` / `Ctrl+Space`):** Centered fuzzy-searchable launcher over actions, open tabs, bookmarks, history, and `lumen://` pages.
  - **Pinned Tabs & Tab Audio/Mute:** Right-click to pin/unpin (compact icon-only pills protected from `Ctrl+W`, close-others/close-right, and idle discard); interactive tab mute button (`Ctrl+M` or right-click).
  - **Reading List (`Ctrl+Shift+D`, `lumen://reading`):** Save articles locally and manage them from a dedicated built-in page.
  - **Session Restore, Compact Tab Bar & Bookmark HTML Export:** Optional restart session restore, compact `30px` tab strip, save page HTML (`Ctrl+S` with Mark-of-the-Web), Netscape HTML bookmark export, and smooth toast notifications.
- **First-Run Setup & 5 Accent Themes**
  - Guided 3-step onboarding (`lumen://welcome`) with **Dark Obsidian** and **Frosted Light** modes, **5 accent colors**, search engine selection, and optional Chrome/Edge import.
- **Low-Memory Design & OOM Fault-Tolerance**
  - Post-load adaptive working-set trimming, background tab suspension (`5 s`) and discard (`30 s`), EcoQoS (`SetProcessInformation`), CDP cache/GC purges on background tabs, lazy history caching, `500 ms` idle timer (`1000 ms` minimized), minimized `Backbuffer` freeing, dirty-rect caret repainting, and `ProcessFailed` OOM/browser-exit recovery with crash-loop guard.
  - Verified **Pro + Site Isolation** measurements vs Google Chrome and Microsoft Edge ([BENCHMARKS.md](BENCHMARKS.md)):
    - **`example.com`:** `32.8 MB` settled WS (`131.7 MB` priv, `6` procs) vs Chrome `719.4 / 294.6 MB` (`16` procs) & Edge `950.9 / 442.5 MB` (`19` procs); `691 ms` cold load vs `781 / 976 ms`.
    - **`Wikipedia`:** `46.4 MB` settled WS (`204.8 MB` priv, `6` procs) vs Chrome `774.1 / 382.3 MB` & Edge `997.3 / 489.1 MB`; `1133 ms` cold load vs `2695 / 1594 ms`.
    - **`YouTube`:** `38.6 MB` settled WS (`414.5 MB` priv, `8` procs) vs Chrome `1044.8 / 563.6 MB` & Edge `1354.0 / 790.5 MB`; `2087 ms` cold load vs `3955 / 5367 ms`.
    - **3-Tab Multi-Tab (`Wikipedia + example.com + YouTube`):** `109.5 MB` settled WS (`413.7 MB` priv, `10` procs) vs Chrome `1204.9 / 637.0 MB` & Edge `1421.1 / 767.0 MB`.
    - **Standalone binary:** **`1.01 MB`** (`1,059,328` bytes), `58–67 ms` cold window launch (`8.5–11.5×` faster). *(Optional Lite New Tab: `8.9 MB` WS / `15.0 MB` priv.)*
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
- `src/main.rs` — Entry point, Win32 hardening, startup trim, lazy history/warmup loading, `LUMEN_PRO_EXTRA_TABS`, and message loop.
- `src/app/` — State (`state.rs`), navigation/actions/shortcuts (`nav.rs`), and Win32 message/input dispatch (`events.rs`, including `LUMEN_OFFSCREEN=1` & `LUMEN_QUIET=1`).
- `src/ui/` — Title bar/toolbar/shield pill (`chrome.rs`), floating Command Palette/Shield popup/toast (`popups.rs`), New Tab & Lite document view (`page.rs`), onboarding & bug-ticket UI (`wizard.rs`), anti-aliased GDI+ helpers (`gfx.rs`), spring animations (`anim.rs`), vector icons (`icons.rs`), hit-testing & fuzzy palette (`hit.rs`), and dirty-rect buffered painting (`mod.rs`).
- `src/html/` — Zero-copy stack-tagged HTML parser (`mod.rs`) and CSS/entity helpers (`css.rs`).
- `src/webview/` — Hybrid WebView2 COM host with `hybrid_fast` / `--in-process-gpu`, navigate-first boot, phase profiling, targeted adblock globs & per-site shield bypass (`mod.rs`), origin-locked extension popup/options UI (`ext_ui.rs`), and lazy extension sync (`ext_sync.rs`).
- `src/net.rs`, `src/cache.rs`, `src/image.rs`, `src/favicon.rs`, `src/search.rs` — WinHTTP networking with strict SSRF/header validation, byte-capped LRU cache, bounded WIC image decode, RAM-cached favicons, and DuckDuckGo Lite parser.
- `src/memopt.rs`, `src/adblock.rs`, `src/security.rs`, `src/ticket.rs` — Startup/post-load/adaptive working-set trimming, EcoQoS, targeted tracker/cryptominer filter globs with per-site bypass, HTML sanitizer/homograph guard/tracking stripper, and anti-spam bug tickets.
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
