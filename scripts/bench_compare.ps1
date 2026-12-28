# Reproducible head-to-head benchmark suite: Lumen vs Microsoft Edge vs Google Chrome
# Usage: powershell -ExecutionPolicy Bypass -File .\scripts\bench_compare.ps1 [-Trials 3] [-OutJson .\bench_results.json]
param(
    [int]$Trials = 3,
    [string]$OutJson = ""
)

$ErrorActionPreference = 'Stop'
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class WinBenchApi {
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr val);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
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
    $ws = 0.0; $priv = 0.0; $cpu = 0.0
    foreach ($pidVal in $visited) {
        $obj = $byPid[$pidVal]
        $ws += [double]$obj.WorkingSetSize
        try {
            $gp = Get-Process -Id $pidVal -ErrorAction Stop
            $priv += [double]$gp.PrivateMemorySize64
            $cpu += $gp.TotalProcessorTime.TotalSeconds
        } catch {}
    }
    return @{
        Procs  = $visited.Count
        WsMb   = [Math]::Round($ws / 1MB, 1)
        PrivMb = [Math]::Round($priv / 1MB, 1)
        CpuSec = [Math]::Round($cpu, 2)
        Pids   = @($visited)
    }
}

function Kill-Tree([int]$rootPid, [string]$marker) {
    $stats = Get-TreeStats $rootPid
    foreach ($pidVal in $stats.Pids) {
        if ($pidVal -ne $rootPid) { Stop-Process -Id $pidVal -Force -ErrorAction SilentlyContinue }
    }
    Stop-Process -Id $rootPid -Force -ErrorAction SilentlyContinue
    if (-not [string]::IsNullOrEmpty($marker)) {
        Get-CimInstance Win32_Process -ErrorAction SilentlyContinue |
            Where-Object { $_.CommandLine -like "*$marker*" } |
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

function Measure-ResourceRun([string]$browser, [string]$exe, [string]$url, [int]$settleSec, [bool]$isLumen, [int]$trial) {
    $tag = "lbench_${browser}_$trial_" + [Guid]::NewGuid().ToString('N').Substring(0, 6)
    $tmp = Join-Path $env:TEMP $tag
    New-Item -ItemType Directory -Path $tmp -Force | Out-Null
    $oldApp = $env:APPDATA
    $oldSkip = $env:LUMEN_SKIP_ONBOARD
    $p = $null
    try {
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        if ($isLumen) {
            $env:APPDATA = $tmp
            $env:LUMEN_SKIP_ONBOARD = '1'
            $p = Start-Process -FilePath $exe -ArgumentList $url -PassThru
        } else {
            $args = "--user-data-dir=`"$tmp`" --no-first-run --no-default-browser-check --new-window `"$url`""
            $p = Start-Process -FilePath $exe -ArgumentList $args -PassThru
        }
        $launchMs = Wait-WindowVisible $p 8000
        $midSec = [Math]::Max(2, [int]($settleSec / 2))
        Start-Sleep -Seconds $midSec
        $mid = Get-TreeStats $p.Id
        Start-Sleep -Seconds ($settleSec - $midSec)
        $end = Get-TreeStats $p.Id
        $peakWs = [Math]::Max($mid.WsMb, $end.WsMb)
        $diskMb = Get-DirSizeMb $tmp
        return [PSCustomObject]@{
            Browser   = $browser
            Url       = $url
            Trial     = $trial
            LaunchMs  = $launchMs
            PeakWsMb  = $peakWs
            WsMb      = $end.WsMb
            PrivMb    = $end.PrivMb
            Procs     = $end.Procs
            CpuSec    = $end.CpuSec
            DiskMb    = $diskMb
        }
    } finally {
        if ($null -ne $p) { Kill-Tree $p.Id $tag }
        $env:APPDATA = $oldApp
        if ($null -eq $oldSkip) { Remove-Item Env:LUMEN_SKIP_ONBOARD -ErrorAction SilentlyContinue } else { $env:LUMEN_SKIP_ONBOARD = $oldSkip }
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
    $oldMet = $env:LUMEN_METRICS_FILE
    $oldAuto = $env:LUMEN_AUTO_EXIT_SECS
    $p = $null
    try {
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        if ($isLumen) {
            $env:APPDATA = $tmp
            $env:LUMEN_SKIP_ONBOARD = '1'
            $env:LUMEN_METRICS_FILE = $mfile
            $env:LUMEN_AUTO_EXIT_SECS = '14'
            $p = Start-Process -FilePath $exe -ArgumentList $url -PassThru
            $wallMs = -1.0; $navMs = -1.0; $eng = 'lite'
            while ($sw.ElapsedMilliseconds -lt 12000) {
                if (Test-Path $mfile) {
                    try {
                        $j = (Get-Content $mfile -Raw -ErrorAction Stop) | ConvertFrom-Json
                        if ($j.navs -ge 1 -and (-not $j.loading)) {
                            $wallMs = [Math]::Round($sw.Elapsed.TotalMilliseconds, 1)
                            $navMs = [double]$j.last_fetch_ms
                            $eng = $j.engine
                            break
                        }
                    } catch {}
                }
                Start-Sleep -Milliseconds 25
            }
            return [PSCustomObject]@{
                Browser = $browser
                Url = $url
                Trial = $trial
                Engine = $eng
                NavMs = $navMs
                DclMs = $navMs
                WallMs = $wallMs
            }
        } else {
            $args = "--user-data-dir=`"$tmp`" --remote-debugging-port=$port --no-first-run --no-default-browser-check --new-window `"$url`""
            $p = Start-Process -FilePath $exe -ArgumentList $args -PassThru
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
        if ($null -eq $oldMet) { Remove-Item Env:LUMEN_METRICS_FILE -ErrorAction SilentlyContinue } else { $env:LUMEN_METRICS_FILE = $oldMet }
        if ($null -eq $oldAuto) { Remove-Item Env:LUMEN_AUTO_EXIT_SECS -ErrorAction SilentlyContinue } else { $env:LUMEN_AUTO_EXIT_SECS = $oldAuto }
        Remove-TempDir $tmp
    }
}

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
    @{ Url = 'about:blank'; Settle = 5 },
    @{ Url = 'https://en.wikipedia.org/wiki/Rust_(programming_language)'; Settle = 7 },
    @{ Url = 'https://www.youtube.com/'; Settle = 10 }
)
foreach ($site in $resSites) {
    for ($t = 1; $t -le $Trials; $t++) {
        foreach ($b in $browsers) {
            $r = Measure-ResourceRun $b.Name $b.Exe $site.Url $site.Settle $b.IsLumen $t
            $resTrials += $r
            Write-Output ("RES|$($r.Browser)|$($r.Url)|T=$t|LAUNCH=$($r.LaunchMs)|PEAK_WS=$($r.PeakWsMb)|WS=$($r.WsMb)|PRIV=$($r.PrivMb)|PROCS=$($r.Procs)|CPU_S=$($r.CpuSec)|DISK=$($r.DiskMb)")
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
            Write-Output ("LOAD|$($lr.Browser)|$($lr.Url)|T=$t|ENG=$($lr.Engine)|DCL=$($lr.DclMs)|NAV=$($lr.NavMs)|WALL=$($lr.WallMs)")
        }
    }
}

$resSummary = @()
foreach ($site in $resSites) {
    foreach ($b in $browsers) {
        $sub = @($resTrials | Where-Object { $_.Browser -eq $b.Name -and $_.Url -eq $site.Url })
        $obj = [PSCustomObject]@{
            Browser = $b.Name
            Url = $site.Url
            LaunchMed = Median @($sub.LaunchMs)
            PeakWsMed = Median @($sub.PeakWsMb)
            WsMed = Median @($sub.WsMb)
            WsMin = [Math]::Round(($sub.WsMb | Measure-Object -Minimum).Minimum, 1)
            WsMax = [Math]::Round(($sub.WsMb | Measure-Object -Maximum).Maximum, 1)
            PrivMed = Median @($sub.PrivMb)
            ProcsMed = Median @($sub.Procs)
            CpuMed = Median @($sub.CpuSec)
            DiskMed = Median @($sub.DiskMb)
        }
        $resSummary += $obj
        Write-Output ("SUM_RES|$($obj.Browser)|$($obj.Url)|LAUNCH_MED=$($obj.LaunchMed)|PEAK_WS_MED=$($obj.PeakWsMed)|WS_MED=$($obj.WsMed) ($($obj.WsMin)-$($obj.WsMax))|PRIV_MED=$($obj.PrivMed)|PROCS=$($obj.ProcsMed)|CPU_MED=$($obj.CpuMed)|DISK_MED=$($obj.DiskMed)")
    }
}

$loadSummary = @()
foreach ($u in $loadSites) {
    foreach ($b in $browsers) {
        $sub = @($loadTrials | Where-Object { $_.Browser -eq $b.Name -and $_.Url -eq $u })
        $obj = [PSCustomObject]@{
            Browser = $b.Name
            Url = $u
            DclMed = Median @($sub.DclMs)
            NavMed = Median @($sub.NavMs)
            WallMed = Median @($sub.WallMs)
            WallMin = [Math]::Round(($sub.WallMs | Where-Object { $_ -ge 0 } | Measure-Object -Minimum).Minimum, 1)
            WallMax = [Math]::Round(($sub.WallMs | Where-Object { $_ -ge 0 } | Measure-Object -Maximum).Maximum, 1)
        }
        $loadSummary += $obj
        Write-Output ("SUM_LOAD|$($obj.Browser)|$($obj.Url)|DCL_MED=$($obj.DclMed)|NAV_MED=$($obj.NavMed)|WALL_MED=$($obj.WallMed) ($($obj.WallMin)-$($obj.WallMax))")
    }
}

if (-not [string]::IsNullOrEmpty($OutJson)) {
    @{
        system = @{ os = $os.Caption; cpu = $cpu.Name.Trim(); ram_gb = $ramGb }
        binaries = $diskFootprints
        resource_trials = $resTrials
        load_trials = $loadTrials
        resource_summary = $resSummary
        load_summary = $loadSummary
    } | ConvertTo-Json -Depth 6 | Set-Content -Path $OutJson -Encoding UTF8
}
