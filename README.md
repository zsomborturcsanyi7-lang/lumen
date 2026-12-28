# Lumen

A lightweight, high-DPI Windows web browser written in Rust with a hybrid **Lite + Pro** rendering engine, real-time memory compression, and built-in Chrome & Firefox extension support.

---

## Key Features

- **Pro-First Hybrid Engine (`Pro` default / optional `Lite`)**
  - **Pro engine (default for websites):** Embedded Windows WebView2 runtime with **strict Site Isolation** (`--site-per-process` + `StrictOriginIsolation`) balanced by disabled spare renderers/BFCache, bounded disk/media/image caches, and aggressive idle tab sleeping (`10 s` suspend, `60 s` discard) for full compatibility across YouTube, Spotify/DRM media, Twitch, Google sign-in, GitHub, and DevTools (`F12`).
  - **Lite engine (instant New Tab & optional mode):** Pure Win32 GDI + WinHTTP renderer powering instant New Tab (`about:blank` with auto-focused blinking search cursor), built-in `lumen://` pages, and an optional low-RAM fallback toggled per tab in the address bar or in `lumen://settings` (`Full Pro`, `Smart Hybrid`, `Lite Mode`).
- **First-Run Setup & 5 Accent Themes**
  - Guided 3-step onboarding (`lumen://welcome`) lets you pick **Dark Obsidian** or **Frosted Light** plus one of **5 accent colors** (*Sapphire*, *Emerald*, *Violet*, *Coral*, *Graphite*), choose your default search engine, and optionally import data from Chrome or Edge.
- **Low-Memory Design & OOM Fault-Tolerance**
  - Working-set trimming (`SetProcessWorkingSetSizeEx`), background tab suspension / sleeping, CDP cache/GC purges on background tabs, and adaptive Windows EcoQoS (`SetProcessInformation`) for background WebView2 processes.
  - Dynamic V8 heap & renderer scaling based on physical system RAM (`GlobalMemoryStatusEx`) plus automatic `ProcessFailed` Out-of-Memory recovery with crash-loop protection.
  - Real-time process tree memory readout directly in the top bar (one-click trim pill).
  - See [BENCHMARKS.md](BENCHMARKS.md) for head-to-head measurements against Google Chrome and Microsoft Edge (`32.8 MB` New Tab WS, `41.0–77.4 MB` settled Pro+SI WS vs `842–1496 MB`, `87–97 ms` cold window launch, and `828–1489 ms` cold page loads).
- **Extensions (Chrome MV2/MV3 & Firefox Add-ons)**
  - One-click download & install from the Chrome Web Store and Firefox Add-ons (AMO), or load unpacked extensions from disk.
  - Built-in toolbar Extensions popup that opens an extension's native popup UI (`default_popup`) or options page in a dedicated host window.
  - Bundled optional **LumenBooster** MV3 starter extension (`action:install_sample_ext`).
- **One-Click Browser Import**
  - Import bookmarks, browsing history, extensions, and Google account hints from Chrome or Edge without third-party dependencies.
- **Modern Frameless High-DPI UI & 60 FPS Motion**
  - Custom frameless title bar with integrated window controls, GDI+ anti-aliased vector icons and custom glass emblem (`assets/lumen_emblem.png`), spring-physics tab/scroll/popup transitions, dark/light accent palettes, omnibox autocomplete, customizable default search engine (DuckDuckGo Lite, Google, Bing, DuckDuckGo, Brave Search, Startpage, Yahoo, Wikipedia), speed dial, bookmark overflow menu, and context-aware right-click menus.
- **Built-In Bug Report & Anti-Spam Ticket (`lumen://ticket`)**
  - Native feedback form with multi-layer bot and spam checks (honeypot trap, minimum dwell/keystroke verification, math challenge, 45 s cooldown, link/entropy/keyword filtering, duplicate detection), local ticket storage, clipboard report copy, and optional mail-client handoff (`mailto:`).
- **Privacy & Security First**
  - **PE & Loader Hardening:** Control Flow Guard (CFG), ASLR (`HIGHENTROPYVA`), DEP (`NXCOMPAT`), `/DEPENDENTLOADFLAG:0x800` (`.cargo/config.toml`), and working-directory DLL search removal (`SetDllDirectoryW("")`).
  - **Strict Site Isolation (Balanced RAM):** `--site-per-process` and `StrictOriginIsolation` paired with zero spare standby renderers, no BFCache DOM retention, capped caches, and cryptojacking/tracker blocking.
  - **Pure-Rust Network, HTML, Extension & Download Shield:** TLS 1.2/1.3 enforcement, per-hop SSRF/downgrade redirect validation (including obfuscated decimal/hex/octal IPs and BiDi spoofing chars), `Secure`/`__Host-`/`__Secure-` and public-suffix cookie isolation, origin-locked `WebMessage` extension hooks, sensitive WebView2 permission denials (clipboard-read, fonts, file R/W, sensors, MIDI, auto multi-download, window management), full `on*=`/`<style>`/`<base>`/`javascript:` HTML sanitization, ZIP-bomb & Windows reserved device name rejection, and Windows Mark-of-the-Web (`:Zone.Identifier`) tagging on downloads. Zero telemetry, zero analytics.

---

## Keyboard Shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+L` / `F6` / Click Address Bar | Focus and select entire URL bar |
| `Ctrl+Enter` | Autocomplete `.com` in URL bar and navigate |
| `Ctrl+Backspace` / `Ctrl+Delete` | Delete previous / next word or URL segment |
| `Ctrl+Left` / `Ctrl+Right` | Jump by word or URL segment in URL bar |
| `Ctrl+T` / `Ctrl+W` / `Ctrl+Shift+T` | New tab / Close tab / Reopen closed tab |
| `F5` | Reload current tab |
| `Ctrl++` / `Ctrl+-` | Zoom in / Zoom out |
| `Ctrl+F` | Find in page |
| `Ctrl+H` / `Ctrl+B` / `Ctrl+J` | History / Bookmarks / Downloads |
| `F12` | Open Developer Tools (auto-switches HTTP(S) tabs to Pro mode) |

---

## Architecture (`src/`)

- `.cargo/config.toml` — Windows MSVC exploit mitigation flags (CFG, ASLR, DEP, safe DLL dependency loading).
- `src/main.rs` — Application entry point, Win32 hardening, window initialization, first-run detection, and message loop.
- `src/app/` — State management (`state.rs`), navigation/actions/shortcuts (`nav.rs`), and Win32 input/event dispatch (`events.rs`).
- `src/ui/` — Custom title bar and toolbar (`chrome.rs`), floating overlays (`popups.rs`), page/New Tab rendering (`page.rs`), onboarding & bug-ticket UI (`wizard.rs`), GDI+ anti-aliased graphics (`gfx.rs`), spring/easing animation engine (`anim.rs`), vector icons (`icons.rs`), hit-testing (`hit.rs`), and buffered painting (`mod.rs`).
- `src/html/` — HTML tokenizer/DOM parser (`mod.rs`) and CSS color/entity helpers (`css.rs`).
- `src/webview/` — Hybrid WebView2 COM host (`mod.rs`), extension popup/options window (`ext_ui.rs`), and extension state synchronization (`ext_sync.rs`).
- `src/net.rs`, `src/cache.rs`, `src/image.rs`, `src/favicon.rs`, `src/search.rs` — WinHTTP networking, LZ-style page/image cache, WIC bitmap decoding, favicons, and DuckDuckGo Lite search parser.
- `src/memopt.rs`, `src/adblock.rs`, `src/security.rs`, `src/ticket.rs` — Working-set compression, EcoQoS, host/request ad-blocker, HTML/URL sanitization, and anti-spam bug-report handler.
- `src/extstore.rs`, `src/extbridge.rs`, `src/import.rs`, `src/internal.rs`, `src/store.rs`, `src/json.rs`, `src/theme.rs`, `src/clipboard.rs` — Store installer, MV3 extension bridge, Chrome/Edge importer, `lumen://` built-in pages, persistent JSON storage (`%APPDATA%\lumen`), 5-accent dark/light themes, and clipboard helpers.
- `assets/lumen_emblem.png` — High-DPI circular glass emblem embedded into the title bar, New Tab page, and onboarding flow.

---

## Building on Windows

### Prerequisites
- Windows 10 or Windows 11 (x64)
- [Rust](https://www.rust-lang.org/tools/install) (edition 2024 toolchain, MSVC target)
- Microsoft Edge WebView2 Runtime (preinstalled on Windows 11 and most Windows 10 systems; only needed when using **Pro** mode)

### Build & Run
```powershell
cargo test
cargo build --release
.\target\release\lumen.exe
```

User data (settings, bookmarks, history, downloaded extensions, and cache) is stored locally under `%APPDATA%\lumen`.

---

## License

Released under the [MIT License](LICENSE).
