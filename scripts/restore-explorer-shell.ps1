# B0 panic: HKCU Winlogon Shell -> explorer.exe, then start Explorer.
# Run from Task Manager -> File -> Run new task if the custom shell is stuck.
#   powershell -NoProfile -ExecutionPolicy Bypass -File "D:\Projects\LiteShell\scripts\restore-explorer-shell.ps1"

$ErrorActionPreference = "Stop"
$winlogon = "HKCU:\Software\Microsoft\Windows NT\CurrentVersion\Winlogon"
Set-ItemProperty -Path $winlogon -Name Shell -Value "explorer.exe" -Type String
Write-Host "HKCU Winlogon Shell -> explorer.exe"
Start-Process -FilePath "$env:WINDIR\explorer.exe"
Write-Host "Started explorer.exe"
