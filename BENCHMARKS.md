# Performance & Resource Benchmarks

Reproducible 3-trial head-to-head comparison between **Lumen** (post-swarm release build, **Pro default + strict Site Isolation** and exploit mitigations), **Microsoft Edge**, and **Google Chrome** on Windows 11, plus a **Before vs After** snapshot of the optimization pass.

Run the head-to-head suite yourself (runs offscreen / headless by default so it does not steal focus or cover your desktop):
```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\bench_compare.ps1 -Trials 3
```
*(Pass `-Visible` to run with normal visible windows.)*

---

## Test Environment

- **OS:** Microsoft Windows 11 Home
- **CPU:** 11th Gen Intel(R) Core(TM) i5-11400H @ 2.70 GHz
- **RAM:** 15.8 GB
- **Binary / App Footprint:**
  - **Lumen (`target\release\lumen.exe`):** **`1.00 MB`** (`1,050,112` bytes; x64 Windows GUI, reuses system WebView2 Runtime for Pro tabs)
    - Verified PE exploit mitigations: `DLLCHARS=0xC160` (`HIGH_ENTROPY_VA`, `DYNAMICBASE`, `NXCOMPAT`, `GUARD_CF`), `DependentLoadFlags=0x0800`, `GuardFlags=0x00017500`
  - **Google Chrome (`v159.0.8154.113`):** `523.4 MB`
  - **Microsoft Edge (`v159.0.4402.78`):** `1160.1 MB`

---

## Methodology

Every trial runs in a fresh, isolated temporary profile (`--user-data-dir` for Edge/Chrome; isolated `APPDATA` with `LUMEN_SKIP_ONBOARD=1` for Lumen) and reports **medians (min–max)** across the full spawned process tree (`Win32_Process` parent–child recursion):

1. **Track A — Resource Usage & Cold Window Launch (`N = 3`, no DevTools overhead):**
   - Lumen runs with `LUMEN_OFFSCREEN=1` (`-32000,-32000`, `SW_SHOWNOACTIVATE`) so the window stays un-minimized at full size with zero focus stealing. Edge/Chrome launch with `--window-position=-32000,-32000 --window-size=1280,800` and `SW_SHOWNOACTIVATE`.
   - Measures cold window visibility latency (`Launch`), mid-run **Peak Working Set** (`max(mid, end)`), **Settled Working Set**, **Private Bytes**, **Process Count**, cumulative **CPU Time**, and **Profile Disk Written** on:
     - `about:blank` (5 s settle)
     - `https://en.wikipedia.org/wiki/Rust_(programming_language)` (7 s settle)
     - `https://www.youtube.com/` (10 s settle)
2. **Track B — End-to-End Cold Page Load Timing (`N = 3`):**
   - **Edge & Chrome:** `--headless=new --window-size=1280,800` via Chromium DevTools Protocol (`--remote-debugging-port`), reading W3C Navigation Timing (`domContentLoadedEventEnd`, `loadEventEnd`) once `document.readyState === 'complete' && loadEventEnd > 0` (15 s timeout).
   - **Lumen:** `LUMEN_OFFSCREEN=1` + `LUMEN_METRICS_FILE` (`LUMEN_AUTO_EXIT_SECS=14`), stopping when `navs >= 1 && !loading` (WebView2 `NavigationCompleted` in Pro mode; fetch/parse completion in Lite mode; 12 s timeout).

---

## 1. Post-Swarm Head-to-Head vs Edge & Chrome (`scripts/bench_compare.ps1 -Trials 3`)

### Track A — Memory, CPU, Startup & Profile Disk (Median of 3 Trials, Offscreen)

#### New Tab / Idle (`about:blank`, 5 s)

| Browser | Window Launch | Peak / Settled WS | Private Bytes | Processes | CPU Time | Profile Disk |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Lumen (Lite New Tab)** | **58.2 ms** (`48.3–70.4`) | **8.9 MB** (`8.8–8.9`) | **15.2 MB** | **1** | **0.55 s** | **0.02 MB** |
| Google Chrome | 529.9 ms (`9.1×` slower) | 701.3 MB (`-98.7%`) | 290.8 MB (`-94.8%`) | 16 | 6.94 s (`-92.1%`) | 15.36 MB (`-99.9%`) |
| Microsoft Edge | 595.1 ms (`10.2×` slower) | 925.6 MB (`-99.0%`) | 439.8 MB (`-96.5%`) | 18 | 11.64 s (`-95.3%`) | 22.40 MB (`-99.9%`) |

#### Reading Page — Wikipedia (`Rust_(programming_language)`, 7 s, Pro default + Site Isolation)

| Browser | Window Launch | Peak WS → Settled WS | Private Bytes | Processes | CPU Time | Profile Disk |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Lumen (Pro + SI)** | **57.0 ms** (`51.4–59.1`) | **229.0 MB → 36.6 MB** (`36.5–47.2`) | **252.7 MB** | **7** | **5.72 s** | **7.52 MB** |
| Google Chrome | 516.5 ms (`9.1×` slower) | 772.9 MB (`-95.3%` settled) | 381.8 MB (`-33.8%`) | 13 | 9.81 s (`-41.7%`) | 23.53 MB (`-68.0%`) |
| Microsoft Edge | 593.5 ms (`10.4×` slower) | 990.1 MB (`-96.3%` settled) | 490.2 MB (`-48.4%`) | 17 | 15.67 s (`-63.5%`) | 30.46 MB (`-75.3%`) |

#### Heavy SPA — YouTube (`https://www.youtube.com/`, 10 s, Pro default + Site Isolation)

| Browser | Window Launch | Peak WS → Settled WS | Private Bytes | Processes | CPU Time | Profile Disk |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Lumen (Pro + SI)** | **58.1 ms** (`53.6–62.2`) | **543.3 MB → 42.3 MB** (`26.3–70.8`) | **454.2 MB** | **9** | **13.00 s** | **10.31 MB** |
| Google Chrome | 557.1 ms (`9.6×` slower) | 1065.1 MB (`-96.0%` settled) | 583.2 MB (`-22.1%`) | 16 | 16.20 s (`-19.8%`) | 29.06 MB (`-64.5%`) |
| Microsoft Edge | 596.4 ms (`10.3×` slower) | 1352.6 MB (`-96.9%` settled) | 782.9 MB (`-42.0%`) | 20 | 27.81 s (`-53.3%`) | 58.63 MB (`-82.4%`) |

### Track B — Cold Page Load Speed (Headless / Offscreen, Median of 3 Trials)

| Target Page | Browser / Mode | Page Ready (`Nav/Load`) | Wall-Clock Cold Load (`min–max`) | Completed (`OK/N`) |
| --- | --- | ---: | ---: | ---: |
| **`https://example.com/`** | Google Chrome | **291 ms** (`DCL 290`) | **694.7 ms** (`694.7–715.2`) | `3/3` |
| | **Lumen (Pro + SI)** | 579 ms | 772.0 ms (`741.2–818.7`) | `3/3` |
| | Microsoft Edge | 471 ms (`DCL 469`) | 911.9 ms (`885.0–977.1`) | `3/3` |
| **Wikipedia (Rust)** | **Lumen (Pro + SI)** | 1104 ms | **1293.5 ms** (`1214.3–1516.3`) | `3/3` |
| | Google Chrome | **1072 ms** (`DCL 887`) | 1649.5 ms (`1605.1–8778.6`) | `3/3` |
| | Microsoft Edge | 1739 ms (`DCL 942`) | 2129.4 ms (`1509.6–3928.3`) | `3/3` |
| **YouTube Home** | **Lumen (Pro + SI)** | 2089 ms | **2282.9 ms** (`2216.3–9609.9`) | `3/3` |
| | Google Chrome | 2549 ms (`DCL 1192`) | 3053.5 ms (`2490.2–7323.8`) | `3/3` |
| | Microsoft Edge | **2017.5 ms** (`DCL 437`) | 4799.4 ms (`4627.7–4971.1`) | `2/3` *(T=3 timed out at 15 s)* |

*(Standalone snapshot reference — optional **Lite** mode on `Wikipedia (Rust)`, `N=3`: `344 ms` nav, `466.4 ms` wall (`463.5–470.4 ms`), `3/3`.)*

---

## 2. Before vs After Optimization Snapshot (Lumen Only)

Measured with the same snapshot harness on the pre-swarm binary (`908,288` B, visible default prior to quiet/offscreen directive) vs the post-swarm release binary (`1,050,112` B, `LUMEN_OFFSCREEN=1`):

| Case | Metric | Before | After (`N=3`) | Delta |
| --- | --- | ---: | ---: | ---: |
| **`about:blank` (Lite, 5 s)** | Launch | 87.5 ms (`N=3`) | **54.8 ms** (`49.1–62.2`) | **`-37.4%` (`1.60×` faster)** |
| | Peak / Settled WS | 32.9 MB (`N=3`) | **8.9 MB** (`8.8–8.9` cmp / `8.9–8.9` snap) | **`-72.9%` (`3.70×` lower)** |
| | Private Bytes | 15.4 MB (`N=3`) | **15.2 MB** | `-1.3%` |
| | CPU Time | 0.89 s (`N=3`) | **0.53 s** | **`-40.4%`** |
| | Profile Disk | 0.00 MB (`N=3`) | 0.02 MB | `+0.02 MB` |
| **`Wikipedia` (Pro + SI, 7 s)** | Launch | 128.7 ms (`N=3`) | **51.5 ms** (`50.2–53.0`) | **`-60.0%` (`2.50×` faster)** |
| | Peak → Settled WS | 232.4 → 47.1 MB (`N=3`) | 229.2 → 47.6 MB (`36.8–47.7`) | Peak `-1.4%`, Settled `+1.1%` |
| | Private Bytes | 255.6 MB (`N=3`) | 254.1 MB | `-0.6%` |
| | CPU Time | 7.12 s (`N=3`) | **5.62 s** | **`-21.1%`** |
| | Profile Disk | 14.21 MB (`N=3`) | **7.52 MB** | **`-47.1%`** |
| **`Wikipedia` (Lite, 7 s)** | Launch | 89.5 ms (`N=1`) | **63.2 ms** (`58.1–83.8`) | `-29.4%` |
| | Peak / Settled WS | 41.1 MB (`N=1`) | **9.1 MB** (`9.0–9.1`) | **`-77.9%` (`4.52×` lower)** |
| | Private Bytes | 22.6 MB (`N=1`) | 22.9 MB | `+1.3%` |
| | CPU Time | 0.95 s (`N=1`) | **0.64 s** | **`-32.6%`** |
| **`YouTube` (Pro + SI, 10 s)** | All metrics | *Halted before run (no `LUMEN_OFFSCREEN`)* | Launch `58.2 ms`, Peak `529.9` → Settled `43.4 MB`, Priv `454.9 MB`, `9` procs, CPU `12.47 s`, Disk `10.32 MB` | *Not directly diffed* |
| **Release Binary** | File size | `908,288` B (`0.866 MB`) | `1,050,112` B (`1.001 MB`) | `+138.5 KB` (`+15.6%`) |

*(Note: Pre-swarm `youtube_pro`, `wikipedia_lite T=2..3`, and Track B baseline runs were stopped immediately so no visible windows or focus steals occurred on the user desktop; they are intentionally omitted from the Before column rather than mixed with prior runs.)*

---

## Honest Tradeoffs & Notes

- **Working Set vs Private Bytes:** `trim_startup_working_set()` trims cold pages out of physical RAM (`about:blank` WS `32.9 → 8.9 MB`, `Wikipedia Lite` `41.1 → 9.1 MB`), while committed virtual memory (**Private Bytes**) stays nearly unchanged (`15.2 MB` / `22.9 MB`). Both numbers are reported side by side.
- **Pro + Strict Site Isolation Floor:** On heavy web apps, embedded WebView2 + `--site-per-process` + `StrictOriginIsolation` sets a hard memory floor (`Wikipedia` `252.7 MB` private / `7` processes; `YouTube` `454.2 MB` private / `9` processes). Switching any tab to **Lite** mode drops single-tab reading to `9.1 MB` WS / `22.9 MB` private (`1` process) with zero WebView2 disk cache.
- **Cold Load Outliers & Methodological Difference:** Lumen's Pro timer stops at WebView2's `NavigationCompleted` (`loading = false`), whereas Edge/Chrome CDP waits for `readyState === 'complete' && loadEventEnd > 0`. On tiny static `example.com`, Chrome headless loaded faster (`694.7 ms` vs `772.0 ms`, `Nav 291` vs `579 ms`). YouTube Track B had one Lumen outlier (`T=2`: `9609.9 ms`, vs `2216.3 ms` and `2282.9 ms`) and one Edge timeout (`T=3`: `>15 s`), reflecting live network variance.
- **Binary Size Increase:** Adding pure-Rust CRC-32 ZIP verification, RFC 3492 Punycode homograph guard, tracking-parameter stripping, Command Palette, Security Shield popup, Reading List, Session Restore, and Bookmark HTML export added `+138.5 KB` (`0.866 → 1.001 MB`) while keeping all PE mitigations enabled.
- **Test Hygiene:** Every script run finished with **`STRAY_PROCS=0`** (zero leftover `lumen.exe` or newly spawned `msedgewebview2.exe` processes) and unchanged foreground window focus.
