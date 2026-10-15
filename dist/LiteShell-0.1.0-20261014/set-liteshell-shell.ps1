# B1: register LiteShell as HKCU Winlogon Shell via the silent wscript host (liteshell-shell-host.vbs).
# powershell -NoProfile -ExecutionPolicy Bypass -File "...\set-liteshell-shell.ps1"
#   ... -Exe <path>   host launches this binary (install-liteshell.ps1 -RegisterShell);
#                     default <script>\bin (release package), else target\release.

param([string]$Exe)

$ErrorActionPreference = "Stop"
$exe = if ($Exe) { $Exe } else {
    # Release package layout: <package>\bin\liteshell.exe next to this script.
    $packaged = Join-Path $PSScriptRoot "bin\liteshell.exe"
    if (Test-Path $packaged) { $packaged } else { Join-Path (Split-Path $PSScriptRoot -Parent) "target\release\liteshell.exe" }
}
if (-not (Test-Path $exe)) {
    throw "Release binary missing: $exe. Build with: cargo build --release"
}
$dir = Join-Path $env:LOCALAPPDATA "LiteShell"
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$hostVbs = Join-Path $dir "liteshell-shell-host.vbs"
$restore = Join-Path $dir "restore-explorer-shell.ps1"
Copy-Item (Join-Path $PSScriptRoot "restore-explorer-shell.ps1") $restore -Force

# Keep in sync with shell_swap::host_script_body. LiteShell is a GUI exe (style 1, no console);
# only powershell runs hidden (style 0).
$exitRestore = 42
$exitDuplicate = 43
$body = @"
' LiteShell B1 host: relaunch on crash; exit code $exitRestore restores Explorer.
Option Explicit
Dim sh, fso, exe, restore, ec
Set sh = CreateObject("WScript.Shell")
Set fso = CreateObject("Scripting.FileSystemObject")
exe = "$exe"
restore = "$restore"
Do
  If Not fso.FileExists(exe) Then Exit Do
  ec = sh.Run("""" & exe & """", 1, True)
  If ec = $exitRestore Then Exit Do
  If ec = $exitDuplicate Then WScript.Quit
  WScript.Sleep 2000
Loop
If fso.FileExists(restore) Then
  sh.Run "powershell -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File """ & restore & """", 0, True
Else
  sh.RegWrite "HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon\Shell", "explorer.exe", "REG_SZ"
  WScript.Sleep 1000
  sh.Run """" & sh.ExpandEnvironmentStrings("%WINDIR%") & "\explorer.exe""", 1, False
End If
"@
# UTF-16 + BOM: wscript reads anything else as ANSI (non-ASCII profile paths).
Set-Content -Path $hostVbs -Value $body -Encoding Unicode
# Winlogon cannot start a .vbs directly; wscript has no console (the old host.cmd showed one).
$shell = "wscript.exe //B //nologo `"$hostVbs`""
$winlogon = "HKCU:\Software\Microsoft\Windows NT\CurrentVersion\Winlogon"
Set-ItemProperty -Path $winlogon -Name Shell -Value $shell -Type String
Write-Host "HKCU Winlogon Shell -> $shell"
Write-Host "LiteShell exe -> $exe"
Write-Host "Restore script -> $restore"
