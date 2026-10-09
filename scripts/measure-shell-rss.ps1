# B0 baseline: working-set (RSS) of shell-related processes.
#   powershell -NoProfile -ExecutionPolicy Bypass -File "D:\Projects\LiteShell\scripts\measure-shell-rss.ps1"

$names = @(
    "explorer",
    "liteshell",
    "StartMenuExperienceHost",
    "SearchHost",
    "ShellExperienceHost",
    "ShellHost",
    "Widgets",
    "msedgewebview2",
    "sihost",
    "RuntimeBroker",
    "dwm",
    "TextInputHost"
)

$rows = foreach ($name in $names) {
    $procs = @(Get-Process -Name $name -ErrorAction SilentlyContinue)
    if ($procs.Count -eq 0) {
        [pscustomobject]@{
            Name     = $name
            Count    = 0
            WS_MB    = 0
            Private_MB = 0
        }
        continue
    }
    $ws = ($procs | Measure-Object WorkingSet64 -Sum).Sum
    $priv = ($procs | Measure-Object PrivateMemorySize64 -Sum).Sum
    [pscustomobject]@{
        Name       = $name
        Count      = $procs.Count
        WS_MB      = [math]::Round($ws / 1MB, 1)
        Private_MB = [math]::Round($priv / 1MB, 1)
    }
}

$rows | Format-Table -AutoSize
$sumShell = ($rows | Where-Object { $_.Name -in @("explorer", "StartMenuExperienceHost", "SearchHost", "ShellExperienceHost", "ShellHost", "Widgets", "liteshell") } | Measure-Object WS_MB -Sum).Sum
Write-Host ("Shell-ish WS sum (MB): {0}" -f [math]::Round($sumShell, 1))
