# B0 panic: HKCU Winlogon Shell -> explorer.exe, then start Explorer as desktop shell.
# Prefer running AFTER LiteShell has exited (host.cmd exit 42 / restore watchdog).
#   powershell -NoProfile -ExecutionPolicy Bypass -File "...\restore-explorer-shell.ps1"

$ErrorActionPreference = "Stop"
$winlogon = "HKCU:\Software\Microsoft\Windows NT\CurrentVersion\Winlogon"
Set-ItemProperty -Path $winlogon -Name Shell -Value "explorer.exe" -Type String
Write-Host "HKCU Winlogon Shell -> explorer.exe"

Get-Process liteshell -ErrorAction SilentlyContinue | Stop-Process -Force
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
