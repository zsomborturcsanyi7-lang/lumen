# Reproducible head-to-head benchmark suite: Lumen vs Microsoft Edge vs Google Chrome
# Runs offscreen / headless so it does not steal focus or cover the user's desktop.
# Usage: powershell -ExecutionPolicy Bypass -File .\scripts\bench_compare.ps1 [-Trials 3] [-OutJson .\bench_results.json]
param(
    [int]$Trials = 3,
    [string]$OutJson = "",
    [string]$LumenPreset = "",
    [switch]$Visible
)

$ErrorActionPreference = 'Stop'
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class WinBenchApi {
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr val);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hWnd, IntPtr hAfter, int X, int Y, int cx, int cy, uint uFlags);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    public static extern bool CreateProcessW(
        string lpApplicationName, string lpCommandLine, IntPtr lpProcessAttributes,
        IntPtr lpThreadAttributes, bool bInheritHandles, uint dwCreationFlags,
        IntPtr lpEnvironment, string lpCurrentDirectory, ref STARTUPINFO lpStartupInfo,
        out PROCESS_INFORMATION lpProcessInformation);
    [DllImport("kernel32.dll")] public static extern bool CloseHandle(IntPtr hObject);
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    public struct STARTUPINFO {
        public int cb; public string lpReserved; public string lpDesktop; public string lpTitle;
        public int dwX; public int dwY; public int dwXSize; public int dwYSize;
        public int dwXCountChars; public int dwYCountChars; public int dwFillAttribute;
        public int dwFlags; public short wShowWindow; public short cbReserved2;
        public IntPtr lpReserved2; public IntPtr hStdInput; public IntPtr hStdOutput; public IntPtr hStdError;
    }
    [StructLayout(LayoutKind.Sequential)]
    public struct PROCESS_INFORMATION {
        public IntPtr hProcess; public IntPtr hThread; public int dwProcessId; public int dwThreadId;
    }
    public static int StartNoActivate(string exe, string args, bool hidden) {
        STARTUPINFO si = new STARTUPINFO();
        si.cb = Marshal.SizeOf(typeof(STARTUPINFO));
        si.dwFlags = 1; // STARTF_USESHOWWINDOW
        si.wShowWindow = hidden ? (short)0 : (short)4; // SW_HIDE or SW_SHOWNOACTIVATE
        PROCESS_INFORMATION pi;
        string cmd = "\"" + exe + "\" " + args;
        if (!CreateProcessW(null, cmd, IntPtr.Zero, IntPtr.Zero, false, 0, IntPtr.Zero, null, ref si, out pi)) {
            throw new InvalidOperationException("CreateProcessW failed: " + Marshal.GetLastWin32Error());
        }
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        return pi.dwProcessId;
    }
}
"@
[void][WinBenchApi]::SetProcessDpiAwarenessContext([IntPtr](-4))

$repoRoot = Split-Path -Parent $PSScriptRoot
$lumenExe = Join-Path $repoRoot 'target\release\lumen.exe'
if (-not (Test-Path $lumenExe)) {
    throw "Missing release binary at $lumenExe. Run 'cargo build --release' first."
}
$edgeExe = @(
    "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe",
    "${env:ProgramFiles}\Microsoft\Edge\Application\msedge.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1
$chromeExe = @(
    "${env:ProgramFiles}\Google\Chrome\Application\chrome.exe",
    "${env:ProgramFiles(x86)}\Google\Chrome\Application\chrome.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1

function Get-InstallSizeMb([string]$exePath) {
    $parent = Split-Path -Parent $exePath
    $ver = (Get-Item $exePath).VersionInfo.ProductVersion
    if (-not [string]::IsNullOrEmpty($ver)) {
        $verDir = Join-Path $parent $ver
        if (Test-Path $verDir) {
            $bytes = (Get-ChildItem -Path $verDir -Recurse -File -ErrorAction SilentlyContinue | Measure-Object -Property Length -Sum).Sum
            return [Math]::Round(($bytes + (Get-Item $exePath).Length) / 1MB, 1)
        }
    }
    return [Math]::Round((Get-Item $exePath).Length / 1MB, 2)
}

function Get-TreeStats([int]$rootPid) {
    $all = Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | Select-Object ProcessId, ParentProcessId, WorkingSetSize
    $privWsMap = @{}
    try {
        $perf = Get-CimInstance Win32_PerfRawData_PerfProc_Process -ErrorAction SilentlyContinue | Select-Object IDProcess, WorkingSetPrivate
        foreach ($pf in $perf) { $privWsMap[[int]$pf.IDProcess] = [double]$pf.WorkingSetPrivate }
    } catch {}
    $byParent = @{}
    $byPid = @{}
    foreach ($pr in $all) {
        $pidVal = [int]$pr.ProcessId
        $byPid[$pidVal] = $pr
        $pp = [int]$pr.ParentProcessId
        if (-not $byParent.ContainsKey($pp)) { $byParent[$pp] = New-Object System.Collections.ArrayList }
        [void]$byParent[$pp].Add($pidVal)
    }
    $visited = New-Object System.Collections.Generic.HashSet[int]
    $q = New-Object System.Collections.Generic.Queue[int]
    if ($byPid.ContainsKey($rootPid)) { [void]$visited.Add($rootPid); $q.Enqueue($rootPid) }
    while ($q.Count -gt 0) {
        $cur = $q.Dequeue()
        if ($byParent.ContainsKey($cur)) {
            foreach ($ch in $byParent[$cur]) {
                if ($visited.Add($ch)) { $q.Enqueue($ch) }
            }
        }
    }
    $ws = 0.0; $privWs = 0.0; $priv = 0.0; $cpu = 0.0
    foreach ($pidVal in $visited) {
        $obj = $byPid[$pidVal]
        $ws += [double]$obj.WorkingSetSize
        if ($privWsMap.ContainsKey($pidVal)) { $privWs += $privWsMap[$pidVal] }
        try {
            $gp = Get-Process -Id $pidVal -ErrorAction Stop
            $priv += [double]$gp.PrivateMemorySize64
            $cpu += $gp.TotalProcessorTime.TotalSeconds
        } catch {}
    }
    $totMb = [Math]::Round($ws / 1MB, 1)
    $pwsMb = [Math]::Round($privWs / 1MB, 1)
    $shMb = [Math]::Round([Math]::Max(0.0, ($ws - $privWs) / 1MB), 1)
    return @{
        Procs    = $visited.Count
        WsMb     = $totMb
        PrivWsMb = $pwsMb
        SharedMb = $shMb
        PrivMb   = [Math]::Round($priv / 1MB, 1)
        CpuSec   = [Math]::Round($cpu, 2)
        Pids     = @($visited)
    }
}

function Kill-Tree([int]$rootPid, [string]$marker) {
    $stats = Get-TreeStats $rootPid
    foreach ($pidVal in $stats.Pids) {
        if ($pidVal -ne $rootPid -and $pidVal -ne $PID) { Stop-Process -Id $pidVal -Force -ErrorAction SilentlyContinue }
    }
    if ($rootPid -ne $PID) { Stop-Process -Id $rootPid -Force -ErrorAction SilentlyContinue }
    if (-not [string]::IsNullOrEmpty($marker)) {
        Get-CimInstance Win32_Process -ErrorAction SilentlyContinue |
            Where-Object {
                $_.ProcessId -ne $PID -and
                ($_.Name -match '^(lumen|msedge|msedgewebview2|chrome)\.exe$') -and
                $_.CommandLine -like "*$marker*"
            } |
            ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    }
}

function Remove-TempDir([string]$path) {
    for ($r = 0; $r -lt 6; $r++) {
        if (-not (Test-Path $path)) { return }
        Remove-Item $path -Recurse -Force -ErrorAction SilentlyContinue
        if (-not (Test-Path $path)) { return }
        Start-Sleep -Milliseconds 200
    }
}

function Wait-WindowVisible($proc, [int]$timeoutMs = 8000) {
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt $timeoutMs) {
        $proc.Refresh()
        if ($proc.HasExited) { return -1.0 }
        if ($proc.MainWindowHandle -ne [IntPtr]::Zero -and [WinBenchApi]::IsWindowVisible($proc.MainWindowHandle)) {
            return [Math]::Round($sw.Elapsed.TotalMilliseconds, 1)
        }
        Start-Sleep -Milliseconds 10
    }
    return -1.0
}

function Get-DirSizeMb([string]$path) {
    if (-not (Test-Path $path)) { return 0.0 }
    $sum = (Get-ChildItem -Path $path -Recurse -File -ErrorAction SilentlyContinue | Measure-Object -Property Length -Sum).Sum
    return [Math]::Round(($sum / 1MB), 2)
}

function Invoke-CdpEval([string]$wsUrl, [string]$expr) {
    $ws = New-Object System.Net.WebSockets.ClientWebSocket
    $ct = [System.Threading.CancellationToken]::None
    $ws.ConnectAsync([Uri]$wsUrl, $ct).GetAwaiter().GetResult()
    try {
        $payload = @{
            id = 1
            method = 'Runtime.evaluate'
            params = @{ expression = $expr; returnByValue = $true }
        } | ConvertTo-Json -Compress -Depth 4
        $sendBytes = [System.Text.Encoding]::UTF8.GetBytes($payload)
        $seg = New-Object System.ArraySegment[byte] -ArgumentList @(,$sendBytes)
        $ws.SendAsync($seg, [System.Net.WebSockets.WebSocketMessageType]::Text, $true, $ct).GetAwaiter().GetResult()

        $ms = New-Object System.IO.MemoryStream
        $buf = New-Object byte[] 16384
        do {
            $rseg = New-Object System.ArraySegment[byte] -ArgumentList @(,$buf)
            $res = $ws.ReceiveAsync($rseg, $ct).GetAwaiter().GetResult()
            if ($res.Count -gt 0) { $ms.Write($buf, 0, $res.Count) }
        } while (-not $res.EndOfMessage)
        $json = [System.Text.Encoding]::UTF8.GetString($ms.ToArray()) | ConvertFrom-Json
        return $json.result.result.value
    } finally {
        try { $ws.Dispose() } catch {}
    }
}

function Median([double[]]$vals) {
    $s = @($vals | Where-Object { $_ -ge 0 } | Sort-Object)
    if ($s.Count -eq 0) { return -1 }
    $mid = [int][Math]::Floor($s.Count / 2.0)
    if (($s.Count % 2) -eq 1) { return $s[$mid] }
    return [Math]::Round(($s[$mid - 1] + $s[$mid]) / 2.0, 1)
}

function Measure-ResourceRun([string]$browser, [string]$exe, [string]$url, [string]$extraUrls, [string]$caseLabel, [int]$settleSec, [bool]$isLumen, [int]$trial) {
    $tag = "lbench_${browser}_${caseLabel}_$trial_" + [Guid]::NewGuid().ToString('N').Substring(0, 6)
    $tmp = Join-Path $env:TEMP $tag
    New-Item -ItemType Directory -Path $tmp -Force | Out-Null
    $oldApp = $env:APPDATA
    $oldSkip = $env:LUMEN_SKIP_ONBOARD
    $oldOff = $env:LUMEN_OFFSCREEN
    $oldPreset = $env:LUMEN_WV2_PRESET
    $oldExtra = $env:LUMEN_PRO_EXTRA_TABS
    $oldEng = $env:LUMEN_ENGINE
    $p = $null
    try {
        if ($isLumen) {
            $env:APPDATA = $tmp
            $env:LUMEN_SKIP_ONBOARD = '1'
            $env:LUMEN_ENGINE = 'pro'
            if (-not [string]::IsNullOrEmpty($LumenPreset)) { $env:LUMEN_WV2_PRESET = $LumenPreset } else { Remove-Item Env:LUMEN_WV2_PRESET -ErrorAction SilentlyContinue }
            if (-not [string]::IsNullOrEmpty($extraUrls)) { $env:LUMEN_PRO_EXTRA_TABS = $extraUrls } else { Remove-Item Env:LUMEN_PRO_EXTRA_TABS -ErrorAction SilentlyContinue }
            if (-not $Visible) {
                $env:LUMEN_OFFSCREEN = '1'
                $pidNum = [WinBenchApi]::StartNoActivate($exe, "`"$url`"", $false)
                $p = Get-Process -Id $pidNum -ErrorAction SilentlyContinue
            } else {
                $p = Start-Process -FilePath $exe -ArgumentList $url -PassThru
            }
        } else {
            $extra = if ($Visible) { '' } else { '--window-position=-32000,-32000 --window-size=1280,800 ' }
            $urlArgs = "`"$url`""
            if (-not [string]::IsNullOrEmpty($extraUrls)) {
                foreach ($eu in ($extraUrls -split ',')) {
                    $trimU = $eu.Trim()
                    if ($trimU) { $urlArgs += " `"$trimU`"" }
                }
            }
            $args = "--user-data-dir=`"$tmp`" $extra--no-first-run --no-default-browser-check --new-window $urlArgs"
            if (-not $Visible) {
                $pidNum = [WinBenchApi]::StartNoActivate($exe, $args, $false)
                $p = Get-Process -Id $pidNum -ErrorAction SilentlyContinue
            } else {
                $p = Start-Process -FilePath $exe -ArgumentList $args -PassThru
            }
        }
        $launchMs = if ($null -ne $p) { Wait-WindowVisible $p 8000 } else { -1.0 }
        $midSec = [Math]::Max(2, [int]($settleSec / 2))
        Start-Sleep -Seconds $midSec
        $mid = Get-TreeStats $p.Id
        Start-Sleep -Seconds ($settleSec - $midSec)
        $end = Get-TreeStats $p.Id
        $peakWs = [Math]::Max($mid.WsMb, $end.WsMb)
        $diskMb = Get-DirSizeMb $tmp
        return [PSCustomObject]@{
            Browser   = $browser
            Case      = $caseLabel
            Url       = $url
            Trial     = $trial
            LaunchMs  = $launchMs
            PeakWsMb  = $peakWs
            WsMb      = $end.WsMb
            PrivWsMb  = $end.PrivWsMb
            SharedMb  = $end.SharedMb
            PrivMb    = $end.PrivMb
            Procs     = $end.Procs
            CpuSec    = $end.CpuSec
            DiskMb    = $diskMb
        }
    } finally {
        if ($null -ne $p) { Kill-Tree $p.Id $tag }
        $env:APPDATA = $oldApp
        if ($null -eq $oldSkip) { Remove-Item Env:LUMEN_SKIP_ONBOARD -ErrorAction SilentlyContinue } else { $env:LUMEN_SKIP_ONBOARD = $oldSkip }
        if ($null -eq $oldOff) { Remove-Item Env:LUMEN_OFFSCREEN -ErrorAction SilentlyContinue } else { $env:LUMEN_OFFSCREEN = $oldOff }
        if ($null -eq $oldPreset) { Remove-Item Env:LUMEN_WV2_PRESET -ErrorAction SilentlyContinue } else { $env:LUMEN_WV2_PRESET = $oldPreset }
        if ($null -eq $oldExtra) { Remove-Item Env:LUMEN_PRO_EXTRA_TABS -ErrorAction SilentlyContinue } else { $env:LUMEN_PRO_EXTRA_TABS = $oldExtra }
        if ($null -eq $oldEng) { Remove-Item Env:LUMEN_ENGINE -ErrorAction SilentlyContinue } else { $env:LUMEN_ENGINE = $oldEng }
        Remove-TempDir $tmp
    }
}

function Measure-LoadRun([string]$browser, [string]$exe, [string]$url, [bool]$isLumen, [int]$trial, [int]$port) {
    $tag = "lcload_${browser}_$trial_" + [Guid]::NewGuid().ToString('N').Substring(0, 6)
    $tmp = Join-Path $env:TEMP $tag
    New-Item -ItemType Directory -Path $tmp -Force | Out-Null
    $mfile = Join-Path $tmp 'metrics.json'
    $oldApp = $env:APPDATA
    $oldSkip = $env:LUMEN_SKIP_ONBOARD
    $oldOff = $env:LUMEN_OFFSCREEN
    $oldPreset = $env:LUMEN_WV2_PRESET
    $oldEng = $env:LUMEN_ENGINE
    $oldMet = $env:LUMEN_METRICS_FILE
    $oldAuto = $env:LUMEN_AUTO_EXIT_SECS
    $p = $null
    try {
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        if ($isLumen) {
            $env:APPDATA = $tmp
            $env:LUMEN_SKIP_ONBOARD = '1'
            $env:LUMEN_ENGINE = 'pro'
            if (-not [string]::IsNullOrEmpty($LumenPreset)) { $env:LUMEN_WV2_PRESET = $LumenPreset } else { Remove-Item Env:LUMEN_WV2_PRESET -ErrorAction SilentlyContinue }
            $env:LUMEN_METRICS_FILE = $mfile
            $env:LUMEN_AUTO_EXIT_SECS = '14'
            if (-not $Visible) {
                $env:LUMEN_OFFSCREEN = '1'
                $pidNum = [WinBenchApi]::StartNoActivate($exe, "`"$url`"", $false)
                $p = Get-Process -Id $pidNum -ErrorAction SilentlyContinue
            } else {
                $p = Start-Process -FilePath $exe -ArgumentList $url -PassThru
            }
            $wallMs = -1.0; $navMs = -1.0; $eng = 'pro'
            $envReady = -1; $ctrlReady = -1; $navStart = -1; $navDone = -1; $extEn = $null
            while ($sw.ElapsedMilliseconds -lt 12000) {
                if (Test-Path $mfile) {
                    try {
                        $j = (Get-Content $mfile -Raw -ErrorAction Stop) | ConvertFrom-Json
                        if ($null -ne $j.wv2_env_ready_ms) { $envReady = [int]$j.wv2_env_ready_ms }
                        if ($null -ne $j.wv2_ctrl_ready_ms) { $ctrlReady = [int]$j.wv2_ctrl_ready_ms }
                        if ($null -ne $j.wv2_nav_start_ms) { $navStart = [int]$j.wv2_nav_start_ms }
                        if ($null -ne $j.wv2_nav_done_ms) { $navDone = [int]$j.wv2_nav_done_ms }
                        if ($null -ne $j.wv2_ext_enabled) { $extEn = [bool]$j.wv2_ext_enabled }
                        if ($j.navs -ge 1 -and (-not $j.loading)) {
                            $wallMs = [Math]::Round($sw.Elapsed.TotalMilliseconds, 1)
                            $navMs = [double]$j.last_fetch_ms
                            $eng = $j.engine
                            break
                        }
                    } catch {}
                }
                Start-Sleep -Milliseconds 20
            }
            if ($wallMs -lt 0 -and (Test-Path $mfile)) {
                $rawDump = (Get-Content $mfile -Raw -ErrorAction SilentlyContinue) -replace '\r|\n',' '
                Write-Output ("TIMEOUT_METRICS|$browser|$url|T=$trial|$rawDump")
            }
            return [PSCustomObject]@{
                Browser = $browser
                Url = $url
                Trial = $trial
                Engine = $eng
                NavMs = $navMs
                DclMs = $navMs
                WallMs = $wallMs
                EnvReadyMs = $envReady
                CtrlReadyMs = $ctrlReady
                NavStartMs = $navStart
                NavDoneMs = $navDone
                ExtEnabled = $extEn
            }
        } else {
            $headless = if ($Visible) { '' } else { '--headless=new --window-size=1280,800 ' }
            $args = "$headless--user-data-dir=`"$tmp`" --remote-debugging-port=$port --no-first-run --no-default-browser-check --new-window `"$url`""
            if (-not $Visible) {
                $pidNum = [WinBenchApi]::StartNoActivate($exe, $args, $true)
                $p = Get-Process -Id $pidNum -ErrorAction SilentlyContinue
            } else {
                $p = Start-Process -FilePath $exe -ArgumentList $args -PassThru
            }
            $wsUrl = $null
            while ($sw.ElapsedMilliseconds -lt 10000 -and $null -eq $wsUrl) {
                try {
                    $tabs = Invoke-RestMethod "http://127.0.0.1:$port/json" -TimeoutSec 1
                    $pg = $tabs | Where-Object {
                        $_.type -eq 'page' -and
                        $_.url -like 'http*' -and
                        $_.url -notlike '*accounts.google*' -and
                        $_.url -notlike '*RotateCookies*' -and
                        $_.url -notlike '*ogs.google*'
                    } | Select-Object -First 1
                    if ($null -eq $pg) {
                        $pg = $tabs | Where-Object { $_.type -eq 'page' -and $_.url -notlike 'chrome://*' -and $_.url -notlike 'edge://*' } | Select-Object -First 1
                    }
                    if ($null -ne $pg -and -not [string]::IsNullOrEmpty($pg.webSocketDebuggerUrl)) {
                        $wsUrl = $pg.webSocketDebuggerUrl
                        break
                    }
                } catch {}
                Start-Sleep -Milliseconds 40
            }
            $navMs = -1.0; $dclMs = -1.0; $wallMs = -1.0
            if ($null -ne $wsUrl) {
                $expr = "(()=>{const n=performance.getEntriesByType('navigation')[0];const t=performance.timing;const dcl=n&&n.domContentLoadedEventEnd>0?Math.round(n.domContentLoadedEventEnd-n.startTime):(t&&t.domContentLoadedEventEnd>0?t.domContentLoadedEventEnd-t.navigationStart:0);const ld=n&&n.loadEventEnd>0?Math.round(n.loadEventEnd-n.startTime):(t&&t.loadEventEnd>0?t.loadEventEnd-t.navigationStart:0);return {ready:document.readyState,dcl:dcl,load:ld};})()"
                while ($sw.ElapsedMilliseconds -lt 15000) {
                    try {
                        $r = Invoke-CdpEval $wsUrl $expr
                        if ($null -ne $r -and $r.ready -eq 'complete' -and $r.load -gt 0) {
                            $wallMs = [Math]::Round($sw.Elapsed.TotalMilliseconds, 1)
                            $navMs = [double]$r.load
                            $dclMs = [double]$r.dcl
                            break
                        }
                    } catch {}
                    Start-Sleep -Milliseconds 60
                }
            }
            return [PSCustomObject]@{
                Browser = $browser
                Url = $url
                Trial = $trial
                Engine = 'chromium'
                NavMs = $navMs
                DclMs = $dclMs
                WallMs = $wallMs
            }
        }
    } finally {
        if ($null -ne $p) { Kill-Tree $p.Id $tag }
        $env:APPDATA = $oldApp
        if ($null -eq $oldSkip) { Remove-Item Env:LUMEN_SKIP_ONBOARD -ErrorAction SilentlyContinue } else { $env:LUMEN_SKIP_ONBOARD = $oldSkip }
        if ($null -eq $oldOff) { Remove-Item Env:LUMEN_OFFSCREEN -ErrorAction SilentlyContinue } else { $env:LUMEN_OFFSCREEN = $oldOff }
        if ($null -eq $oldPreset) { Remove-Item Env:LUMEN_WV2_PRESET -ErrorAction SilentlyContinue } else { $env:LUMEN_WV2_PRESET = $oldPreset }
        if ($null -eq $oldEng) { Remove-Item Env:LUMEN_ENGINE -ErrorAction SilentlyContinue } else { $env:LUMEN_ENGINE = $oldEng }
        if ($null -eq $oldMet) { Remove-Item Env:LUMEN_METRICS_FILE -ErrorAction SilentlyContinue } else { $env:LUMEN_METRICS_FILE = $oldMet }
        if ($null -eq $oldAuto) { Remove-Item Env:LUMEN_AUTO_EXIT_SECS -ErrorAction SilentlyContinue } else { $env:LUMEN_AUTO_EXIT_SECS = $oldAuto }
        Remove-TempDir $tmp
    }
}

$preLumen = @(Get-Process -Name 'lumen' -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Id)
$preWv2   = @(Get-Process -Name 'msedgewebview2' -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Id)
$os = Get-CimInstance Win32_OperatingSystem
$cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
$ramGb = [Math]::Round($os.TotalVisibleMemorySize / 1MB, 1)
$browsers = @(@{ Name = 'Lumen'; Exe = $lumenExe; IsLumen = $true })
if ($edgeExe) { $browsers += @{ Name = 'Edge'; Exe = $edgeExe; IsLumen = $false } }
if ($chromeExe) { $browsers += @{ Name = 'Chrome'; Exe = $chromeExe; IsLumen = $false } }

$diskFootprints = @{}
foreach ($b in $browsers) {
    $diskFootprints[$b.Name] = @{
        Version = (Get-Item $b.Exe).VersionInfo.ProductVersion
        SizeMb  = Get-InstallSizeMb $b.Exe
    }
}
Write-Output ("SYS|OS=$($os.Caption)|CPU=$($cpu.Name.Trim())|RAM_GB=$ramGb")
foreach ($b in $browsers) {
    $df = $diskFootprints[$b.Name]
    Write-Output ("BIN|$($b.Name)|VER=$($df.Version)|DISK_MB=$($df.SizeMb)")
}

$resTrials = @()
$resSites = @(
    @{ Label = 'example_pro';   Url = 'https://example.com/';                                     Extra = '';                                            Settle = 5 },
    @{ Label = 'wikipedia_pro'; Url = 'https://en.wikipedia.org/wiki/Rust_(programming_language)'; Extra = '';                                            Settle = 7 },
    @{ Label = 'youtube_pro';   Url = 'https://www.youtube.com/';                                 Extra = '';                                            Settle = 10 },
    @{ Label = 'multitab_3';    Url = 'https://en.wikipedia.org/wiki/Rust_(programming_language)'; Extra = 'https://example.com/,https://www.youtube.com/'; Settle = 14 },
    @{ Label = 'newtab_idle';   Url = 'about:blank';                                              Extra = '';                                            Settle = 5 }
)
foreach ($site in $resSites) {
    for ($t = 1; $t -le $Trials; $t++) {
        foreach ($b in $browsers) {
            $r = Measure-ResourceRun $b.Name $b.Exe $site.Url $site.Extra $site.Label $site.Settle $b.IsLumen $t
            $resTrials += $r
            Write-Output ("RES|$($r.Browser)|$($r.Case)|T=$t|LAUNCH=$($r.LaunchMs)|PEAK_WS=$($r.PeakWsMb)|WS=$($r.WsMb)|PRIV_WS=$($r.PrivWsMb)|SHARED=$($r.SharedMb)|PRIV=$($r.PrivMb)|PROCS=$($r.Procs)|CPU_S=$($r.CpuSec)|DISK=$($r.DiskMb)")
        }
    }
}

$loadTrials = @()
$loadSites = @(
    'https://example.com/',
    'https://en.wikipedia.org/wiki/Rust_(programming_language)',
    'https://www.youtube.com/'
)
$portBase = 19310
foreach ($u in $loadSites) {
    for ($t = 1; $t -le $Trials; $t++) {
        foreach ($b in $browsers) {
            $portBase++
            $lr = Measure-LoadRun $b.Name $b.Exe $u $b.IsLumen $t $portBase
            $loadTrials += $lr
        $phaseInfo = if ($lr.Browser -eq 'Lumen' -and $null -ne $lr.EnvReadyMs -and $lr.EnvReadyMs -ge 0) { "|ENV=$($lr.EnvReadyMs)|CTRL=$($lr.CtrlReadyMs)|NS=$($lr.NavStartMs)|ND=$($lr.NavDoneMs)|EXT=$($lr.ExtEnabled)" } else { '' }
            Write-Output ("LOAD|$($lr.Browser)|$($lr.Url)|T=$t|ENG=$($lr.Engine)|DCL=$($lr.DclMs)|NAV=$($lr.NavMs)|WALL=$($lr.WallMs)$phaseInfo")
        }
    }
}

$resSummary = @()
foreach ($site in $resSites) {
    foreach ($b in $browsers) {
        $sub = @($resTrials | Where-Object { $_.Browser -eq $b.Name -and $_.Case -eq $site.Label })
        $obj = [PSCustomObject]@{
            Browser = $b.Name
            Case = $site.Label
            Url = $site.Url
            LaunchMed = Median @($sub.LaunchMs)
            PeakWsMed = Median @($sub.PeakWsMb)
            WsMed = Median @($sub.WsMb)
            PrivWsMed = Median @($sub.PrivWsMb)
            SharedMed = Median @($sub.SharedMb)
            WsMin = [Math]::Round(($sub.WsMb | Measure-Object -Minimum).Minimum, 1)
            WsMax = [Math]::Round(($sub.WsMb | Measure-Object -Maximum).Maximum, 1)
            PrivMed = Median @($sub.PrivMb)
            ProcsMed = Median @($sub.Procs)
            CpuMed = Median @($sub.CpuSec)
            DiskMed = Median @($sub.DiskMb)
        }
        $resSummary += $obj
        Write-Output ("SUM_RES|$($obj.Browser)|$($obj.Case)|LAUNCH_MED=$($obj.LaunchMed)|PEAK_WS_MED=$($obj.PeakWsMed)|WS_MED=$($obj.WsMed) ($($obj.WsMin)-$($obj.WsMax))|PRIV_WS_MED=$($obj.PrivWsMed)|SHARED_MED=$($obj.SharedMed)|PRIV_MED=$($obj.PrivMed)|PROCS=$($obj.ProcsMed)|CPU_MED=$($obj.CpuMed)|DISK_MED=$($obj.DiskMed)")
    }
}

$loadSummary = @()
foreach ($u in $loadSites) {
    foreach ($b in $browsers) {
        $sub = @($loadTrials | Where-Object { $_.Browser -eq $b.Name -and $_.Url -eq $u })
        $okWalls = @($sub.WallMs | Where-Object { $_ -ge 0 })
        $wMin = if ($okWalls.Count -gt 0) { [Math]::Round(($okWalls | Measure-Object -Minimum).Minimum, 1) } else { -1.0 }
        $wMax = if ($okWalls.Count -gt 0) { [Math]::Round(($okWalls | Measure-Object -Maximum).Maximum, 1) } else { -1.0 }
        $obj = [PSCustomObject]@{
            Browser = $b.Name
            Url = $u
            OkTrials = $okWalls.Count
            TotalTrials = $sub.Count
            DclMed = Median @($sub.DclMs)
            NavMed = Median @($sub.NavMs)
            WallMed = Median @($sub.WallMs)
            WallMin = $wMin
            WallMax = $wMax
        }
        $loadSummary += $obj
        Write-Output ("SUM_LOAD|$($obj.Browser)|$($obj.Url)|OK=$($obj.OkTrials)/$($obj.TotalTrials)|DCL_MED=$($obj.DclMed)|NAV_MED=$($obj.NavMed)|WALL_MED=$($obj.WallMed) ($($obj.WallMin)-$($obj.WallMax))")
    }
}

$postLumen = @(Get-Process -Name 'lumen' -ErrorAction SilentlyContinue | Where-Object { $preLumen -notcontains $_.Id } | Select-Object -ExpandProperty Id)
$postWv2   = @(Get-Process -Name 'msedgewebview2' -ErrorAction SilentlyContinue | Where-Object { $preWv2 -notcontains $_.Id } | Select-Object -ExpandProperty Id)
$strayProcs = $postLumen.Count + $postWv2.Count
Write-Output ("STRAY_PROCS=$strayProcs|LUMEN=$($postLumen.Count)|NEW_WV2=$($postWv2.Count)")

if (-not [string]::IsNullOrEmpty($OutJson)) {
    @{
        timestamp = (Get-Date).ToString('o')
        mode = if ($Visible) { 'visible' } else { 'offscreen_headless' }
        lumen_preset = if ([string]::IsNullOrEmpty($LumenPreset)) { 'default' } else { $LumenPreset }
        stray_procs = $strayProcs
        system = @{ os = $os.Caption; cpu = $cpu.Name.Trim(); ram_gb = $ramGb }
        binaries = $diskFootprints
        resource_trials = $resTrials
        load_trials = $loadTrials
        resource_summary = $resSummary
        load_summary = $loadSummary
    } | ConvertTo-Json -Depth 6 | Set-Content -Path $OutJson -Encoding UTF8
}
