# B1: register LiteShell as HKCU Winlogon Shell via host.cmd.
# powershell -NoProfile -ExecutionPolicy Bypass -File "...\set-liteshell-shell.ps1"
#   ... -Exe <path>   host launches this binary (install-liteshell.ps1 -RegisterShell); default target\release.

param([string]$Exe)

$ErrorActionPreference = "Stop"
$exe = if ($Exe) { $Exe } else { Join-Path (Split-Path $PSScriptRoot -Parent) "target\release\liteshell.exe" }
if (-not (Test-Path $exe)) {
    throw "Release binary missing: $exe. Build with: cargo build --release"
}
$dir = Join-Path $env:LOCALAPPDATA "LiteShell"
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$hostCmd = Join-Path $dir "liteshell-shell-host.cmd"
$restore = Join-Path $dir "restore-explorer-shell.ps1"
Copy-Item (Join-Path $PSScriptRoot "restore-explorer-shell.ps1") $restore -Force

$exitRestore = 42
$body = @"
@echo off
setlocal
rem LiteShell B1 host: relaunch on crash; exit $exitRestore restores Explorer.
set "LITESHELL=$exe"
set "RESTORE=$restore"
:loop
if not exist "%LITESHELL%" (
  echo LiteShell binary missing: %LITESHELL%
  goto restore
)
"%LITESHELL%"
set "EC=%ERRORLEVEL%"
if "%EC%"=="$exitRestore" goto restore
timeout /t 2 /nobreak >nul
goto loop
:restore
if exist "%RESTORE%" (
  powershell -NoProfile -ExecutionPolicy Bypass -File "%RESTORE%"
) else (
  reg add "HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon" /v Shell /t REG_SZ /d explorer.exe /f >nul
  timeout /t 1 /nobreak >nul
  start "" "%WINDIR%\explorer.exe"
)
exit /b 0
"@
Set-Content -Path $hostCmd -Value $body -Encoding ASCII
$winlogon = "HKCU:\Software\Microsoft\Windows NT\CurrentVersion\Winlogon"
Set-ItemProperty -Path $winlogon -Name Shell -Value $hostCmd -Type String
Write-Host "HKCU Winlogon Shell -> $hostCmd"
Write-Host "LiteShell exe -> $exe"
Write-Host "Restore script -> $restore"
