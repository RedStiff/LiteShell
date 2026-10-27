# G2: remove the per-user install made by install-liteshell.ps1.
# Restores Explorer as HKCU Winlogon Shell first if it points at this install.
# Settings / layout JSON are kept unless -PurgeData.
#   powershell -NoProfile -ExecutionPolicy Bypass -File "...\uninstall-liteshell.ps1"
#   ... -Force       stop a running installed LiteShell (overlay mode)
#   ... -PurgeData   also delete settings, layout, icon cache, log
#   ... -WhatIf      show what would be done

[CmdletBinding(SupportsShouldProcess = $true)]
param(
    [string]$Root = (Join-Path $env:LOCALAPPDATA "LiteShell"),
    [string]$ShortcutName = "LiteShell",
    [switch]$Force,
    [switch]$PurgeData
)

$ErrorActionPreference = "Stop"
$Root = $Root.TrimEnd('\')
$bin = Join-Path $Root "bin"
$dstExe = Join-Path $bin "liteshell.exe"
$hostVbs = Join-Path $Root "liteshell-shell-host.vbs"
$hostCmd = Join-Path $Root "liteshell-shell-host.cmd" # legacy console host
$restore = Join-Path $Root "restore-explorer-shell.ps1"
$winlogon = "HKCU:\Software\Microsoft\Windows NT\CurrentVersion\Winlogon"

if ((Split-Path $Root -Leaf) -notmatch "liteshell") {
    throw "Refusing to uninstall from '$Root' - not a LiteShell folder."
}

function Get-ShellValue {
    (Get-ItemProperty -Path $winlogon -Name Shell -ErrorAction SilentlyContinue).Shell
}

# Shell -> our host script / exe, or a host elsewhere that launches the exe we are about to delete.
function Test-ShellIsThisInstall([string]$Shell) {
    if (-not $Shell -or $Shell -notmatch "liteshell") { return $false }
    $value = [Environment]::ExpandEnvironmentVariables($Shell).Trim('"')
    if ($value.IndexOf("$Root\", [StringComparison]::OrdinalIgnoreCase) -ge 0) { return $true }
    # `wscript.exe //B //nologo "X:\...\host.vbs"` or a bare legacy host.cmd path.
    if ($value -match '([A-Za-z]:\[^"]*\.(?:vbs|cmd))"?\s*$' -and (Test-Path $Matches[1])) {
        $body = Get-Content -Raw $Matches[1]
        return ($body.IndexOf($dstExe, [StringComparison]::OrdinalIgnoreCase) -ge 0)
    }
    return $false
}

$shell = Get-ShellValue
if (Test-ShellIsThisInstall $shell) {
    Write-Host "HKCU Shell points at this install ($shell) - restoring Explorer first"
    if ($PSCmdlet.ShouldProcess("HKCU Winlogon Shell", "Restore explorer.exe, stop LiteShell host")) {
        # Stop the relaunch loop before LiteShell itself, or the host brings it back.
        Get-CimInstance Win32_Process -Filter "Name='wscript.exe' OR Name='cmd.exe'" -ErrorAction SilentlyContinue |
            Where-Object { $_.CommandLine -match "liteshell-shell-host" } |
            ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }

        $restoreScript = @((Join-Path $PSScriptRoot "restore-explorer-shell.ps1"), $restore) |
            Where-Object { Test-Path $_ } | Select-Object -First 1
        if ($restoreScript) {
            # Child process: the restore script ends with `exit`.
            & powershell -NoProfile -ExecutionPolicy Bypass -File $restoreScript
            if ($LASTEXITCODE -ne 0) {
                Write-Warning "Explorer restore reported exit $LASTEXITCODE - sign out / in if the desktop does not come back."
            }
        } else {
            Set-ItemProperty -Path $winlogon -Name Shell -Value "explorer.exe" -Type String
            Get-Process liteshell -ErrorAction SilentlyContinue | Stop-Process -Force
            Start-Process -FilePath (Join-Path $env:WINDIR "explorer.exe")
        }
        if (Test-ShellIsThisInstall (Get-ShellValue)) {
            throw "HKCU Shell still points at LiteShell - nothing deleted. Run restore-explorer-shell.ps1 manually."
        }
    }
} elseif ($shell -and $shell -match "liteshell") {
    Write-Warning "HKCU Shell points at a LiteShell outside this install ($shell) - left untouched."
}

# Overlay mode (or anything the restore above did not stop).
$running = @(Get-Process liteshell -ErrorAction SilentlyContinue | Where-Object { $_.Path -ieq $dstExe })
if ($running.Count -gt 0) {
    $pids = ($running | ForEach-Object { $_.Id }) -join ", "
    if (-not $Force) {
        throw "LiteShell is running from $dstExe (pid $pids). Quit it first (bar menu -> Exit) so it restores the Explorer taskbar, or re-run with -Force."
    }
    Write-Host "Stopping LiteShell (pid $pids)"
    $running | Stop-Process -Force
    if (-not $WhatIfPreference) {
        $running | ForEach-Object { try { $_.WaitForExit(5000) | Out-Null } catch {} }

        # A killed LiteShell never un-hides the Explorer taskbar (hide_native_taskbar).
        Add-Type @"
using System;
using System.Runtime.InteropServices;
public class LiteShellUninstall {
  [DllImport("user32.dll", CharSet = CharSet.Unicode)]
  public static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string c, string t);
  [DllImport("user32.dll")]
  public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")]
  public static extern bool ShowWindow(IntPtr h, int cmd);
}
"@
        foreach ($class in "Shell_TrayWnd", "Shell_SecondaryTrayWnd") {
            $h = [IntPtr]::Zero
            while (($h = [LiteShellUninstall]::FindWindowEx([IntPtr]::Zero, $h, $class, [NullString]::Value)) -ne [IntPtr]::Zero) {
                $ownerPid = 0
                [void][LiteShellUninstall]::GetWindowThreadProcessId($h, [ref]$ownerPid)
                $owner = Get-Process -Id $ownerPid -ErrorAction SilentlyContinue
                if ($owner -and $owner.ProcessName -ieq "explorer") {
                    [void][LiteShellUninstall]::ShowWindow($h, 8) # SW_SHOWNA
                }
            }
        }
        Write-Host "If the Explorer taskbar or work area looks wrong, restart explorer.exe."
    }
}

# Folders open in Explorer again: LiteShell's «Open in Files» default verb points at the exe
# being removed (every folder would fail to open). Only our own verb and default.
foreach ($class in "Directory", "Drive") {
    $shellKey = "HKCU:\Software\Classes\$class\shell"
    Remove-Item -Path "$shellKey\LiteShellFiles" -Recurse -Force -ErrorAction SilentlyContinue
    $reg = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey("Software\Classes\$class\shell", $true)
    if ($reg) {
        if ($reg.GetValue("") -eq "LiteShellFiles") { $reg.DeleteValue("", $false) }
        $reg.Close()
    }
}
Write-Host "Folder verb -> Explorer"

$lnk = Join-Path ([Environment]::GetFolderPath("Programs")) "$ShortcutName.lnk"
if (Test-Path $lnk) {
    Remove-Item -Path $lnk -Force
    Write-Host "Removed $lnk"
}

# Delete; a DLL still loaded in explorer.exe cannot be deleted, only moved away.
function Remove-InstalledFile([string]$Path) {
    if (-not (Test-Path $Path)) { return }
    try {
        Remove-Item -Path $Path -Force
    } catch {
        $parked = Join-Path $env:TEMP ("liteshell-uninstall-{0}-{1}" -f [DateTime]::Now.Ticks, (Split-Path $Path -Leaf))
        try {
            Move-Item -Path $Path -Destination $parked -Force
            Write-Host "  (in use: moved to $parked - delete after restarting explorer.exe)"
        } catch {
            Write-Warning "Could not remove $Path (in use)."
            return
        }
    }
    if (-not $WhatIfPreference) { Write-Host "Removed $Path" }
}

if ($PurgeData) {
    if (Test-Path $bin) {
        Get-ChildItem -Path $bin -File -Force | ForEach-Object { Remove-InstalledFile $_.FullName }
    }
    if (Test-Path $Root) {
        Remove-Item -Path $Root -Recurse -Force -ErrorAction SilentlyContinue
        if ((Test-Path $Root) -and -not $WhatIfPreference) {
            Write-Warning "Some files under $Root could not be removed."
        } else {
            Write-Host "Removed $Root (settings and layout included)"
        }
    }
} else {
    if (Test-Path $bin) {
        Get-ChildItem -Path $bin -File -Force | ForEach-Object { Remove-InstalledFile $_.FullName }
        if (-not (Get-ChildItem -Path $bin -Force)) { Remove-Item -Path $bin -Force }
    }
    Remove-InstalledFile $hostVbs
    Remove-InstalledFile $hostCmd
    Remove-InstalledFile $restore
    if (Test-Path $Root) {
        if (Get-ChildItem -Path $Root -Force) {
            Write-Host "Kept settings / layout in $Root (use -PurgeData to delete)"
        } else {
            Remove-Item -Path $Root -Force
        }
    }
}
exit 0
