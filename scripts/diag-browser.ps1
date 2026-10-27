# Browser crash diagnostics on a test PC (STATUS_STACK_BUFFER_OVERRUN with LiteShell running).
# Collects what LiteShell does around browsers into one text file on the Desktop:
#   powershell -NoProfile -ExecutionPolicy Bypass -File "...\diag-browser.ps1"
# Reads only; changes nothing.

$out = Join-Path ([Environment]::GetFolderPath('Desktop')) "liteshell-browser-diag.txt"
$lines = New-Object System.Collections.Generic.List[string]
function Add([string]$s) { $lines.Add($s) }

Add "== $(Get-Date -Format s)  $([Environment]::OSVersion.VersionString)"
Add "CPU: $((Get-CimInstance Win32_Processor | Select-Object -First 1).Name)"
Add "GPU: $((Get-CimInstance Win32_VideoController | ForEach-Object { $_.Name + ' ' + $_.DriverVersion }) -join '; ')"

Add "`n== LiteShell / ShellHost processes"
Get-CimInstance Win32_Process | Where-Object { $_.Name -match 'liteshell|ShellHost|explorer|sihost' } |
    ForEach-Object { Add ("{0,-18} {1,6} {2}" -f $_.Name, $_.ProcessId, $_.CommandLine) }
Get-Process ShellHost -ErrorAction SilentlyContinue | ForEach-Object {
    $suspended = ($_.Threads | Where-Object { $_.WaitReason -eq 'Suspended' }).Count
    Add ("ShellHost {0}: threads {1}, suspended {2}" -f $_.Id, $_.Threads.Count, $suspended)
}

Add "`n== LiteShell modules inside browsers"
foreach ($p in Get-Process chrome, msedge, firefox, brave, opera -ErrorAction SilentlyContinue) {
    try {
        foreach ($m in $p.Modules) {
            if ($m.ModuleName -like '*liteshell*') { Add ("{0} {1}: {2}" -f $p.ProcessName, $p.Id, $m.FileName) }
        }
    } catch {}
}
Add "(end)"

Add "`n== Edge policies (HKCU)"
foreach ($k in 'HKCU:\Software\Policies\Microsoft\Edge', 'HKCU:\Software\Policies\Microsoft\MicrosoftEdge\Main') {
    if (Test-Path $k) { Add "$k"; (Get-ItemProperty $k | Out-String).Trim() -split "`n" | ForEach-Object { Add "  $_" } }
}

Add "`n== Recent crash reports (Edge / Chrome Crashpad, last 2 days)"
foreach ($dir in "$env:LOCALAPPDATA\Microsoft\Edge\User Data\Crashpad\reports", "$env:LOCALAPPDATA\Google\Chrome\User Data\Crashpad\reports") {
    if (Test-Path $dir) {
        Get-ChildItem $dir -File | Where-Object { $_.LastWriteTime -gt (Get-Date).AddDays(-2) } |
            Sort-Object LastWriteTime -Descending | Select-Object -First 10 |
            ForEach-Object { Add ("{0}  {1}  {2:N0} KB" -f $_.LastWriteTime, $_.FullName, ($_.Length / 1KB)) }
    }
}

Add "`n== Application log: browser crashes (last 2 days)"
try {
    Get-WinEvent -FilterHashtable @{ LogName = 'Application'; Id = 1000, 1001; StartTime = (Get-Date).AddDays(-2) } -ErrorAction Stop |
        Where-Object { $_.Message -match 'msedge|chrome|firefox|liteshell' } | Select-Object -First 15 |
        ForEach-Object { Add ("{0} [{1}] {2}" -f $_.TimeCreated, $_.Id, (($_.Message -split "`n" | Select-Object -First 12) -join ' | ')) }
} catch { Add "(none)" }

Add "`n== liteshell.log (last 150 lines)"
$log = Join-Path $env:LOCALAPPDATA 'LiteShell\liteshell.log'
if (Test-Path $log) { Get-Content $log -Tail 150 | ForEach-Object { Add $_ } }

[IO.File]::WriteAllLines($out, $lines)
Write-Host "Saved: $out"
