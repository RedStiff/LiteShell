# M1 v2: working-set (RSS) of shell-related processes + hosts inventory + MSA stack.
#   powershell -NoProfile -ExecutionPolicy Bypass -File "D:\Projects\LiteShell\scripts\measure-shell-rss.ps1"
#   ... -Csv -Label "after R1+R3"   # append to %LOCALAPPDATA%\LiteShell\rss-log.csv
#
# explorer is split by command line: "explorer" (shell / folder windows) vs
# "explorer-factory" (/factory,{...} -Embedding, R3). Services hosted in svchost are
# reported by their own svchost PID (Win11 splits services per process on >3.5 GB RAM).

param(
    [switch]$Csv,
    [string]$Label = ""
)

function Get-Row([string]$name, $procs) {
    $procs = @($procs | Where-Object { $_ })
    $ws = ($procs | Measure-Object WorkingSet64 -Sum).Sum
    $priv = ($procs | Measure-Object PrivateMemorySize64 -Sum).Sum
    [pscustomobject]@{
        Group      = $script:group
        Name       = $name
        Count      = $procs.Count
        WS_MB      = [math]::Round([double]$ws / 1MB, 1)
        Private_MB = [math]::Round([double]$priv / 1MB, 1)
    }
}

$cim = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue)
$explorerAll = @($cim | Where-Object { $_.Name -eq 'explorer.exe' })
$factoryIds = @($explorerAll | Where-Object { $_.CommandLine -match '/factory,' -and $_.CommandLine -match '-Embedding' } | ForEach-Object { [int]$_.ProcessId })
$explorerProcs = @(Get-Process explorer -ErrorAction SilentlyContinue)

$rows = @()

$script:group = "shell"
$rows += Get-Row "liteshell" (Get-Process liteshell -ErrorAction SilentlyContinue)
$rows += Get-Row "explorer" ($explorerProcs | Where-Object { $factoryIds -notcontains $_.Id })
$rows += Get-Row "explorer-factory" ($explorerProcs | Where-Object { $factoryIds -contains $_.Id })
foreach ($n in "StartMenuExperienceHost", "SearchHost", "ShellExperienceHost", "ShellHost", "Widgets", "WidgetService", "copilot") {
    $rows += Get-Row $n (Get-Process -Name $n -ErrorAction SilentlyContinue)
}

$script:group = "glue"
foreach ($n in "msedgewebview2", "msedge", "sihost", "RuntimeBroker", "dwm", "TextInputHost", "ctfmon", "ApplicationFrameHost") {
    $rows += Get-Row $n (Get-Process -Name $n -ErrorAction SilentlyContinue)
}

$script:group = "apps"
$rows += Get-Row "OneDrive" (Get-Process OneDrive -ErrorAction SilentlyContinue)
$rows += Get-Row "GameBar*" (Get-Process -Name "GameBar*", "XboxGameBar*", "GameBarFTServer" -ErrorAction SilentlyContinue)
$rows += Get-Row "Phone*" (Get-Process -Name "Phone*", "YourPhone*", "CrossDeviceService", "CrossDeviceResume" -ErrorAction SilentlyContinue)
$rows += Get-Row "Xbox*" (Get-Process -Name "Xbox*", "GamingServices*" -ErrorAction SilentlyContinue)

# MSA / R13 services: service state + own svchost WS.
$script:group = "msa-svc"
$svcRows = @()
$wmiSvc = @(Get-CimInstance Win32_Service -ErrorAction SilentlyContinue)
foreach ($pattern in "wlidsvc", "TokenBroker", "NgcSvc", "NgcCtnrSvc", "XblAuthManager", "XblGameSave", "XboxGipSvc", "XboxNetApiSvc", "CDPSvc", "CDPUserSvc_*", "OneSyncSvc_*") {
    foreach ($s in @($wmiSvc | Where-Object { $_.Name -like $pattern })) {
        $proc = if ($s.ProcessId) { Get-Process -Id $s.ProcessId -ErrorAction SilentlyContinue } else { $null }
        # Shared svchost (several services per PID) — WS is not attributable; mark it.
        $shared = @($wmiSvc | Where-Object { $_.ProcessId -eq $s.ProcessId -and $s.ProcessId -ne 0 }).Count -gt 1
        $row = Get-Row $s.Name $proc
        $row | Add-Member NoteProperty State ("{0}/{1}{2}" -f $s.State, $s.StartMode, $(if ($shared) { " shared" } else { "" }))
        $svcRows += $row
    }
}

$script:group = "system"
$svchost = @(Get-Process svchost -ErrorAction SilentlyContinue)
$rows += Get-Row "svchost (all)" $svchost
foreach ($n in "MsMpEng", "esrv_svc", "esrv", "SurSvc", "XtuService", "PresentMonService", "RtkAudUService64") {
    $rows += Get-Row $n (Get-Process -Name $n -ErrorAction SilentlyContinue)
}

$rows | Format-Table Group, Name, Count, WS_MB, Private_MB -AutoSize
Write-Host "MSA / R13 services:"
$svcRows | Format-Table Name, State, WS_MB, Private_MB -AutoSize

$shellNames = @("liteshell", "explorer", "explorer-factory", "StartMenuExperienceHost", "SearchHost", "ShellExperienceHost", "ShellHost", "Widgets")
$sumShell = ($rows | Where-Object { $_.Name -in $shellNames } | Measure-Object WS_MB -Sum).Sum
$sumMsa = ($svcRows | Where-Object { $_.State -notmatch 'shared' } | Measure-Object WS_MB -Sum).Sum
$sumApps = ($rows | Where-Object { $_.Group -eq 'apps' } | Measure-Object WS_MB -Sum).Sum
$commit = [math]::Round((Get-Counter '\Memory\Committed Bytes' -ErrorAction SilentlyContinue).CounterSamples[0].CookedValue / 1MB, 0)
$runningSvc = @($wmiSvc | Where-Object { $_.State -eq 'Running' }).Count

Write-Host ("Shell-ish WS sum (MB): {0}" -f [math]::Round($sumShell, 1))
Write-Host ("MSA-stack own-svchost WS (MB): {0}" -f [math]::Round($sumMsa, 1))
Write-Host ("OneDrive/GameBar/Phone/Xbox WS (MB): {0}" -f [math]::Round($sumApps, 1))
Write-Host ("svchost: {0} procs; running services: {1}; Committed: {2} MB" -f $svchost.Count, $runningSvc, $commit)

if ($Csv) {
    $dir = Join-Path $env:LOCALAPPDATA "LiteShell"
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $file = Join-Path $dir "rss-log.csv"
    $stamp = (Get-Date).ToString("s")
    $out = @()
    foreach ($r in @($rows) + @($svcRows)) {
        $out += [pscustomobject]@{
            Time = $stamp; Label = $Label; Group = $r.Group; Name = $r.Name
            Count = $r.Count; WS_MB = $r.WS_MB; Private_MB = $r.Private_MB
        }
    }
    foreach ($t in @(
            @("total", "shell-ish", $sumShell), @("total", "msa-svc", $sumMsa),
            @("total", "apps", $sumApps), @("total", "commit", $commit),
            @("total", "svchost-count", $svchost.Count), @("total", "running-services", $runningSvc))) {
        $out += [pscustomobject]@{
            Time = $stamp; Label = $Label; Group = $t[0]; Name = $t[1]
            Count = ""; WS_MB = [math]::Round([double]$t[2], 1); Private_MB = ""
        }
    }
    $out | Export-Csv -Path $file -Append -NoTypeInformation -Encoding UTF8
    Write-Host "Appended $($out.Count) rows to $file"
}
