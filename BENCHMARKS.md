# Performance & Resource Benchmarks (Pro-First)

Reproducible 3-trial head-to-head comparison between **Lumen** (**Pro WebView2 default + strict Site Isolation**, `hybrid_fast` with `--in-process-gpu`, targeted adblock filters, lazy extension boot, PE exploit mitigations), **Microsoft Edge**, and **Google Chrome** on Windows 11.

Run the head-to-head suite yourself (runs offscreen / headless by default so it does not cover your desktop):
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
  - **Lumen (`target\release\lumen.exe`):** **`1.01 MB`** (`1,059,328` bytes; x64 Windows GUI, reuses system WebView2 Runtime for Pro tabs)
    - Verified PE exploit mitigations: `DLLCHARS=0xC160` (`HIGH_ENTROPY_VA`, `DYNAMICBASE`, `NXCOMPAT`, `GUARD_CF`), `DependentLoadFlags=0x0800`, `GuardFlags=0x00017500`
  - **Google Chrome (`v159.0.8154.113`):** `523.4 MB`
  - **Microsoft Edge (`v159.0.4402.78`):** `1160.1 MB`

---

## Methodology

Every trial uses a fresh, isolated temporary profile (`--user-data-dir` for Edge/Chrome; isolated `APPDATA` with `LUMEN_SKIP_ONBOARD=1` for Lumen) and reports **medians (min–max)** across the full spawned process tree (`Win32_Process` parent–child recursion):

1. **Track A — Resource Usage & Cold Window Launch (`N = 3`, offscreen, no DevTools overhead):**
   - Lumen runs with `LUMEN_OFFSCREEN=1` (`-32000,-32000`, `SW_SHOWNOACTIVATE`); Edge/Chrome launch with `--window-position=-32000,-32000 --window-size=1280,800` and `SW_SHOWNOACTIVATE`.
   - Measures cold window visibility (`Launch`), mid-run **Peak Working Set** (`max(mid, end)`), **Settled Working Set**, **Private Bytes**, **Process Count**, cumulative **CPU Time**, and **Profile Disk Written** across:
     - `https://example.com/` (5 s settle)
     - `https://en.wikipedia.org/wiki/Rust_(programming_language)` (7 s settle)
     - `https://www.youtube.com/` (10 s settle)
     - **3-Tab Multi-Tab (`multitab_3`):** `Wikipedia` active + `example.com` + `YouTube` in background (14 s settle, past Lumen's `5 s` background suspend window)
2. **Track B — Cold Page Load Timing (`N = 3`, offscreen / headless):**
   - **Edge & Chrome:** `--headless=new --window-size=1280,800` via CDP (`--remote-debugging-port`), reading W3C Navigation Timing (`domContentLoadedEventEnd`, `loadEventEnd`) when `document.readyState === 'complete' && loadEventEnd > 0` (15 s timeout).
   - **Lumen (Pro):** `LUMEN_OFFSCREEN=1` + `LUMEN_METRICS_FILE` (`LUMEN_AUTO_EXIT_SECS=14`), stopping on `navs >= 1 && !loading` (WebView2 `NavigationCompleted`) and recording phase timings (`wv2_env_ready_ms`, `wv2_ctrl_ready_ms`, `wv2_nav_start_ms`, `wv2_nav_done_ms`, `wv2_ext_enabled`).

---

## 1. Headline Pro Comparison vs Edge & Chrome (`N = 3`, Default `hybrid_fast`)

### Track A — Single-Tab & 3-Tab Multi-Tab Resources

#### Static Page — `https://example.com/` (Pro + SI, 5 s)

| Browser | Window Launch | Peak → Settled WS | Private Bytes | Processes | CPU Time | Profile Disk |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Lumen (Pro + SI)** | **67.3 ms** (`63.2–96.3`) | **62.5 → 32.8 MB** (`30.9–77.4`) | **131.7 MB** | **6** | **2.64 s** | **3.08 MB** |
| Google Chrome | 568.7 ms (`8.5×` slower) | 719.4 MB (`-95.4%`, `21.9×`) | 294.6 MB (`-55.3%`) | 16 | 7.72 s (`-65.8%`) | 19.38 MB (`-84.1%`) |
| Microsoft Edge | 640.0 ms (`9.5×` slower) | 950.9 MB (`-96.6%`, `29.0×`) | 442.5 MB (`-70.2%`) | 19 | 12.94 s (`-79.6%`) | 23.05 MB (`-86.6%`) |

#### Reading Page — Wikipedia (`Rust_(programming_language)`, Pro + SI, 7 s)

| Browser | Window Launch | Peak → Settled WS | Private Bytes | Processes | CPU Time | Profile Disk |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Lumen (Pro + SI)** | **58.4 ms** (`55.3–82.9`) | **224.3 → 46.4 MB** (`30.5–46.8`) | **204.8 MB** | **6** | **4.66 s** | **7.51 MB** |
| Google Chrome | 531.6 ms (`9.1×` slower) | 774.1 MB (`-94.0%`, `16.7×`) | 382.3 MB (`-46.4%`) | 13 | 10.36 s (`-55.0%`) | 23.53 MB (`-68.1%`) |
| Microsoft Edge | 610.9 ms (`10.5×` slower) | 997.3 MB (`-95.3%`, `21.5×`) | 489.1 MB (`-58.1%`) | 18 | 16.06 s (`-71.0%`) | 30.56 MB (`-75.4%`) |

#### Heavy SPA — YouTube (`https://www.youtube.com/`, Pro + SI, 10 s)

| Browser | Window Launch | Peak → Settled WS | Private Bytes | Processes | CPU Time | Profile Disk |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Lumen (Pro + SI)** | **61.9 ms** (`53.8–65.0`) | **525.7 → 38.6 MB** (`30.9–65.0`) | **414.5 MB** | **8** | **11.11 s** | **13.73 MB** |
| Google Chrome | 537.9 ms (`8.7×` slower) | 1044.8 MB (`-96.3%`, `27.1×`) | 563.6 MB (`-26.5%`) | 16 | 17.08 s (`-35.0%`) | 29.06 MB (`-52.8%`) |
| Microsoft Edge | 593.8 ms (`9.6×` slower) | 1354.0 MB (`-97.1%`, `35.1×`) | 790.5 MB (`-47.6%`) | 20 | 28.78 s (`-61.4%`) | 58.67 MB (`-76.6%`) |

#### 3-Tab Multi-Tab (`Wikipedia` active + `example.com` + `YouTube` bg, 14 s)

| Browser | Window Launch | Peak → Settled WS | Private Bytes | Processes | CPU Time | Profile Disk |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Lumen (Pro + SI)** | **59.4 ms** (`52.3–88.2`) | **307.3 → 109.5 MB** (`38.0–126.7`) | **413.7 MB** | **10** | **11.98 s** | **13.69 MB** |
| Google Chrome | 634.0 ms (`10.7×` slower) | 1204.9 MB (`-90.9%`, `11.0×`) | 637.0 MB (`-35.1%`) | 18 | 22.59 s (`-47.0%`) | 33.82 MB (`-59.5%`) |
| Microsoft Edge | 685.4 ms (`11.5×` slower) | 1421.1 MB (`-92.3%`, `13.0×`) | 767.0 MB (`-46.1%`) | 22 | 28.14 s (`-57.4%`) | 58.78 MB (`-76.7%`) |

### Track B — Cold Page Load Speed & Lumen Phase Breakdown (`N = 3`)

| Target Page | Browser | `DCL` / `Nav` | Cold `WALL` (`min–max`) | Completed (`OK/N`) |
| --- | --- | ---: | ---: | ---: |
| **`https://example.com/`** | **Lumen (Pro + SI)** | 563 ms *(ENV `49`, CTRL `410`, NS `411`, ND `586`)* | **691.0 ms** (`680.8–775.8`) | `3/3` |
| | Google Chrome | **305 ms** (`DCL 303`) | 780.5 ms (`729.8–811.8`) | `3/3` |
| | Microsoft Edge | 541 ms (`DCL 539`) | 975.6 ms (`896.0–989.8`) | `3/3` |
| **Wikipedia (Rust)** | **Lumen (Pro + SI)** | **1004 ms** *(ENV `47`, CTRL `406`, NS `407`, ND `1032`)* | **1132.5 ms** (`1081.9–1267.4`) | `3/3` |
| | Microsoft Edge | 1142 ms (`DCL 1068`) | 1594.3 ms (`1572.4–1684.1`) | `3/3` |
| | Google Chrome | 2114 ms (`DCL 1022`) | 2695.0 ms (`1480.3–4666.7`) | `3/3` |
| **YouTube Home** | **Lumen (Pro + SI)** | **1965 ms** *(ENV `48`, CTRL `412`, NS `413`, ND `1989`)* | **2087.4 ms** (`2034.0–9270.0`) | `3/3` |
| | Google Chrome | 3436 ms (`DCL 2216`) | 3955.2 ms (`2551.9–9473.8`) | `3/3` |
| | Microsoft Edge | 2359.5 ms (`DCL 457`) | 5367.0 ms (`4674.8–6059.3`) | `2/3` *(T=2 timed out at 15 s)* |

*(Across all 9 Track B Lumen trials, `wv2_ext_enabled = False` on clean profiles without installed extensions.)*

---

## 2. Pro Engine Overhaul: `base` vs Winning `hybrid_fast` (`N = 3`, Same Final Binary)

Apples-to-apples comparison on `1,059,328` B release binary (`LUMEN_OFFSCREEN=1`, `STRAY_PROCS=0`):
- **`base`:** separate GPU process, `--optimize-for-size`, `10 s / 60 s` sleep, default cache caps.
- **`hybrid_fast` (new default):** `--in-process-gpu`, `--renderer-process-limit=2`, `--js-flags="--memory-reducer"`, `16 / 8 MB` disk/media caches, `2` raster threads, `--disable-gpu-shader-disk-cache`, `PartitionAllocEventuallyZeroFreedMemory`, `5 s / 30 s` sleep, targeted adblock globs, navigate-first, lazy extensions.

| Case | `WALL` (ms) | Peak → Settled WS (MB) | Private Bytes (MB) | Procs | CPU (s) | Disk (MB) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `example_cold` | 746.7 → **725.3** (`-2.9%`) | 176.1 → **85.2** (`-51.6%`) | 166.5 → **132.7** (`-20.3%`) | 7 → **6** | 3.20 → **2.58** (`-19.4%`) | 3.08 → 3.08 |
| `example_warm` | **617.8** → 650.2 (`+5.2%`) | 176.6 → **90.3** (`-48.9%`) | 163.2 → **129.5** (`-20.6%`) | 7 → **6** | 2.78 → **2.19** (`-21.2%`) | 3.21 → 3.21 |
| `wiki_cold` | **1176.2** → 1190.8 (`+1.2%`) | 243.4/39.3 → 227.5/41.2 | 252.6 → **205.1** (`-18.8%`) | 7 → **6** | 5.78 → **4.69** (`-18.9%`) | 7.52 → 7.51 |
| `wiki_warm` | 1190.1 → **1160.4** (`-2.5%`) | 204.3/44.1 → 222.9/41.4 | 242.9 → **197.9** (`-18.5%`) | 7 → **6** | 5.47 → **4.84** (`-11.5%`) | 8.34 → 8.33 |
| `youtube_cold` | **2199.0** → 2340.5 (`+6.4%`) | 519.7/36.5 → 527.1/56.3 | 447.7 → **413.7** (`-7.6%`) | 9 → **8** | 14.42 → **12.45** (`-13.7%`) | **10.24** → 13.73 |
| `multitab_3` | **1204.4** → 1236.7 (`+2.7%`) | 289.5/87.9 → 289.8/**58.6** | 452.9 → **398.8** (`-11.9%`) | 11 → **10** | 15.80 → **14.25** (`-9.8%`) | **10.19** → 13.69 |

### Round 1 Preset Screening Summary (`N = 2`, Historical Selection Data)

Earlier screening across 5 presets (under higher background host load where `ENV` took `463–514 ms` across all presets before Round 2 removed the duplicate post-load trim and restored `prewarm_env()` placement) identified **`inproc_gpu`** as the strongest Private RAM / process / CPU win (`-32..48 MB` Private, `-1` GPU process, `-15..22%` CPU) and **`hybrid_fast`** as the fastest single-tab loader (`example_cold 1186`, `wiki_cold 1655`, `youtube_cold 2711 ms`). Round 2 merged both into the new default `hybrid_fast`, recovering `ENV` to `46–55 ms` and `CTRL` to `401–444 ms`.

---

## Optional Footnote — Lite Mode & Idle New Tab

- **Idle New Tab (`about:blank`, `N = 3`, same final run above):** Launch **`65.5 ms`** (`56.1–86.2`), Peak/Settled WS **`8.9 MB`** (`8.9–8.9`, vs Chrome `700.7 MB` / Edge `924.4 MB`), Private **`15.0 MB`**, **`1`** process, CPU **`0.55 s`**, Disk **`0.02 MB`**.
- **Optional Lite reading (`Wikipedia (Rust)`, prior `1,050,112` B build snapshot, `N = 3`):** `9.1 MB` WS, `22.9 MB` Private, `1` process, `466.4 ms` cold wall (`344 ms` nav), `0.02 MB` disk. *(Toggled per tab via `Ctrl+Shift+E` or in `lumen://settings`.)*

---

## Honest Tradeoffs & Notes

- **`--in-process-gpu` Crash-Isolation Tradeoff:** Merging the GPU process into the WebView2 browser process removes 1 OS process and saves **`33.7–54.1 MB` Private RAM** (`-8%` to `-21%`) and **`10–21%` CPU** with crisp offscreen rendering verified on `Wikipedia` and `YouTube`. Tradeoff: a severe GPU/video driver crash affects the WebView2 browser subprocess rather than restarting only the GPU process (`lumen.exe` host isolation, `--site-per-process`, `StrictOriginIsolation`, and `ProcessFailed` recovery remain intact).
- **WebView2 Floor & Cold Load Latency:** Chromium/WebView2 initializes `ENV` (`46–55 ms`) + `CTRL` (`401–444 ms`) before page navigation completes, setting a hard floor around `~132 MB` (`example.com`), `~205 MB` (`Wikipedia`), and `~414 MB` (`YouTube` / 3-tab) Private Bytes in Pro mode. On `example_warm` (`+5.2%`), `youtube_cold` (`+6.4%`), and `multitab_3` (`+2.7%`), `hybrid_fast` traded a few milliseconds (and `+3.5 MB` cache on YouTube) for `-34..54 MB` Private and `-10..21%` CPU vs `base`.
- **Working Set vs Private Bytes:** Both are reported side by side. `Working Set` drops sharply after post-load working-set trimming (`32.8–46.4 MB` single-tab Pro settled; `8.9 MB` New Tab), while `Private Bytes` reflects true committed virtual memory (`131.7–414.5 MB` Pro; `15.0 MB` New Tab).
- **Timing Methodology & Live Variance:** Lumen Pro stops at WebView2's `NavigationCompleted` (`loading = false`), whereas Chrome/Edge CDP waits for `document.readyState === 'complete' && loadEventEnd > 0`. On YouTube Track B, Lumen had one `T=1` network outlier (`9270 ms` vs `2034` / `2087 ms`), Chrome ranged `2552–9474 ms`, and Edge `T=2` timed out at `15 s` (`2/3`).
- **Desktop Hygiene:** All benchmark runs finished with **`STRAY_PROCS=0`** and **`TEMP_DIRS_LEFT=0`**. Lumen-only runs (`pro_base_vs_final.json`, screenshots) confirmed `FG_UNCHANGED=True`; during the 10-minute 3-browser run (`pro_compare_final.json`), foreground HWND differed at exit (`67700 -> 66498`, either user window switch or Chromium launch behavior — noted honestly).
