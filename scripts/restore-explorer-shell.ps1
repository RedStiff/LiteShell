# B0 panic: HKCU Winlogon Shell -> explorer.exe, then start Explorer as desktop shell.
# Prefer running AFTER LiteShell has exited (host exit 42 / restore watchdog).
#   powershell -NoProfile -ExecutionPolicy Bypass -File "...\restore-explorer-shell.ps1"

$ErrorActionPreference = "Stop"
$winlogon = "HKCU:\Software\Microsoft\Windows NT\CurrentVersion\Winlogon"
Set-ItemProperty -Path $winlogon -Name Shell -Value "explorer.exe" -Type String
Write-Host "HKCU Winlogon Shell -> explorer.exe"

# Folders open in Explorer again: LiteShell's «Open in Files» default verb goes (it points
# at liteshell.exe — after an uninstall every folder would fail to open). Only our own.
foreach ($class in "Directory", "Drive") {
    $shellKey = "HKCU:\Software\Classes\$class\shell"
    Remove-Item -Path "$shellKey\LiteShellFiles" -Recurse -Force -ErrorAction SilentlyContinue
    $reg = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey("Software\Classes\$class\shell", $true)
    if ($reg) {
        if ($reg.GetValue("") -eq "LiteShellFiles") { $reg.DeleteValue("", $false) }
        $reg.Close()
    }
}
Write-Host "Folder verb -> Explorer"

# B5 revert (best-effort; mirrors slim_hosts::restore_declutter for the
# kill-without-restore path). Deletes only values LiteShell created.
$b5 = @(
    @{ K = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced"; V = "TaskbarDa" },
    @{ K = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced"; V = "ShowCopilotButton" },
    @{ K = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Feeds"; V = "ShellFeedsTaskbarViewMode" },
    @{ K = "HKCU:\Software\Policies\Microsoft\Dsh"; V = "AllowNewsAndInterests" },
    @{ K = "HKCU:\Software\Policies\Microsoft\Windows\WindowsCopilot"; V = "TurnOffWindowsCopilot" },
    @{ K = "HKCU:\Software\Microsoft\Windows\Shell\Copilot"; V = "AppBkgnd" },
    @{ K = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Search"; V = "SearchboxTaskbarMode" },
    @{ K = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Search"; V = "SearchboxTaskbarModeCache" },
    @{ K = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Search"; V = "BingSearchEnabled" },
    @{ K = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Search"; V = "IsDynamicSearchBoxEnabled" },
    @{ K = "HKCU:\Software\Policies\Microsoft\Windows\Explorer"; V = "DisableSearchBoxSuggestions" },
    @{ K = "HKCU:\Software\Policies\Microsoft\Edge"; V = "StartupBoostEnabled" },
    @{ K = "HKCU:\Software\Policies\Microsoft\Edge"; V = "BackgroundModeEnabled" },
    @{ K = "HKCU:\Software\Policies\Microsoft\Windows\Windows Search"; V = "AllowCloudSearch" },
    @{ K = "HKCU:\Software\Policies\Microsoft\Windows\Windows Search"; V = "DisableWebSearch" },
    @{ K = "HKCU:\Software\Policies\Microsoft\Windows\Windows Search"; V = "ConnectedSearchUseWeb" },
    @{ K = "HKCU:\Software\Policies\Microsoft\Windows\Windows Search"; V = "AllowCortana" }
)
foreach ($e in $b5) {
    if (Test-Path $e.K) { Remove-ItemProperty -Path $e.K -Name $e.V -ErrorAction SilentlyContinue }
}
Write-Host "B5 declutter registry values reverted (best-effort)"

# R6 / R13 HKCU journals (mirrors slim_hosts::journal_restore): value name = "<subkey>|<value>",
# data "" = did not exist (delete) or "<old dword>" (put back).
$journalBase = "HKCU:\Software\LiteShell\SlimHosts\Journal"
foreach ($group in "R6", "MSA") {
    $jk = Join-Path $journalBase $group
    if (-not (Test-Path $jk)) { continue }
    $item = Get-Item $jk
    foreach ($entry in $item.GetValueNames()) {
        $prior = [string]$item.GetValue($entry)
        $at = $entry.LastIndexOf('|')
        if ($at -lt 0) { continue }
        $path = "HKCU:\" + $entry.Substring(0, $at)
        $name = $entry.Substring($at + 1)
        if ($prior -match '^\d+$') {
            if (-not (Test-Path $path)) { New-Item -Path $path -Force | Out-Null }
            Set-ItemProperty -Path $path -Name $name -Value ([int64]$prior) -Type DWord
        } elseif (Test-Path $path) {
            Remove-ItemProperty -Path $path -Name $name -ErrorAction SilentlyContinue
        }
    }
    Remove-Item $jk -Force -ErrorAction SilentlyContinue
    Write-Host "Journal $group reverted"
}
Remove-ItemProperty -Path "HKCU:\Software\LiteShell\SlimHosts" -Name BackgroundLeftovers -ErrorAction SilentlyContinue

# R13 «Без Microsoft-акаунта»: replay msa-restore.json (prior StartType per service). SCM needs admin.
$msaJson = Join-Path $env:LOCALAPPDATA "LiteShell\msa-restore.json"
if (Test-Path $msaJson) {
    $restoreBlock = @"
`$j = Get-Content -Raw '$msaJson' | ConvertFrom-Json
`$bad = 0
foreach (`$s in `$j.services) {
    `$mode = switch ([int]`$s.start_type) { 2 { 'auto' } 3 { 'demand' } 4 { 'disabled' } default { `$null } }
    if (-not `$mode) { continue }
    & sc.exe config `$s.name start= `$mode | Out-Null
    if (`$LASTEXITCODE -ne 0) { `$bad++ }
}
if (`$bad -eq 0) { Remove-Item '$msaJson' -Force }
"@
    $isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
        [Security.Principal.WindowsBuiltInRole]::Administrator)
    if ($isAdmin) {
        Invoke-Expression $restoreBlock
    } else {
        $enc = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($restoreBlock))
        Start-Process powershell.exe -Verb RunAs -WindowStyle Hidden -Wait `
            -ArgumentList "-NoProfile", "-ExecutionPolicy", "Bypass", "-EncodedCommand", $enc `
            -ErrorAction SilentlyContinue
    }
    if (Test-Path $msaJson) {
        Write-Host "MSA services NOT restored (UAC declined?) - rerun elevated; journal kept: $msaJson"
    } else {
        Write-Host "MSA services restored from msa-restore.json"
    }
}

# The tray agent (`liteshell.exe --tray-agent`) stays: it is the way back to LiteShell.
Get-CimInstance Win32_Process -Filter "Name = 'liteshell.exe'" -ErrorAction SilentlyContinue |
    Where-Object { $_.CommandLine -notmatch '--tray-agent' } |
    ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
Start-Sleep -Seconds 1

Add-Type @"
using System;
using System.Runtime.InteropServices;
using System.Text;
public class ShellHandoff {
  [DllImport("user32.dll", CharSet = CharSet.Unicode)]
  public static extern IntPtr FindWindow(string c, string t);
  [DllImport("user32.dll")]
  public static extern IntPtr GetShellWindow();
  [DllImport("user32.dll")]
  public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")]
  public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);
  public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);
}
"@

function Test-Progman {
    $byName = [ShellHandoff]::FindWindow("Progman", [NullString]::Value)
    if ($byName -ne [IntPtr]::Zero) { return $true }
    $found = $false
    $cb = [ShellHandoff+EnumWindowsProc]{
        param($h, $lp)
        $c = New-Object Text.StringBuilder 64
        [void][ShellHandoff]::GetClassName($h, $c, 64)
        if ($c.ToString() -eq "Progman") { $script:found = $true; return $false }
        return $true
    }
    [void][ShellHandoff]::EnumWindows($cb, [IntPtr]::Zero)
    return $found
}

# LiteShell keeps ShellHost.exe suspended (stock Quick Settings off); sihost restarts it fresh.
Get-Process ShellHost -ErrorAction SilentlyContinue | Stop-Process -Force
# And the Search / Start / Widgets hosts LiteShell froze as a safety net (stage 5).
Get-Process SearchHost, StartMenuExperienceHost, Widgets, WidgetService, SearchApp -ErrorAction SilentlyContinue | Stop-Process -Force
Get-Process explorer -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 800

$explorer = Join-Path $env:WINDIR "explorer.exe"
Start-Process -FilePath $explorer
Write-Host "Started explorer.exe"

for ($i = 1; $i -le 15; $i++) {
    Start-Sleep -Milliseconds 400
    if (Test-Progman) {
        $sw = [ShellHandoff]::GetShellWindow()
        $c = New-Object Text.StringBuilder 64
        if ($sw -ne [IntPtr]::Zero) { [void][ShellHandoff]::GetClassName($sw, $c, 64) }
        Write-Host ("Progman present (attempt {0}), GetShellWindow class={1}" -f $i, $c.ToString())
        exit 0
    }
    if ($i -eq 5 -or $i -eq 10) {
        Write-Host "No Progman yet — restarting explorer.exe"
        Get-Process explorer -ErrorAction SilentlyContinue | Stop-Process -Force
        Start-Sleep -Milliseconds 700
        Start-Process -FilePath $explorer
    }
}

Write-Host "WARNING: Progman still missing — sign out may be required"
exit 1
