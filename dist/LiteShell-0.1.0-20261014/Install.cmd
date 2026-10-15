@echo off
rem LiteShell per-user install (no admin). Extra args go to install-liteshell.ps1, e.g. -RegisterShell.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0install-liteshell.ps1" -Force -Launch %*
echo.
pause
