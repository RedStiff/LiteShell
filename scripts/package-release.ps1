# Release package for trying LiteShell on another machine (per-user install, no admin).
# Builds target\release, lays out dist\LiteShell-<version>-<date>\ and zips it.
#   powershell -NoProfile -ExecutionPolicy Bypass -File "...\package-release.ps1"
#   ... -SkipBuild   reuse the existing target\release binaries
#   ... -Stamp <s>   override the <version>-<date> suffix

param(
    [switch]$SkipBuild,
    [string]$Stamp
)

$ErrorActionPreference = "Stop"
$repo = Split-Path $PSScriptRoot -Parent
$release = Join-Path $repo "target\release"
$binaries = @("liteshell.exe", "liteshell_tray_hook.dll")
$scripts = @("install-liteshell.ps1", "uninstall-liteshell.ps1", "set-liteshell-shell.ps1", "restore-explorer-shell.ps1", "diag-browser.ps1")

if (-not $SkipBuild) {
    Push-Location $repo
    try {
        & cargo build --release
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed (exit $LASTEXITCODE)" }
    } finally {
        Pop-Location
    }
}
foreach ($b in $binaries) {
    if (-not (Test-Path (Join-Path $release $b))) {
        throw "Missing $release\$b. Build with: cargo build --release"
    }
}

if (-not $Stamp) {
    $cargoToml = Get-Content -Raw (Join-Path $repo "Cargo.toml")
    $version = if ($cargoToml -match '(?m)^version\s*=\s*"([^"]+)"') { $Matches[1] } else { "0.0.0" }
    $Stamp = "$version-$(Get-Date -Format yyyyMMdd)"
}
$name = "LiteShell-$Stamp"
$dist = Join-Path $repo "dist"
$pkg = Join-Path $dist $name
$zip = Join-Path $dist "$name.zip"

if (Test-Path $pkg) { Remove-Item -Path $pkg -Recurse -Force }
if (Test-Path $zip) { Remove-Item -Path $zip -Force }
$pkgBin = Join-Path $pkg "bin"
New-Item -ItemType Directory -Force -Path $pkgBin | Out-Null

foreach ($b in $binaries) { Copy-Item -Path (Join-Path $release $b) -Destination $pkgBin }
foreach ($s in $scripts) { Copy-Item -Path (Join-Path $PSScriptRoot $s) -Destination $pkg }
Copy-Item -Path (Join-Path $repo "LICENSE") -Destination $pkg
Copy-Item -Path (Join-Path $repo "README.md") -Destination $pkg

# cmd files must stay ASCII + CRLF.
$installCmd = @"
@echo off
rem LiteShell per-user install (no admin). Extra args go to install-liteshell.ps1, e.g. -RegisterShell.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0install-liteshell.ps1" -Force -Launch %*
echo.
pause
"@
$uninstallCmd = @"
@echo off
rem LiteShell per-user uninstall. Add -PurgeData to also delete settings and layout.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0uninstall-liteshell.ps1" -Force %*
echo.
pause
"@
Set-Content -Path (Join-Path $pkg "Install.cmd") -Value ($installCmd -replace "`r?`n", "`r`n") -Encoding Ascii
Set-Content -Path (Join-Path $pkg "Uninstall.cmd") -Value ($uninstallCmd -replace "`r?`n", "`r`n") -Encoding Ascii

$installMd = @"
# LiteShell $Stamp

Windows 10/11 x64. Per-user install into ``%LOCALAPPDATA%\LiteShell``; no admin rights needed.
By installing or using LiteShell you accept the terms in [LICENSE](LICENSE).

## Install

1. Unzip anywhere.
2. Double-click **Install.cmd** (installs, adds a Start Menu shortcut, starts LiteShell in overlay mode).

Explorer stays the Windows shell. To make LiteShell the sole shell (HKCU Winlogon ``Shell``, opt-in):

``````
powershell -NoProfile -ExecutionPolicy Bypass -File install-liteshell.ps1 -RegisterShell
``````

or use LiteShell Settings. Takes effect after sign-out / sign-in.

## Back to Explorer

``````
powershell -NoProfile -ExecutionPolicy Bypass -File restore-explorer-shell.ps1
``````

## Uninstall

Double-click **Uninstall.cmd** (restores Explorer first if needed; settings kept unless ``-PurgeData``).

Log: ``%LOCALAPPDATA%\LiteShell\liteshell.log``.
"@
Set-Content -Path (Join-Path $pkg "INSTALL.md") -Value $installMd -Encoding UTF8

Compress-Archive -Path $pkg -DestinationPath $zip -CompressionLevel Optimal
Write-Host "Package dir: $pkg"
Write-Host "Zip: $zip"

# Optional Setup.exe via Inno Setup 6 (winget: JRSoftware.InnoSetup).
$iscc = @(
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
    "${env:ProgramFiles}\Inno Setup 6\ISCC.exe",
    (Join-Path $env:LocalAppData "Programs\Inno Setup 6\ISCC.exe")
) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
$iss = Join-Path $repo "installer\liteshell.iss"
if ($iscc -and (Test-Path $iss)) {
    $setupName = "LiteShell-$Stamp-Setup.exe"
    $setupPath = Join-Path $dist $setupName
    if (Test-Path $setupPath) { Remove-Item $setupPath -Force }
    # OutputBaseFilename in the .iss is fixed; rename after compile to include stamp.
    & $iscc "/DPkgDir=$pkg" "/DMyAppVersion=$($Stamp.Split('-')[0])" $iss
    if ($LASTEXITCODE -ne 0) { throw "ISCC failed (exit $LASTEXITCODE)" }
    $built = Get-ChildItem -Path $dist -Filter "LiteShell-*-Setup.exe" |
        Sort-Object LastWriteTime -Descending |
        Select-Object -First 1
    if (-not $built) { throw "Setup.exe was not produced in $dist" }
    if ($built.Name -ne $setupName) {
        Move-Item -Path $built.FullName -Destination $setupPath -Force
    }
    Write-Host "Setup.exe: $setupPath"
} else {
    Write-Host "ISCC not found - zip only. Install Inno Setup 6 (winget install JRSoftware.InnoSetup) for Setup.exe."
}
