# LiteShell 0.1.0-20261014

Windows 10/11 x64. Per-user install into `%LOCALAPPDATA%\LiteShell`; no admin rights needed.
By installing or using LiteShell you accept the terms in [LICENSE](LICENSE).

## Install

1. Unzip anywhere.
2. Double-click **Install.cmd** (installs, adds a Start Menu shortcut, starts LiteShell in overlay mode).

Explorer stays the Windows shell. To make LiteShell the sole shell (HKCU Winlogon `Shell`, opt-in):

```
powershell -NoProfile -ExecutionPolicy Bypass -File install-liteshell.ps1 -RegisterShell
```

or use LiteShell Settings. Takes effect after sign-out / sign-in.

## Back to Explorer

```
powershell -NoProfile -ExecutionPolicy Bypass -File restore-explorer-shell.ps1
```

## Uninstall

Double-click **Uninstall.cmd** (restores Explorer first if needed; settings kept unless `-PurgeData`).

Log: `%LOCALAPPDATA%\LiteShell\liteshell.log`.
