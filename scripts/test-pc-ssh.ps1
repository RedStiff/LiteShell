# Run once on the test PC, in PowerShell as administrator.
# Opens SSH only for the dev PC (192.168.0.183), on any network profile (Wi-Fi there is "Public"),
# and adds the dev PC's key so no password is needed.
$dev = '192.168.0.183'
$key = 'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIPfmJz3oJdkRoT+Kh4cN9yF+O/VfyzmUiPk4DoDhY1hJ RedStiff-PC'

Set-Service sshd -StartupType Automatic
Start-Service sshd
Get-NetFirewallRule -Name LiteShell-ssh -ErrorAction SilentlyContinue | Remove-NetFirewallRule
New-NetFirewallRule -Name LiteShell-ssh -DisplayName 'OpenSSH (LiteShell test)' -Direction Inbound `
    -Protocol TCP -LocalPort 22 -RemoteAddress $dev -Action Allow -Profile Any | Out-Null

# An administrator's keys live in ProgramData (sshd ignores ~/.ssh for them).
$admin = (whoami /groups) -match 'S-1-5-32-544'
if ($admin) {
    $file = 'C:\ProgramData\ssh\administrators_authorized_keys'
} else {
    New-Item -ItemType Directory -Force "$env:USERPROFILE\.ssh" | Out-Null
    $file = "$env:USERPROFILE\.ssh\authorized_keys"
}
if (-not ((Test-Path $file) -and (Select-String -Path $file -SimpleMatch $key -Quiet))) {
    Add-Content -Path $file -Value $key -Encoding ascii
}
if ($admin) { icacls $file /inheritance:r /grant '*S-1-5-32-544:F' /grant '*S-1-5-18:F' | Out-Null }

Get-Service sshd | Format-Table Name, Status, StartType
"Key file: $file"
