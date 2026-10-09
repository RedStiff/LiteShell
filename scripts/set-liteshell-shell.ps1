# B1: register LiteShell as HKCU Winlogon Shell via host.cmd (relaunch on crash).
# Prefer the in-app Settings button (embeds current_exe). This script is for Task Manager / offline.
#   powershell -NoProfile -ExecutionPolicy Bypass -File "D:\Projects\LiteShell\scripts\set-liteshell-shell.ps1"
#
# Sign out after running. Panic: restore-explorer-shell.ps1 or Settings.

$ErrorActionPreference = "Stop"
$exe = Join-Path (Split-Path $PSScriptRoot -Parent) "target\release\liteshell.exe"
if (-not (Test-Path $exe)) {
    throw "Release binary missing: $exe — build with cargo build --release first."
}
$dir = Join-Path $env:LOCALAPPDATA "LiteShell"
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$hostCmd = Join-Path $dir "liteshell-shell-host.cmd"
$exitRestore = 42
@(
    "@echo off",
    "setlocal",
    "set `"LITESHELL=$exe`"",
    ":loop",
    "if not exist `"%LITESHELL%`" goto restore",
    "`"%LITESHELL%`"",
    "set `"EC=%ERRORLEVEL%`"",
    "if `"%EC%`"==`"$exitRestore`" goto restore",
    "timeout /t 2 /nobreak >nul",
    "goto loop",
    ":restore",
    "reg add `"HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon`" /v Shell /t REG_SZ /d explorer.exe /f >nul",
    "start `"`" explorer.exe",
    "exit /b 0"
) | Set-Content -Path $hostCmd -Encoding ASCII
$winlogon = "HKCU:\Software\Microsoft\Windows NT\CurrentVersion\Winlogon"
Set-ItemProperty -Path $winlogon -Name Shell -Value $hostCmd -Type String
Write-Host "HKCU Winlogon Shell -> $hostCmd"
Write-Host "LiteShell exe -> $exe"
Write-Host "Sign out for this to take effect. Tray NIM menus need B2."
