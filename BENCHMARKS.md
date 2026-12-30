# Performance & Resource Benchmarks (Pro-First, Sprint 3.1)

Reproducible 3-trial head-to-head comparison between **Lumen** (**Pro WebView2 default + strict Site Isolation**, `hybrid_fast` with `--in-process-gpu`, zero-buffer CDP `Network.setBlockedURLs`, lazy extensions, Fluent overlay scrollbars, OS DNS pre-warm, PE exploit mitigations), **Microsoft Edge**, and **Google Chrome** on Windows 11.

Run the head-to-head suite yourself (runs offscreen / headless by default so it does not cover your desktop or steal focus):
```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\bench_compare.ps1 -Trials 3
```
*(Pass `-Visible` for visible windows, or `-LumenPreset base` to compare presets.)*

---

## Test Environment

- **OS:** Microsoft Windows 11 Home
- **CPU:** 11th Gen Intel(R) Core(TM) i5-11400H @ 2.70 GHz
- **RAM:** 15.8 GB
- **Standalone Binary / App Footprint:**
  - **Lumen (`target\release\lumen.exe`):** **`1.03 MB`** (`1,075,200` bytes; x64 Windows GUI, reuses system WebView2 Runtime for Pro tabs)
    - Verified PE exploit mitigations: `DLLCHARS=0xC160` (`HIGH_ENTROPY_VA`, `DYNAMICBASE`, `NXCOMPAT`, `GUARD_CF`), `DependentLoadFlags=0x0800`, `GuardFlags=0x00017500`
  - **Google Chrome (`v159.0.8154.113`):** `523.4 MB`
  - **Microsoft Edge (`v159.0.4402.78`):** `1160.1 MB`

---

## Methodology

Every trial uses a fresh, isolated temporary profile (`--user-data-dir` for Edge/Chrome; isolated `APPDATA` with `LUMEN_SKIP_ONBOARD=1` for Lumen) and reports **medians (min–max)** across the full spawned process tree (`Win32_Process` parent–child recursion):

1. **Track A — Resource Usage & Cold Window Launch (`N = 3`, offscreen, no DevTools overhead):**
   - Lumen runs with `LUMEN_OFFSCREEN=1` (`-32000,-32000`, `SW_SHOWNOACTIVATE`); Edge/Chrome launch with `--window-position=-32000,-32000 --window-size=1280,800` and `SW_SHOWNOACTIVATE`.
   - Measures cold window visibility (`Launch`), **Peak Working Set** (`max(mid, end)`), **Settled Working Set**, **Private Bytes** (true committed RAM), **Process Count**, cumulative **CPU Time**, and **Profile Disk Written** across `example.com` (5 s), `Wikipedia` (7 s), `YouTube` (10 s), and **3-Tab Multi-Tab** (`Wikipedia` active + `example.com` + `YouTube` bg, 14 s).
2. **Track B — Cold Page Load Timing (`N = 3`, offscreen / headless):**
   - **Edge & Chrome:** `--headless=new --window-size=1280,800` via CDP (`--remote-debugging-port`), reading W3C Navigation Timing (`domContentLoadedEventEnd`, `loadEventEnd`) once `document.readyState === 'complete' && loadEventEnd > 0` (15 s timeout).
   - **Lumen (Pro):** `LUMEN_OFFSCREEN=1` + `LUMEN_METRICS_FILE` (`LUMEN_AUTO_EXIT_SECS=14`), stopping on `navs >= 1 && !loading` (WebView2 `NavigationCompleted`) and recording phase timings (`wv2_env_ready_ms`, `wv2_ctrl_ready_ms`, `wv2_nav_start_ms`, `wv2_nav_done_ms`, `wv2_ext_enabled`).

---

## 1. Headline Pro Comparison vs Edge & Chrome (`N = 3`, Sprint 3.1 Final)

### Track A — Single-Tab & 3-Tab Multi-Tab Resources (`FG_UNCHANGED=True`, `STRAY_PROCS=0`)

#### Static Page — `https://example.com/` (Pro + SI, 5 s)

| Browser | Window Launch | Peak / Settled WS | Private Bytes | Processes | CPU Time | Profile Disk |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Lumen (Pro + SI)** | **84.9 ms** (`70.1–112.3`) | **338.3 MB** (`338.0–341.5`) | **133.8 MB** | **6** | **2.36 s** | **5.73 MB** |
| Google Chrome | 501.7 ms (`5.9×` slower) | 712.1 MB (`-52.5%`) | 288.4 MB (`-53.6%`) | 16 | 6.19 s (`-61.9%`) | 15.22 MB (`-62.4%`) |
| Microsoft Edge | 550.9 ms (`6.5×` slower) | 946.7 MB (`-64.3%`) | 429.4 MB (`-68.8%`) | 19 | 10.41 s (`-77.3%`) | 22.36 MB (`-74.4%`) |

#### Reading Page — Wikipedia (`Rust_(programming_language)`, Pro + SI, 7 s)

| Browser | Window Launch | Peak / Settled WS | Private Bytes | Processes | CPU Time | Profile Disk |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Lumen (Pro + SI)** | **89.8 ms** (`83.3–92.4`) | **435.4 / 425.2 MB** (`424.7–427.0`) | **204.6 MB** | **6** | **4.19 s** | **10.18 MB** |
| Google Chrome | 492.5 ms (`5.5×` slower) | 775.0 MB (`-45.1%`) | 383.0 MB (`-46.6%`) | 13 | 9.67 s (`-56.7%`) | 23.53 MB (`-56.7%`) |
| Microsoft Edge | 538.3 ms (`6.0×` slower) | 999.0 MB (`-57.4%`) | 480.6 MB (`-57.4%`) | 18 | 14.56 s (`-71.2%`) | 30.49 MB (`-66.6%`) |

#### Heavy SPA — YouTube (`https://www.youtube.com/`, Pro + SI, 10 s)

| Browser | Window Launch | Peak / Settled WS | Private Bytes | Processes | CPU Time | Profile Disk |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Lumen (Pro + SI)** | **74.6 ms** (`69.5–75.0`) | **765.1 / 730.9 MB** (`725.0–733.0`) | **436.9 MB** | **8** | **9.59 s** | **16.42 MB** |
| Google Chrome | 502.1 ms (`6.7×` slower) | 1037.9 MB (`-29.6%`) | 557.1 MB (`-21.6%`) | 16 | 15.88 s (`-39.6%`) | 29.06 MB (`-43.5%`) |
| Microsoft Edge | 547.1 ms (`7.3×` slower) | 1365.4 MB (`-46.5%`) | 808.6 MB (`-46.0%`) | 20 | 27.28 s (`-64.8%`) | 58.66 MB (`-72.0%`) |

#### 3-Tab Multi-Tab (`Wikipedia` active + `example.com` + `YouTube` bg, 14 s)

| Browser | Window Launch | Peak / Settled WS | Private Bytes | Processes | CPU Time | Profile Disk |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Lumen (Pro + SI)** | **91.7 ms** (`87.7–95.8`) | **872.1 / 826.7 MB** (`820.8–829.1`) | **457.9 MB** | **10** | **11.23 s** | **16.36 MB** |
| Google Chrome | 528.3 ms (`5.8×` slower) | 1239.2 / 1203.3 MB (`-31.3%`) | 636.2 MB (`-28.0%`) | 18 | 21.23 s (`-47.1%`) | 33.85 MB (`-51.7%`) |
| Microsoft Edge | 587.6 ms (`6.4×` slower) | 1420.1 MB (`-41.8%`) | 767.6 MB (`-40.3%`) | 22 | 26.22 s (`-57.2%`) | 59.10 MB (`-72.3%`) |

### Track B — Cold Page Load Speed & Lumen Phase Breakdown (`N = 3`)

| Target Page | Browser | `DCL` / `Nav` | Cold `WALL` (`min–max`) | Completed (`OK/N`) |
| --- | --- | ---: | ---: | ---: |
| **`https://example.com/`** | Google Chrome | **266 ms** (`DCL 265`) | **635.3 ms** (`608.1–700.7`) | `3/3` |
| | **Lumen (Pro + SI)** | 549 ms *(ENV `70`, CTRL `424`, NS `426`, ND `591`)* | 681.9 ms (`651.1–781.4`) | `3/3` |
| | Microsoft Edge | 463 ms (`DCL 462`) | 821.1 ms (`819.1–904.8`) | `3/3` |
| **Wikipedia (Rust)** | **Lumen (Pro + SI)** | **990 ms** *(ENV `66`, CTRL `429`, NS `431`, ND `1031`)* | **1148.5 ms** (`1083.1–1290.2`) | `3/3` |
| | Google Chrome | 1017 ms (`DCL 821`) | 1447.6 ms (`1411.6–2304.1`) | `3/3` |
| | Microsoft Edge | 1135 ms (`DCL 1069`) | 1534.0 ms (`1480.9–11849.4`) | `3/3` |
| **YouTube Home** | **Lumen (Pro + SI)** | **1904 ms** *(ENV `67`, CTRL `405`, NS `407`, ND `1945`)* | **2013.6 ms** (`2003.8–2202.8`) | `3/3` |
| | Microsoft Edge | 1979 ms (`DCL 431`) | 4324.7 ms (`4237.0–12677.7`) | `3/3` |
| | Google Chrome | 8750.5 ms (`DCL 7586`) | 9199.4 ms (`9140.3–9258.5`) | `2/3` *(T=2 timed out at 15 s)* |

*(Across all 9 Track B Lumen trials, `wv2_ext_enabled = False` on clean profiles without installed extensions.)*

---

## 2. Evolution Across Optimization Sprints (Lumen Pro Only, `N = 3`)

| Case | Metric | Sprint 2 (`1.01 MB`, agg. WS trim) | Sprint 3 (`ENV` wakeup bug + eager standby) | Sprint 3.1 Final (`1.03 MB`, zero-buf CDP + relaxed trim) |
| --- | --- | ---: | ---: | ---: |
| `example_pro` | `WALL` / `CPU` / `PRIV` / `WS` / `PR` | `691 ms` / `2.64 s` / `131.7` / `32.8` / `6` | `1175 ms` / `2.66 s` / `152.4` / `63.4` / `7` | **`682 ms`** / **`2.36 s`** / `133.8` / `338.3` / `6` |
| `wikipedia_pro` | `WALL` / `CPU` / `PRIV` / `WS` / `PR` | `1133 ms` / `4.66 s` / `204.8` / `46.4` / `6` | `1569 ms` / `4.83 s` / `228.6` / `58.6` / `7` | `1149 ms` / **`4.19 s`** / **`204.6`** / `425.2` / `6` |
| `youtube_pro` | `WALL` / `CPU` / `PRIV` / `WS` / `PR` | `2087 ms` / `11.11 s` / `414.5` / `38.6` / `8` | `2874 ms` / `13.14 s` / `456.5` / `72.2` / `9` | **`2014 ms`** / **`9.59 s`** / `436.9` / `730.9` / `8` |
| `multitab_3` | `CPU` / `PRIV` / `WS` / `PR` | `11.98 s` / `413.7` / `109.5` / `10` | `13.28 s` / `465.1` / `89.2` / `10` | **`11.23 s`** / `457.9` / `826.7` / `10` |

### Sprint 3.1 Supplemental A/B Data (`s31_ab_matrix.json`, `N = 3`)

- **Warm Repeat Loads (reused disk cache, `64 / 32 MB` + shader disk cache enabled):**
  - `example_warm`: `WALL 816.3 ms`, `ENV 61`, `CTRL 398`, `NAV_DONE 528`, `PRIV 130.6 MB`, `CPU 2.06 s`, `DISK 5.87 MB`.
  - `wiki_warm`: **`WALL 1042.9 ms`**, `ENV 58`, `CTRL 399`, `NAV_DONE 964`, `PRIV 197.4 MB`, **`CPU 3.83 s`**, `DISK 11.00 MB`.
  - `youtube_warm`: **`WALL 1951.8 ms`**, `ENV 63`, `CTRL 395`, `NAV_DONE 1836`, `PRIV 452.0 MB`, **`CPU 9.94 s`**, `DISK 23.43 MB`.
- **Legacy Filter Loop (245 COM IPCs) vs Zero-Buffer CDP `Network.setBlockedURLs` (2 IPCs):**
  - `wiki_cold`: `legacy` `CTRL 439.5, ND 1047, PRIV 203.6, CPU 4.28 s` (`N=2` completed, `T=3` stalled) vs `cdp` `CTRL 427, ND 1108, PRIV 207.6, CPU 4.67 s` (`3/3`).
  - `youtube_cold`: `legacy` `CTRL 437, ND 2055, PRIV 430.8, CPU 10.73 s` (`3/3`) vs `cdp` `CTRL 447, ND 2322, PRIV 438.4, CPU 11.67 s` (`3/3`). *(Live reused-profile 3-tab diagnostic verified CDP blocking fires on YouTube: `adblock_hits: 2`, `nav_done_ms: 862 ms`.)*

---

## Optional Footnote — Lite Mode & Idle New Tab

- **Idle New Tab (`about:blank`, `N = 3`, Sprint 3.1 run above):** Launch **`65.6 ms`** (`50.4–66.0`), Peak/Settled WS **`8.9 MB`** (`8.8–8.9`, vs Chrome `678.8 MB` / Edge `924.0 MB`), Private **`14.9 MB`**, **`1`** process, CPU **`0.52 s`**, Disk **`0.02 MB`**.
- **Optional Lite reading (`Wikipedia (Rust)`, prior `1,050,112` B build snapshot, `N = 3`):** `9.1 MB` WS, `22.9 MB` Private, `1` process, `466.4 ms` cold wall (`344 ms` nav), `0.02 MB` disk. *(Toggled per tab via `Ctrl+Shift+E` or in `lumen://settings`.)*

---

## Honest Tradeoffs & Known Observations

- **Working Set vs CPU Tradeoff (`rt_trim` change):** Sprint 3.1 stopped aggressively calling `SetProcessWorkingSetSizeEx(-1,-1)` + `HeapProfiler.collectGarbage` during active browsing (`rt_trims = 0` unless real OS pressure `<1024 MB / >=80%` or idle `>=10 s && ws > 300 MB`). That eliminated page re-fault sawtooths and slashed Pro CPU **`-6%` to `-14%` vs Sprint 2** (now **`-40%` to `-62%` below Chrome** and **`-57%` to `-77%` below Edge**), while letting active **Working Set** sit higher (`338–827 MB` vs Sprint 2's trimmed `33–110 MB` — still **`-30%` to `-53%` lower than Chrome** and **`-42%` to `-64%` lower than Edge**). **Private Bytes** (true committed memory) stayed flat at `134 / 205 / 437 / 458 MB`.
- **Intermittent Cold Fresh-Profile Stall in `s31_ab_matrix.json`:** `3/27` cold fresh-profile runs inside `s31_ab_matrix.json` (`multitab_3 T=2, T=3` and `legacy wiki_cold T=3`) did not reach `navs>=1 && !loading` within `15 s` (`DISK=5.78 MB`, `PR=6`, `CPU=4.8–5.6 s`). Re-running `multitab_3` in a reused-profile diagnostic passed `3/3` (`nav_done_ms: 862–1965 ms`), and the entire `s31_compare_final.json` suite (`15/15` Track A + `9/9` Track B) passed **`24/24`** with zero stalls — documented here transparently for follow-up investigation.
- **`--in-process-gpu` Crash-Isolation Tradeoff:** Merging the GPU process into the WebView2 browser process removes 1 OS process and saves `~34–49 MB` Private and `136–179 MB` PeakWS (verified by `@mem-profiler`), with crisp offscreen rendering verified on `Wikipedia` and `YouTube`. Tradeoff: a severe GPU/video driver crash affects the WebView2 browser subprocess rather than restarting only the GPU process (`lumen.exe` host isolation, `--site-per-process`, `StrictOriginIsolation`, and `ProcessFailed` recovery remain intact).
- **Disk Cache & Cold Static Load:** Raising disk/media caches from `16/8 MB` to `64/32 MB` + re-enabling the GPU shader disk cache increased initial profile disk footprint by `~2.7 MB` (`example`/`Wikipedia`/`YouTube` cold vs Sprint 2, still `44–74%` smaller than Chrome/Edge) while speeding warm repeat loads (`wiki_warm 1043 ms / 3.83 s CPU`, `youtube_warm 1952 ms / 9.94 s CPU`). On tiny static `example.com`, Chrome headless loaded faster (`635.3 ms` vs `681.9 ms`).
- **Timing Methodology & Standby Controller:** Lumen Pro stops at WebView2's `NavigationCompleted` (`loading = false`), whereas Edge/Chrome CDP waits for `document.readyState === 'complete' && loadEventEnd > 0`. The warm standby hidden controller is **opt-in** (`LUMEN_STANDBY_CONTROLLER=1` or `+` New Tab hover) because spawning it unconditionally after Tab 1 added `+20..66 MB` Private and `+1` process in Sprint 3.
- **Desktop Hygiene:** All Sprint 3.1 captures and `s31_compare_final.json` finished with **`STRAY_PROCS=0`**, **`TEMP_DIRS_LEFT=0`**, and **`FG_UNCHANGED=True`**.
