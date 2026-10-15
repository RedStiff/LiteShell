@echo off
rem LiteShell per-user uninstall. Add -PurgeData to also delete settings and layout.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0uninstall-liteshell.ps1" -Force %*
echo.
pause
