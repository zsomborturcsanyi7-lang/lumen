# Performance, Memory & Security Benchmarks (Pro-First, Sprint 4)

Reproducible 3-trial head-to-head comparison between **Lumen** (**Pro WebView2 default + strict Site Isolation**, `hybrid_fast` with `--in-process-gpu` default / 1-click **Hardened OOP GPU** toggle, zero-buffer CDP `Network.setBlockedURLs`, OS DNS pre-warm, tiered `MemoryPriority` + `IGNORE_TIMER_RESOLUTION`, Job Object soft-limit guard, chrome-strip `Backbuffer`, full dangerous-site guards, Private Mode, PE exploit mitigations), **Microsoft Edge**, and **Google Chrome** on Windows 11.

Run the head-to-head suite yourself (offscreen / headless by default so it does not cover your desktop or steal focus):
```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\bench_compare.ps1 -Trials 3
```
*(Pass `-Visible` for visible windows, or `-LumenPreset base` to compare OOP GPU vs In-Proc GPU.)*

---

## Test Environment

- **OS:** Microsoft Windows 11 Home
- **CPU:** 11th Gen Intel(R) Core(TM) i5-11400H @ 2.70 GHz
- **RAM:** 15.8 GB
- **Standalone Binary / App Footprint:**
  - **Lumen (`target\release\lumen.exe`):** **`1.13 MB`** (`1,189,888` bytes; x64 Windows GUI, reuses system WebView2 Runtime for Pro tabs)
    - Verified PE exploit mitigations: `DLLCHARS=0xC160` (`HIGH_ENTROPY_VA`, `DYNAMICBASE`, `NXCOMPAT`, `GUARD_CF`), `DependentLoadFlags=0x0800`, `GuardFlags=0x00017500`
  - **Google Chrome (`v159.0.8154.113`):** `523.4 MB`
  - **Microsoft Edge (`v159.0.4402.78`):** `1160.1 MB`

---

## Methodology

Every trial uses a fresh, isolated temporary profile (`--user-data-dir` for Edge/Chrome; isolated `APPDATA` with `LUMEN_SKIP_ONBOARD=1` for Lumen) and reports **medians (min–max)** across the full spawned process tree (`Win32_Process` parent–child recursion):

- **`PrivWS` (Task Manager "Memory" column):** Private Working Set (`Win32_PerfRawData_PerfProc_Process.WorkingSetPrivate`; in-app pill uses 1-syscall `NtQueryInformationProcess(ProcessVmCounters)` `VM_COUNTERS_EX2.PrivateWorkingSetSize`).
- **`TotWS` / `SharedWS` / `PeakWS`:** Total Working Set (`WorkingSetSize`), shared OS/DLL pages (`TotWS - PrivWS`), and peak sampled `TotWS`.
- **`PrivBytes`:** True committed private virtual memory (`PrivateMemorySize64`).
- **Track A (Resources & Launch, `N = 3`, offscreen):** `LUMEN_OFFSCREEN=1` / `--window-position=-32000,-32000` with `SW_SHOWNOACTIVATE`.
- **Track B (Cold Page Load, `N = 3`, offscreen / headless):** Edge/Chrome `--headless=new` via CDP W3C Navigation Timing (`readyState === 'complete' && loadEventEnd > 0`, 15 s timeout); Lumen Pro via `LUMEN_METRICS_FILE` (`NavigationCompleted`).

---

## 1. Headline Pro Comparison vs Edge & Chrome (`N = 3`, Sprint 4 Final)

### Track A — Single-Tab, 3-Tab Multi-Tab & Idle New Tab (`STRAY_PROCS=0`)

#### Static Page — `https://example.com/` (Pro + SI, 5 s)

| Browser | Window Launch | TaskMgr `PrivWS` | `TotWS` (`SharedWS`) | `PrivBytes` | Procs | CPU | Disk |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **Lumen (Pro + SI)** | **94.0 ms** | **75.5 MB** | **333.2 MB** (`257.8`) | **127.7 MB** | **6** | **2.41 s** | **5.73 MB** |
| Google Chrome | 580.3 ms (`6.2×` slower) | 190.4 MB (`-60.3%`) | 678.8 MB (`489.0`, `-50.9%`) | 267.0 MB (`-52.2%`) | 15 | 8.16 s (`-70.5%`) | 15.54 MB (`-63.1%`) |
| Microsoft Edge | 642.1 ms (`6.8×` slower) | 285.0 MB (`-73.5%`) | 950.6 MB (`659.0`, `-64.9%`) | 441.7 MB (`-71.1%`) | 18 | 12.83 s (`-81.2%`) | 29.31 MB (`-80.5%`) |

#### Reading Page — Wikipedia (`Rust_(programming_language)`, Pro + SI, 7 s)

| Browser | Window Launch | TaskMgr `PrivWS` | `TotWS` (`SharedWS`) | `PrivBytes` | Procs | CPU | Disk |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **Lumen (Pro + SI)** | **94.6 ms** | **146.3 MB** | **419.8 MB** (`273.5`) | **201.3 MB** | **6** | **4.28 s** | **10.17 MB** |
| Google Chrome | 531.2 ms (`5.6×` slower) | 265.4 MB (`-44.9%`) | 772.4 MB (`506.9`, `-45.6%`) | 378.8 MB (`-46.9%`) | 13 | 10.11 s (`-57.7%`) | 23.53 MB (`-56.8%`) |
| Microsoft Edge | 617.6 ms (`6.5×` slower) | 335.4 MB (`-56.4%`) | 1003.5 MB (`667.9`, `-58.2%`) | 494.4 MB (`-59.3%`) | 18 | 17.31 s (`-75.3%`) | 30.61 MB (`-66.8%`) |

#### Heavy SPA — YouTube (`https://www.youtube.com/`, Pro + SI, 10 s)

| Browser | Window Launch | TaskMgr `PrivWS` | `TotWS` (`SharedWS`) | `PrivBytes` | Procs | CPU | Disk |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **Lumen (Pro + SI)** | **85.0 ms** | **329.2 MB** | **659.5 MB** (`330.2`) | **427.8 MB** | **8** | **11.86 s** | **16.42 MB** |
| Google Chrome | 554.2 ms (`6.5×` slower) | 425.1 MB (`-22.6%`) | 1060.1 MB (`635.8`, `-37.8%`) | 581.0 MB (`-26.4%`) | 16 | 17.19 s (`-31.0%`) | 29.05 MB (`-43.5%`) |
| Microsoft Edge | 588.8 ms (`6.9×` slower) | 553.9 MB (`-40.6%`) | 1338.7 MB (`784.9`, `-50.7%`) | 775.9 MB (`-44.9%`) | 20 | 28.25 s (`-58.0%`) | 58.09 MB (`-71.7%`) |

#### 3-Tab Multi-Tab (`Wikipedia` active + `example.com` + `YouTube` bg, 14 s)

| Browser | Window Launch | TaskMgr `PrivWS` | `TotWS` (`SharedWS`) | `PrivBytes` | Procs | CPU | Disk |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **Lumen (Pro + SI)** | **97.8 ms** | **347.8 MB** | **818.3 MB** (`473.3`) | **453.7 MB** | **10** | **12.52 s** | **16.35 MB** |
| Google Chrome | 563.8 ms (`5.8×` slower) | 464.2 MB (`-25.1%`) | 1202.7 MB (`738.1`, `-32.0%`) | 635.9 MB (`-28.7%`) | 18 | 23.52 s (`-46.8%`) | 33.86 MB (`-51.7%`) |
| Microsoft Edge | 643.5 ms (`6.6×` slower) | 538.9 MB (`-35.5%`) | 1415.6 MB (`875.0`, `-42.2%`) | 759.9 MB (`-40.3%`) | 22 | 28.42 s (`-55.9%`) | 58.02 MB (`-71.8%`) |

#### Idle New Tab (`about:blank`, 5 s)

| Browser | Window Launch | TaskMgr `PrivWS` | `TotWS` (`SharedWS`) | `PrivBytes` | Procs | CPU | Disk |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **Lumen (Lite New Tab)** | **61.3 ms** | **11.6 MB** | **29.1 MB** (`17.5`) | **14.4 MB** | **1** | **0.52 s** | **0.02 MB** |
| Google Chrome | 523.8 ms (`8.5×` slower) | 188.3 MB (`-93.8%`) | 688.8 MB (`500.5`, `-95.8%`) | 266.2 MB (`-94.6%`) | 15 | 7.81 s (`-93.3%`) | 15.54 MB (`-99.9%`) |
| Microsoft Edge | 556.4 ms (`9.1×` slower) | 289.2 MB (`-96.0%`) | 944.6 MB (`661.3`, `-96.9%`) | 439.6 MB (`-96.7%`) | 19 | 12.77 s (`-95.9%`) | 26.07 MB (`-99.9%`) |

### Track B — Cold Page Load Speed (`N = 3`)

| Target Page | Browser | `DCL` / `Nav` | Cold `WALL` (`min–max`) | Completed (`OK/N`) |
| --- | --- | ---: | ---: | ---: |
| **`https://example.com/`** | Google Chrome | **292 / 294 ms** | **716.8 ms** (`679.1–769.6`) | `3/3` |
| | **Lumen (Pro + SI)** | 568 ms *(ENV `75`, CTRL `447`, NS `449`, ND `610`)* | 728.1 ms (`709.1–775.7`) | `3/3` |
| | Microsoft Edge | 448 / 449 ms | 903.2 ms (`828.4–914.4`) | `3/3` |
| **Wikipedia (Rust)** | **Lumen (Pro + SI)** | **1085 ms** *(ENV `77`, CTRL `476`, NS `481`, ND `1130`)* | **1225.1 ms** (`1176.4–1477.6`) | `3/3` |
| | Google Chrome | 941 / 1063 ms | 1739.8 ms (`1559.6–1799.9`) | `3/3` |
| | Microsoft Edge | 1224 / 1307 ms | 1832.0 ms (`1733.4–1968.0`) | `3/3` |
| **YouTube Home** | **Lumen (Pro + SI)** | **1984 ms** *(ENV `75`, CTRL `451`, NS `454`, ND `2003`)* | **2116.7 ms** (`2084.9–10578.2`) | `3/3` |
| | Microsoft Edge | 546.5 / 1878.5 ms | 5600.5 ms (`5000.4–6200.6`) | `2/3` *(T=3 timeout 15 s)* |
| | Google Chrome | 9641.5 / 10975.5 ms | 11483.3 ms (`9699.1–13267.5`) | `2/3` *(T=1 timeout 15 s)* |

*(All 9 Track B Lumen trials recorded `wv2_ext_enabled = False` on clean profiles without installed extensions.)*

---

## 2. Sprint 4 Stability Stress, 10-Site Smoke & Warm Repeat (`s4_wave35_suite.json`)

- **20× Fresh-Profile Stability Stress:** **`20/20` passed (`0` stalls!)** — `10/10` `wiki_fresh` (`1129.0–1660.3 ms`, `185.9–191.3 MB PrivBytes`, `6` procs) and `10/10` `multitab3_fresh` (`1069.3–1455.3 ms`, `227.3–246.6 MB PrivBytes`, `7` procs).
- **10-Site Real-World Compatibility Smoke (`10/10` OK, valid titles, `FG_UNCHANGED=True`, `STRAY_PROCS=0`):**

| Site | `WallMs` | `PrivWS` | `PrivBytes` | `TotWS` | Procs | CPU |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `https://example.com/` | 715.8 ms | 76.1 MB | 125.9 MB | 327.8 MB | 6 | 2.52 s |
| `https://en.wikipedia.org/wiki/Rust_(programming_language)` | 1144.5 ms | 135.6 MB | 187.7 MB | 413.3 MB | 6 | 2.94 s |
| `https://developer.mozilla.org/en-US/` | 960.0 ms | 100.9 MB | 158.0 MB | 400.1 MB | 6 | 3.28 s |
| `https://duckduckgo.com/` | 972.8 ms | 124.9 MB | 177.5 MB | 417.3 MB | 6 | 3.80 s |
| `https://news.ycombinator.com/` | 1499.0 ms | 76.5 MB | 127.3 MB | 332.7 MB | 6 | 2.33 s |
| `https://github.com/` | 1584.8 ms | 268.0 MB | 326.0 MB | 618.0 MB | 6 | 6.83 s |
| `https://www.twitch.tv/` | 2105.0 ms | 292.3 MB | 424.8 MB | 590.9 MB | 6 | 9.70 s |
| `https://www.youtube.com/` | 2185.2 ms | 277.8 MB | 371.4 MB | 614.6 MB | 7 | 8.06 s |
| `https://www.bbc.com/` | 2760.6 ms | 202.2 MB | 264.5 MB | 564.0 MB | 7 | 6.22 s |
| `https://open.spotify.com/` | 3030.3 ms | 345.2 MB | 421.5 MB | 743.9 MB | 7 | 11.08 s |

- **Warm Repeat Loads (`N = 3`, Sprint 4 `64/32 MB` disk + shader cache):**
  - `example.com`: `620.0–789.1 ms`, `71.9–74.8 MB PrivWS`, `122.3–124.7 MB PrivBytes`, `1.86–2.47 s` CPU.
  - `Wikipedia`: `1182.6–1253.2 ms`, `138.4–140.7 MB PrivWS`, `189.6–191.7 MB PrivBytes`, `2.84–2.95 s` CPU.
  - `YouTube`: `2031.6–2109.7 ms`, `269.4–293.3 MB PrivWS`, `354.5–392.6 MB PrivBytes`, `7.05–7.45 s` CPU *(down from `427.8 MB PrivBytes` / `11.86 s` CPU cold!)*.

---

## 3. Measured `60 MB` Reality Check & Engine Tradeoffs (`@mem-profiler` + `@ram-os-lab`)

- **Why Pro (WebView2) cannot stay `<= 60 MB` on modern websites:** On Windows, the **non-renderer** WebView2 core alone (`browser + GPU/ANGLE + Network + Storage + crashpad + lumen.exe`) commits **`110.0 MB PrivBytes` / `68.0 MB PrivWS`** before any page script or video buffer loads (`example.com` adds `21 MB` renderer → `127.7 MB PrivBytes`; `YouTube` adds `~241 MB` renderer → `427.8 MB PrivBytes`). Only the optional **Lite engine** (`11.6 MB PrivWS / 14.4 MB PrivBytes` idle; `< 40 MB` static pages) stays under `60 MB`.
- **Hard `60 MB` `SetProcessWorkingSetSizeEx` cap (tested & rejected):** Forcing a hard `60 MB` WS cap on active YouTube triggered **`+28,857` page faults**, **`+52%` CPU (`10.34 → 15.70 s`)**, **`+821 ms` nav (`2023 → 2844 ms`)**, and saved **`0 MB` `PrivBytes` (`431.2 MB`)**.
- **OOP GPU Sandbox vs `--in-process-gpu` (exact measured cost):**
  - Default (`gpu_sandbox_oop = false`, `--in-process-gpu`): saves **`36.4–46.0 MB PrivBytes`**, **`29.3–39.7 MB PrivWS`**, **`1` OS process**, **`0.04–0.66 s` CPU**, and **`68–197 MB PeakWS`** on YT/3-tab.
  - Tradeoff: runs GPU/ANGLE/shader/video decoding inside the unsandboxed WebView2 browser broker process (`lumen.exe` host and Site Isolation stay isolated). Users can switch to **Hardened Sandbox (OOP GPU)** in 1 click inside `lumen://security` or `lumen://settings` (which also improves `CTRL` latency by **`-46..-82 ms`**).
- **Sprint 3.1 → Sprint 4 `PrivBytes` improvement (chrome-strip `Backbuffer`, `-5.28 MB`):** `example.com` `133.8 → 127.7 MB`, `Wikipedia` `204.6 → 201.3 MB`, `YouTube` `436.9 → 427.8 MB`, `3-tab` `457.9 → 453.7 MB`, `about:blank` `14.9 → 14.4 MB`.
- **Honest residual security/roadmap notes (`@redteam` `#100`):** `net.rs` `getaddrinfo` narrows DNS-rebinding SSRF (residual WinHTTP TTL=0 TOCTOU); `extstore.rs` enforces strict HTTPS store/CDN allowlists + post-redirect check + Zip-Slip/CRC-32/symlink checks without CRX3 protobuf signature verification; `threat_db.bin` is offline opt-in only (zero automatic telemetry).
- **Sprint 4 Verification:** `80/80` unit tests passed (`0.46 s`, `0` test warnings; `5` minor release-only `dead_code`/`unused_import` warnings), `PRIVACY_HITS=0`, `STRAY_PROCS=0`, `FG_UNCHANGED=True` on `s4_wave35_suite.json` and offscreen captures.
