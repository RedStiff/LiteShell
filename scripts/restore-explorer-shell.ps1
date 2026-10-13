# B0 panic: HKCU Winlogon Shell -> explorer.exe, then start Explorer as desktop shell.
# Prefer running AFTER LiteShell has exited (host exit 42 / restore watchdog).
#   powershell -NoProfile -ExecutionPolicy Bypass -File "...\restore-explorer-shell.ps1"

$ErrorActionPreference = "Stop"
$winlogon = "HKCU:\Software\Microsoft\Windows NT\CurrentVersion\Winlogon"
Set-ItemProperty -Path $winlogon -Name Shell -Value "explorer.exe" -Type String
Write-Host "HKCU Winlogon Shell -> explorer.exe"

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
