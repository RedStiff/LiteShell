# G2: per-user install. Copies the release build to %LOCALAPPDATA%\LiteShell\bin and
# creates a Start Menu shortcut. No admin / HKLM. Safe to re-run (upgrade in place).
#   powershell -NoProfile -ExecutionPolicy Bypass -File "...\install-liteshell.ps1"
#   ... -Force           stop a running installed LiteShell, replace it, start it again
#   ... -RegisterShell   also point HKCU Winlogon Shell at the installed copy (B1, opt-in)
#   ... -Launch          start LiteShell after install
#   ... -WhatIf          show what would be done

[CmdletBinding(SupportsShouldProcess = $true)]
param(
    # Folder with liteshell.exe (default: <script>\bin of a release package, else target\release,
    # else the folder of this script).
    [string]$Source,
    # App root. LiteShell itself always keeps settings/layout/host in %LOCALAPPDATA%\LiteShell.
    [string]$Root = (Join-Path $env:LOCALAPPDATA "LiteShell"),
    [string]$ShortcutName = "LiteShell",
    [switch]$NoShortcut,
    [switch]$RegisterShell,
    [switch]$Force,
    [switch]$Launch
)

$ErrorActionPreference = "Stop"
$exeName = "liteshell.exe"
$dllName = "liteshell_tray_hook.dll"

if (-not $Source) {
    $candidates = @(
        (Join-Path $PSScriptRoot "bin"),
        (Join-Path (Split-Path $PSScriptRoot -Parent) "target\release"),
        $PSScriptRoot,
        (Split-Path $PSScriptRoot -Parent)
    )
    $Source = $candidates | Where-Object { Test-Path (Join-Path $_ $exeName) } | Select-Object -First 1
    if (-not $Source) {
        throw "liteshell.exe not found (looked in: $($candidates -join '; ')). Build with: cargo build --release, or pass -Source."
    }
}
$srcExe = Join-Path $Source $exeName
if (-not (Test-Path $srcExe)) {
    throw "Release binary missing: $srcExe. Build with: cargo build --release"
}
$srcDll = Join-Path $Source $dllName

$bin = Join-Path $Root "bin"
$dstExe = Join-Path $bin $exeName
if ((Resolve-Path $Source).Path.TrimEnd('\') -ieq $bin.TrimEnd('\')) {
    throw "Source and install dir are the same: $bin"
}

# Installed copy still running? Do not silently kill the user's shell.
$running = @(Get-Process liteshell -ErrorAction SilentlyContinue | Where-Object { $_.Path -ieq $dstExe })
$relaunch = $false
if ($running.Count -gt 0) {
    $pids = ($running | ForEach-Object { $_.Id }) -join ", "
    if (-not $Force) {
        throw "LiteShell is running from $dstExe (pid $pids). Quit it first (bar menu -> Exit), or re-run with -Force to stop and restart it."
    }
    # Under the B1 host loop the host relaunches the new binary by itself.
    $hostManaged = $false
    foreach ($p in $running) {
        $self = Get-CimInstance Win32_Process -Filter "ProcessId=$($p.Id)" -ErrorAction SilentlyContinue
        if ($self) {
            $parent = Get-CimInstance Win32_Process -Filter "ProcessId=$($self.ParentProcessId)" -ErrorAction SilentlyContinue
            if ($parent -and $parent.CommandLine -match "liteshell-shell-host") { $hostManaged = $true }
        }
    }
    Write-Host "Stopping LiteShell (pid $pids)"
    $running | Stop-Process -Force
    if (-not $WhatIfPreference) {
        $running | ForEach-Object { try { $_.WaitForExit(5000) | Out-Null } catch {} }
    }
    $relaunch = -not $hostManaged
}

New-Item -ItemType Directory -Force -Path $bin | Out-Null

# Leftovers from earlier upgrades (see Install-File).
Get-ChildItem -Path $bin -Filter "*.old-*" -File -ErrorAction SilentlyContinue |
    Remove-Item -Force -ErrorAction SilentlyContinue

# Overwrite; a loaded image (tray hook DLL inside explorer.exe) cannot be overwritten
# but can be renamed aside.
function Install-File([string]$From, [string]$To) {
    try {
        Copy-Item -Path $From -Destination $To -Force
    } catch {
        if (-not (Test-Path $To)) { throw }
        $aside = "$To.old-$([DateTime]::Now.Ticks)"
        Rename-Item -Path $To -NewName (Split-Path $aside -Leaf)
        Copy-Item -Path $From -Destination $To -Force
        Write-Host "  (in use: previous copy kept as $(Split-Path $aside -Leaf) until next install)"
    }
    # Copied from a downloaded zip: drop Mark-of-the-Web so SmartScreen does not block launch.
    if (-not $WhatIfPreference) { Unblock-File -Path $To -ErrorAction SilentlyContinue }
    if (-not $WhatIfPreference) { Write-Host "Installed $To" }
}

Install-File $srcExe $dstExe
if (Test-Path $srcDll) {
    Install-File $srcDll (Join-Path $bin $dllName)
} else {
    Write-Warning "$dllName not found in $Source - tray hook (Cairo overlay mode) will be unavailable."
}

# Panic restore (exit 42 host path / watchdog) expects this next to the host script.
$restoreSrc = Join-Path $PSScriptRoot "restore-explorer-shell.ps1"
if (Test-Path $restoreSrc) {
    Copy-Item -Path $restoreSrc -Destination (Join-Path $Root "restore-explorer-shell.ps1") -Force
}

if (-not $NoShortcut) {
    $lnk = Join-Path ([Environment]::GetFolderPath("Programs")) "$ShortcutName.lnk"
    if ($PSCmdlet.ShouldProcess($lnk, "Create Start Menu shortcut")) {
        $wsh = New-Object -ComObject WScript.Shell
        $sc = $wsh.CreateShortcut($lnk)
        $sc.TargetPath = $dstExe
        $sc.WorkingDirectory = $bin
        $sc.IconLocation = "$dstExe,0"
        $sc.Description = "LiteShell"
        $sc.Save()
        Write-Host "Start Menu shortcut -> $lnk"
    }
}

$winlogon = "HKCU:\Software\Microsoft\Windows NT\CurrentVersion\Winlogon"
if ($RegisterShell) {
    $setShell = Join-Path $PSScriptRoot "set-liteshell-shell.ps1"
    if (-not (Test-Path $setShell)) {
        throw "set-liteshell-shell.ps1 not found next to this script; register from LiteShell Settings instead."
    }
    if ($PSCmdlet.ShouldProcess("HKCU Winlogon Shell", "Register LiteShell host for $dstExe")) {
        & $setShell -Exe $dstExe
        Write-Host "Shell registered - takes effect after sign-out / sign-in. Undo: restore-explorer-shell.ps1 or uninstall-liteshell.ps1"
    }
} else {
    $shell = (Get-ItemProperty -Path $winlogon -Name Shell -ErrorAction SilentlyContinue).Shell
    if ($shell -and $shell -match "liteshell") {
        $hostText = if ($shell -match "\.cmd" -and (Test-Path $shell.Trim('"'))) { Get-Content -Raw $shell.Trim('"') } else { $shell }
        if ($hostText.IndexOf($dstExe, [StringComparison]::OrdinalIgnoreCase) -lt 0) {
            Write-Host "Note: HKCU Shell is LiteShell ($shell) but it does not launch the installed copy. Re-run with -RegisterShell to repoint it."
        }
    } else {
        Write-Host "HKCU Shell left untouched (Cairo overlay mode). Sole-shell is opt-in: -RegisterShell or LiteShell Settings."
    }
}

if (($relaunch -or $Launch) -and $PSCmdlet.ShouldProcess($dstExe, "Start LiteShell")) {
    Start-Process -FilePath $dstExe -WorkingDirectory $bin
    Write-Host "Started $dstExe"
}
exit 0
