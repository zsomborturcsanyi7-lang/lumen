# Performance & Resource Benchmarks

Reproducible 3-trial head-to-head comparison between **Lumen** (`v0.1.0`, release build with **Pro default + strict Site Isolation** and exploit mitigations), **Microsoft Edge**, and **Google Chrome** on Windows 11.

Run it yourself with:
```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\bench_compare.ps1 -Trials 3
```

---

## Test Environment

- **OS:** Microsoft Windows 11 Home
- **CPU:** 11th Gen Intel(R) Core(TM) i5-11400H @ 2.70 GHz
- **RAM:** 15.8 GB
- **Standalone Binary / App Footprint:**
  - **Lumen (`lumen.exe`, CFG/ASLR/DEP hardened):** **`0.87 MB`** (`908,288` bytes; reuses system WebView2 Runtime for Pro tabs)
  - **Google Chrome (`v159.0.8154.113`):** `523.4 MB`
  - **Microsoft Edge (`v159.0.4402.78`):** `1160.1 MB`

---

## Methodology

Each benchmark runs in fresh, isolated temporary profiles (`--user-data-dir` for Edge/Chrome; isolated `APPDATA` with `LUMEN_SKIP_ONBOARD=1` for Lumen) and reports **medians (min–max)** across the full spawned process tree (`Win32_Process` parent-child recursion):

1. **Track A — Resource Usage & Cold Window Launch (`N = 3`, vanilla flags, no DevTools overhead):**
   - Measures cold window visibility latency (`Launch`), mid-run **Peak Working Set**, **Settled Working Set**, **Private Bytes**, spawned **Process Count**, cumulative **CPU Time**, and **Profile Disk Written** on:
     - `about:blank` (5 s settle)
     - `https://en.wikipedia.org/wiki/Rust_(programming_language)` (7 s settle)
     - `https://www.youtube.com/` (10 s settle)
2. **Track B — End-to-End Cold Page Load Timing:**
   - **Edge & Chrome:** Measured via Chromium DevTools Protocol (`--remote-debugging-port`) reading W3C Navigation Timing (`domContentLoadedEventEnd`, `loadEventEnd`) and wall-clock time until `document.readyState === 'complete'` (15 s timeout).
   - **Lumen:** Measured from navigation start until Lite fetch/HTML parse completion (`last_fetch_ms`) or Pro `NavigationCompleted` completion (`loading: false`), plus total cold wall-clock time (`LUMEN_METRICS_FILE`).

---

## Results

### 1. Memory, CPU, Startup & Profile Disk (Track A — Median of 3 Trials)

#### New Tab / Idle (`about:blank`, 5 s, auto-focused search bar)

| Browser | Window Launch | Peak / Settled WS | Private Bytes | Processes | CPU Time | Profile Disk |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Lumen (Lite New Tab)** | **87.3 ms** (`76.3–87.9`) | **32.8 MB** (`32.8–32.8`) | **15.3 MB** | **1** | **0.77 s** | **0.00 MB** |
| Google Chrome | 583.4 ms (`6.7×` slower) | 689.6 MB (`-95.2%`) | 321.1 MB | 13 | 8.53 s | 22.04 MB |
| Microsoft Edge | 732.5 ms (`8.4×` slower) | 875.6 MB (`-96.3%`) | 413.9 MB | 17 | 14.89 s | 30.48 MB |

#### Reading Page — Wikipedia (`Rust_(programming_language)`, 7 s, Pro default + Site Isolation)

| Browser | Window Launch | Peak WS → Settled WS | Private Bytes | Processes | CPU Time | Profile Disk |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Lumen (Pro + SI)** | **90.8 ms** (`81.1–114.9`) | **234.6 MB → 41.0 MB** (`36.3–48.1`) | **254.8 MB** | **7** | **6.31 s** | **14.21 MB** |
| Google Chrome | 540.7 ms | 842.4 MB (`-95.1%` settled) | 448.2 MB (`-43.2%`) | 13 | 14.55 s | 23.60 MB |
| Microsoft Edge | 643.1 ms | 1057.8 MB (`-96.1%` settled) | 548.2 MB (`-53.5%`) | 17 | 19.31 s | 31.96 MB |

#### Heavy SPA — YouTube (`https://www.youtube.com/`, 10 s, Pro default + Site Isolation)

| Browser | Window Launch | Peak WS → Settled WS | Private Bytes | Processes | CPU Time | Profile Disk |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Lumen (Pro + SI)** | **97.3 ms** (`82.8–105.3`) | **559.3 MB → 77.4 MB** (`73.6–96.4`) | **480.3 MB** | **9** | **13.88 s** | **18.08 MB** |
| Google Chrome | 522.2 ms | 1176.2 MB (`-93.4%` settled) | 684.3 MB (`-29.8%`) | 16 | 20.95 s | 30.84 MB |
| Microsoft Edge | 588.6 ms | 1496.0 MB (`-94.8%` settled) | 901.6 MB (`-46.7%`) | 21 | 31.36 s | 42.26 MB |

---

### 2. Cold Page Load Speed (Track B)

| Target Page | Browser / Mode | Page Ready (`Nav/Load`) | Wall-Clock Cold Load (`min–max`) | Trials (`N`) |
| --- | --- | ---: | ---: | ---: |
| **`https://example.com/`** | **Lumen (Pro + SI)** | **605 ms** | **827.5 ms** (`783.8–945.2`) | `3` |
| | Google Chrome | 378 ms (`DCL 377`) | 1010.7 ms (`766.0–1158.4`) | `3` |
| | Microsoft Edge | 488 ms (`DCL 486`) | 1095.0 ms (`917.9–1174.9`) | `3` |
| **Wikipedia (Rust)** | **Lumen (Pro + SI)** | **1270 ms** | **1488.7 ms** (`1332.8–3448.3`) | `3` |
| | Microsoft Edge | 1581.5 ms (`DCL 1372.5`) | 2078.6 ms (`1960.4–2196.9`) | `2` |
| | Google Chrome | 4603 ms (`DCL 3035.5`) | 5191.8 ms (`1624.7–8758.8`) | `2` |
| | *Lumen (Optional Lite)* | *309 ms* | *449.8 ms* | *1* |
| **YouTube Home** | **Lumen (Pro + SI)** | **2147 ms** | **2327.7 ms** (`2269.4–2358.8`) | `3` |

*(Note: Track B for Edge/Chrome was interrupted after Wikipedia Trial 2; YouTube Track B for Edge/Chrome is omitted from this table rather than copied from an earlier non-Site-Isolation run.)*

---

## Honest Tradeoffs & Notes

- **Cost of Pro Default + Strict Site Isolation:** Switching external pages to default Pro mode with `--site-per-process` and `StrictOriginIsolation` maximizes website compatibility and cross-origin process isolation, at the cost of higher memory than the optional Lite engine (`Wikipedia` private commit `254.8 MB` vs `~23 MB` in Lite; `YouTube` peak WS `559.3 MB` → settled `77.4 MB`, private `480.3 MB`, `9` processes). Switching any tab to **Lite** mode remains one click away in the address bar or in `lumen://settings`.
- **Methodological difference on Load Timing:** Lumen's Pro timer stops at WebView2's `NavigationCompleted` event (`loading = false`), whereas Chrome/Edge CDP waits for both `document.readyState === 'complete'` and W3C `loadEventEnd > 0`.
